mod code_writer;
mod fallback;

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use fake_agents::codex_control;
use kratos_api_client::Client;
use kratos_protocol::{
    ContinuationState, CreateThread, Effort, HelperEnd, HelperKind, HelperMessageDirection,
    HelperOf, MessageInput, MessageOrigin, MessageStatus, Permission, Place, PlaceRequest,
    Provider, ProviderModels, ProviderOffer, RequiredText, Thread, ThreadDetails, ThreadDiff,
    ThreadEvent, ThreadEventBody, ThreadId, ThreadSettings, Workspace, routes,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::claude_threads::{claude_control, first_process_received};
use super::mcp::Mcp;
use super::running_engine::{
    RunningEngine, WAIT, fake_codex_at, post, thread_details, wait_for_turn,
};
use super::thread_places::{git, new_repository, place_of, workspace_at, worktree_count};

const KEEPS_WORKING: &str = "wait";
const FINISHES: &str = "look at the parser";

struct Chat {
    root: TempDir,
    engine: RunningEngine,
    client: Client,
    workspace: Workspace,
    parent: Thread,
}

fn chat(settings: ThreadSettings, place: PlaceRequest) -> Chat {
    chat_with(settings, place, RunningEngine::start_with_answering_claude)
}

fn chat_with(
    settings: ThreadSettings,
    place: PlaceRequest,
    start_engine: impl FnOnce(&std::path::Path) -> RunningEngine,
) -> Chat {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    let engine = start_engine(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let parent = client
        .create_thread(&CreateThread {
            workspace_id: workspace.id.clone(),
            title: RequiredText::new("lead").unwrap(),
            provider: Provider::Claude,
            settings: Some(settings),
            place: Some(place),
        })
        .unwrap();
    Chat {
        root,
        engine,
        client,
        workspace,
        parent,
    }
}

fn yolo() -> ThreadSettings {
    ThreadSettings {
        permission: Permission::FullAccess,
        ..ThreadSettings::default()
    }
}

impl Chat {
    fn use_sonnet_low_for(&self, kind: HelperKind) {
        let saved = self
            .client
            .put(
                routes::HELPER_MODELS,
                &json!({ "kind": kind, "model": {
                    "use": "chosen", "provider": "antigravity",
                    "model": "claude-sonnet-5-5", "effort": "low",
                } }),
            )
            .unwrap();
        assert_eq!(saved.status, 200, "{}", saved.body);
    }

    fn ask_as(&self, thread: &ThreadId, request: &Value) -> kratos_api_client::ApiReply {
        self.engine
            .agent(thread)
            .post(routes::HELPERS, request)
            .unwrap()
    }

    fn start(&self, kind: HelperKind, task: &str) -> ThreadDetails {
        let request = json!({ "kind": kind, "name": "Check the parser", "task": task });
        let reply = self.ask_as(&self.parent.id, &request);
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.parse().unwrap()
    }

    fn parent_events(&self) -> Vec<ThreadEventBody> {
        self.events_of(&self.parent.id)
    }

    fn events_of(&self, thread: &ThreadId) -> Vec<ThreadEventBody> {
        self.client
            .get(&format!("/api/threads/{thread}/events"))
            .unwrap()
            .parse::<Vec<ThreadEvent>>()
            .unwrap()
            .into_iter()
            .map(|event| event.event)
            .collect()
    }

    fn wait_for_ends(&self, count: usize) -> Vec<HelperEnd> {
        let deadline = Instant::now() + WAIT;
        loop {
            let ends: Vec<HelperEnd> = self
                .parent_events()
                .into_iter()
                .filter_map(|event| match event {
                    ThreadEventBody::HelperEnded { end, .. } => Some(end),
                    _ => None,
                })
                .collect();
            if ends.len() >= count {
                return ends;
            }
            assert!(Instant::now() < deadline, "{ends:?}, not {count} ends");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_reports(&self, count: usize) -> Vec<String> {
        let deadline = Instant::now() + WAIT;
        loop {
            let reports = self.reports();
            if reports.len() >= count {
                return reports;
            }
            assert!(
                Instant::now() < deadline,
                "{reports:?}, not {count} reports"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn reports(&self) -> Vec<String> {
        self.parent_events()
            .into_iter()
            .filter_map(|event| match event {
                ThreadEventBody::MessageQueued {
                    input,
                    origin: MessageOrigin::HelperReport { .. },
                    ..
                } => Some(serde_json::to_string(&input).unwrap()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_reader_runs_on_the_model_the_user_chose_and_reports_back() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reader = chat.start(HelperKind::Reader, FINISHES);

    assert_eq!(reader.thread.provider, Provider::Antigravity);
    assert_eq!(
        reader.settings.model,
        RequiredText::new("claude-sonnet-5-5")
    );
    assert_eq!(reader.settings.effort, Some(Effort::Low));
    assert!(reader.settings.plan_mode, "a reader changes nothing");
    assert_eq!(reader.place, place_of(&chat.client, &chat.parent));
    assert_eq!(
        reader.helper_of,
        Some(HelperOf {
            parent: chat.parent.id.clone(),
            kind: HelperKind::Reader,
        })
    );

    let reports = chat.wait_for_reports(1);
    assert!(
        reports[0].contains(reader.thread.id.as_str()),
        "{reports:?}"
    );
    assert!(reports[0].contains("word"), "{reports:?}");
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
    let messages: Vec<(HelperMessageDirection, String)> = chat
        .parent_events()
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::HelperMessaged {
                direction, text, ..
            } => Some((direction, text.text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages,
        [
            (HelperMessageDirection::ToHelper, FINISHES.to_owned()),
            (HelperMessageDirection::FromHelper, "word ".to_owned()),
        ]
    );
}

#[test]
fn a_helper_without_a_chosen_model_runs_like_the_chat() {
    let settings = ThreadSettings {
        model: RequiredText::new("opus"),
        effort: Some(Effort::High),
        ..yolo()
    };
    let chat = chat(settings, PlaceRequest::ProjectFolder);
    let reader = chat.start(HelperKind::Reader, FINISHES);
    assert_eq!(reader.thread.provider, Provider::Claude);
    assert_eq!(reader.settings.model, RequiredText::new("opus"));
    assert_eq!(reader.settings.effort, Some(Effort::High));
}

#[test]
fn a_model_the_user_named_in_the_chat_wins_over_the_setting() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let start = |named: Value| -> ThreadDetails {
        let mut request = json!({ "kind": "reader", "name": "Look", "task": FINISHES });
        request
            .as_object_mut()
            .unwrap()
            .extend(named.as_object().unwrap().clone());
        let reply = chat.ask_as(&chat.parent.id, &request);
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.parse().unwrap()
    };

    let other_provider = start(json!({ "provider": "claude" }));
    assert_eq!(other_provider.thread.provider, Provider::Claude);
    assert_eq!(other_provider.settings.model, None);
    assert_eq!(other_provider.settings.effort, None);

    let other_effort = start(json!({ "effort": "high" }));
    assert_eq!(other_effort.thread.provider, Provider::Antigravity);
    assert_eq!(
        other_effort.settings.model,
        RequiredText::new("claude-sonnet-5-5")
    );
    assert_eq!(other_effort.settings.effort, Some(Effort::High));
}

#[test]
fn a_builder_gets_its_own_copy_that_starts_from_the_parents_commit() {
    let chat = chat(yolo(), PlaceRequest::NewWorktree);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let Place::Worktree(parents) = place_of(&chat.client, &chat.parent) else {
        panic!("the parent works in a worktree");
    };
    let parent = Path::new(&parents.path);
    fs::write(parent.join("only-here.txt"), "new").unwrap();
    git(parent, &["add", "."]);
    git(parent, &["commit", "-m", "step"]);
    let head = git(parent, &["rev-parse", "HEAD"]);

    let builders = [
        chat.start(HelperKind::Builder, FINISHES),
        chat.start(HelperKind::Builder, FINISHES),
    ];
    let copies = builders.map(|builder| {
        assert!(!builder.settings.plan_mode);
        assert_eq!(builder.settings.permission, Permission::FullAccess);
        let Place::Worktree(copy) = builder.place else {
            panic!("a builder works in its own copy");
        };
        copy
    });
    assert_ne!(copies[0].path, copies[1].path);
    for copy in &copies {
        assert_ne!(copy.path, parents.path);
        let folder = Path::new(&copy.path);
        assert_eq!(copy.base.as_deref(), Some(head.as_str()));
        assert_eq!(git(folder, &["rev-parse", "HEAD"]), head);
        assert!(folder.join("only-here.txt").exists());
    }
    let reports = chat.wait_for_reports(2).join("\n");
    for copy in &copies {
        assert!(
            reports.contains(copy.branch.as_deref().unwrap()),
            "{reports}"
        );
    }
    assert!(chat.root.path().exists());
}

#[test]
fn a_builder_sees_the_parents_uncommitted_files_but_only_its_own_diff() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let parent = Path::new(&chat.workspace.path);
    fs::write(parent.join("staged.txt"), "staged").unwrap();
    git(parent, &["add", "staged.txt"]);
    fs::write(parent.join("README.md"), "unstaged").unwrap();
    fs::write(parent.join("notes.txt"), "untracked").unwrap();
    let binary = vec![0u8; 4 * 1024 * 1024 + 1];
    fs::write(parent.join("large.bin"), &binary).unwrap();
    fs::write(parent.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(parent.join("ignored.txt"), "private").unwrap();
    let head = git(parent, &["rev-parse", "HEAD"]);
    let index = fs::read(parent.join(".git/index")).unwrap();

    let builder = chat.start(HelperKind::Builder, FINISHES);
    let Place::Worktree(copy) = &builder.place else {
        panic!("a builder works in its own copy");
    };
    let folder = Path::new(&copy.path);
    let snapshot = git(folder, &["rev-parse", "HEAD"]);
    assert_eq!(copy.base.as_deref(), Some(snapshot.as_str()));
    assert_eq!(git(folder, &["rev-parse", "HEAD^"]), head);
    assert_eq!(
        git(folder, &["log", "-1", "--format=%an <%ae> %cn <%ce> %s"]),
        "Kratos <kratos@local> Kratos <kratos@local> Kratos working tree snapshot"
    );
    assert_eq!(git(parent, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(parent.join(".git/index")).unwrap(), index);
    for path in [parent, folder] {
        assert_eq!(
            fs::read_to_string(path.join("staged.txt")).unwrap(),
            "staged"
        );
        assert_eq!(
            fs::read_to_string(path.join("README.md")).unwrap(),
            "unstaged"
        );
        assert_eq!(
            fs::read_to_string(path.join("notes.txt")).unwrap(),
            "untracked"
        );
        assert!(fs::read(path.join("large.bin")).unwrap() == binary);
    }
    assert!(!folder.join("ignored.txt").exists());
    let diff = || {
        chat.client
            .get(&routes::thread_diff(&builder.thread.id))
            .unwrap()
            .parse::<ThreadDiff>()
            .unwrap()
    };
    let initial = diff();
    assert_eq!(initial.base, snapshot);
    assert!(initial.patch.is_empty() && !initial.truncated);

    fs::write(folder.join("notes.txt"), "builder").unwrap();
    let patch = diff().patch;
    assert_eq!(patch.matches("diff --git").count(), 1, "{patch}");
    assert!(
        patch.contains("-untracked") && patch.contains("+builder"),
        "{patch}"
    );
    assert_eq!(
        fs::read_to_string(parent.join("notes.txt")).unwrap(),
        "untracked"
    );
}

#[test]
fn a_builder_refuses_an_unresolved_merge_before_creating_a_worktree() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let parent = Path::new(&chat.workspace.path);
    git(parent, &["switch", "-c", "feature"]);
    fs::write(parent.join("README.md"), "feature\n").unwrap();
    git(parent, &["commit", "-am", "feature"]);
    git(parent, &["switch", "main"]);
    fs::write(parent.join("README.md"), "main\n").unwrap();
    git(parent, &["commit", "-am", "main"]);
    let merge = Command::new("git")
        .current_dir(parent)
        .args(["merge", "feature"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let unmerged = git(parent, &["ls-files", "--unmerged"]);
    assert!(!unmerged.is_empty());

    let request = json!({ "kind": "builder", "name": "Build", "task": FINISHES });
    let reply = chat.ask_as(&chat.parent.id, &request);
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert!(
        reply.body["error"]
            .as_str()
            .unwrap()
            .contains("unresolved merge conflicts")
    );
    assert_eq!(git(parent, &["ls-files", "--unmerged"]), unmerged);
    assert_eq!(worktree_count(parent), 1);
}

#[test]
fn a_builder_can_only_push_after_removing_the_snapshot_from_its_history() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let parent = Path::new(&chat.workspace.path);
    let remote = chat.root.path().join("remote.git");
    let origin = remote.to_str().unwrap();
    git(parent, &["clone", "--bare", ".", origin]);
    git(parent, &["remote", "add", "origin", origin]);
    fs::write(parent.join("private.txt"), "uncommitted").unwrap();
    let builder = chat.start(HelperKind::Builder, FINISHES);
    let Place::Worktree(copy) = &builder.place else {
        panic!("a builder works in its own copy");
    };
    let folder = Path::new(&copy.path);
    let open = || {
        chat.client
            .post(
                &routes::thread_pull_request(&builder.thread.id),
                &json!({"title":"Build","body":""}),
            )
            .unwrap()
    };
    let refused = || {
        let reply = open();
        assert_eq!(reply.status, 409, "{}", reply.body);
        assert!(reply.body["error"].as_str().unwrap().contains("snapshot"));
        assert_eq!(
            git(&remote, &["branch", "--format=%(refname:short)"]),
            "main"
        );
        assert!(chat.engine.fake_gh_runs().is_empty());
    };
    refused();
    fs::write(folder.join("README.md"), "builder").unwrap();
    git(folder, &["commit", "-am", "builder"]);
    refused();

    git(folder, &["rebase", "--onto", "main", "HEAD^"]);
    let reply = open();
    assert_eq!(reply.status, 201, "{}", reply.body);
    let branch = copy.branch.as_deref().unwrap();
    assert_eq!(
        git(&remote, &["rev-parse", branch]),
        git(folder, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_parent_cannot_open_a_pull_request_with_its_builders_snapshot_merged_in() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let parent = Path::new(&chat.workspace.path);
    let remote = chat.root.path().join("remote.git");
    let origin = remote.to_str().unwrap();
    git(parent, &["clone", "--bare", ".", origin]);
    git(parent, &["remote", "add", "origin", origin]);
    git(parent, &["checkout", "-b", "feature"]);
    fs::write(parent.join("private.txt"), "uncommitted").unwrap();
    let builder = chat.start(HelperKind::Builder, FINISHES);
    let Place::Worktree(copy) = &builder.place else {
        panic!("a builder works in its own copy");
    };
    let folder = Path::new(&copy.path);
    fs::write(folder.join("README.md"), "builder").unwrap();
    git(folder, &["commit", "-am", "builder"]);
    let built = git(folder, &["rev-parse", "HEAD"]);
    fs::remove_file(parent.join("private.txt")).unwrap();
    let clean = git(parent, &["rev-parse", "HEAD"]);
    let open = || {
        chat.client
            .post(
                &routes::thread_pull_request(&chat.parent.id),
                &json!({"title":"Build","body":""}),
            )
            .unwrap()
    };

    git(
        parent,
        &[
            "merge",
            "--no-ff",
            "-m",
            "merge",
            copy.branch.as_deref().unwrap(),
        ],
    );
    let refused = open();
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"].as_str().unwrap().contains("snapshot"),
        "{}",
        refused.body
    );
    assert_eq!(
        git(&remote, &["branch", "--format=%(refname:short)"]),
        "main"
    );
    assert!(chat.engine.fake_gh_runs().is_empty());

    git(parent, &["reset", "--hard", &clean]);
    git(parent, &["cherry-pick", &built]);
    let opened = open();
    assert_eq!(opened.status, 201, "{}", opened.body);
    assert_eq!(
        git(&remote, &["rev-parse", "feature"]),
        git(parent, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_builders_report_says_how_many_files_it_did_not_commit() {
    let chat = chat(yolo(), PlaceRequest::NewWorktree);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let builder = chat.start(HelperKind::Builder, FINISHES);
    assert!(!chat.wait_for_reports(1)[0].contains("not committed"));
    let Place::Worktree(copy) = &builder.place else {
        panic!("a builder works in its own copy");
    };
    std::fs::write(format!("{}/forgotten.txt", copy.path), "new").unwrap();
    post(
        &chat.engine.agent(&chat.parent.id),
        &builder.thread,
        "one more thing",
    );

    let reports = chat.wait_for_reports(2);

    assert!(
        reports[1].contains(" 1 file was not committed."),
        "{reports:?}"
    );
}

#[test]
fn helpers_never_go_past_what_their_parent_may_do() {
    let planning = chat(
        ThreadSettings {
            plan_mode: true,
            ..ThreadSettings::default()
        },
        PlaceRequest::ProjectFolder,
    );
    let build = json!({ "kind": "builder", "name": "Build", "task": FINISHES });
    let refused = planning.ask_as(&planning.parent.id, &build);
    assert_eq!(refused.status, 403, "{}", refused.body);

    planning.use_sonnet_low_for(HelperKind::Reader);
    let reader = planning.start(HelperKind::Reader, KEEPS_WORKING);
    assert_eq!(reader.settings.permission, Permission::AskMe);
    let nested = planning.ask_as(
        &reader.thread.id,
        &json!({ "kind": "reader", "name": "Look", "task": FINISHES }),
    );
    assert_eq!(nested.status, 409, "{}", nested.body);

    let changes = ThreadSettings {
        plan_mode: false,
        ..reader.settings
    };
    let refused = planning
        .client
        .put(&routes::thread_settings(&reader.thread.id), &changes)
        .unwrap();
    assert_eq!(refused.status, 409, "{}", refused.body);

    let by_the_user = planning.client.post(routes::HELPERS, &build).unwrap();
    assert_eq!(by_the_user.status, 400, "{}", by_the_user.body);
}

#[test]
fn stopping_the_chat_stops_its_helpers_without_waking_it() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let reader = chat.start(HelperKind::Reader, KEEPS_WORKING);
    let builder = chat.start(HelperKind::Builder, KEEPS_WORKING);
    wait_for_turn(&chat.client, &reader.thread, true);
    wait_for_turn(&chat.client, &builder.thread, true);
    let stopped = chat
        .client
        .post(&routes::thread_stop(&chat.parent.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    wait_for_turn(&chat.client, &reader.thread, false);
    wait_for_turn(&chat.client, &builder.thread, false);
    assert_eq!(
        chat.wait_for_ends(2),
        [HelperEnd::Stopped, HelperEnd::Stopped]
    );
    assert!(chat.reports().is_empty());
}

#[test]
fn a_lead_stopping_its_builder_gets_no_handoff() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let builder = chat.start(HelperKind::Builder, KEEPS_WORKING);
    wait_for_turn(&chat.client, &builder.thread, true);
    let stopped = chat
        .engine
        .agent(&chat.parent.id)
        .post(&routes::thread_stop(&builder.thread.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    wait_for_turn(&chat.client, &builder.thread, false);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Stopped]);
    assert!(chat.reports().is_empty());
}

#[test]
fn a_follow_up_starts_the_helper_again_and_brings_a_second_report() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reader = chat.start(HelperKind::Reader, FINISHES);
    chat.wait_for_reports(1);
    post(
        &chat.engine.agent(&chat.parent.id),
        &reader.thread,
        "now the lexer",
    );
    chat.wait_for_reports(2);
    assert_eq!(chat.wait_for_ends(2), [HelperEnd::Done, HelperEnd::Done]);
    let starts = chat
        .parent_events()
        .into_iter()
        .filter(|event| matches!(event, ThreadEventBody::HelperStarted { .. }))
        .count();
    assert_eq!(starts, 2);
}

#[test]
fn a_helper_that_was_working_when_kratos_closed_shows_as_stopped() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reader = chat.start(HelperKind::Reader, KEEPS_WORKING);
    wait_for_turn(&chat.client, &reader.thread, true);
    let Chat {
        root,
        engine,
        workspace,
        parent,
        ..
    } = chat;
    engine.kill();
    let engine = RunningEngine::start(&root.path().join("kratos"));
    let reopened = Chat {
        client: engine.client(),
        root,
        engine,
        workspace,
        parent,
    };
    assert_eq!(reopened.wait_for_ends(1), [HelperEnd::Stopped]);
    assert_eq!(
        thread_details(&reopened.client, &reader.thread).helper_of,
        reader.helper_of
    );
    assert_eq!(reopened.workspace.id, reopened.parent.workspace_id);
}

#[test]
fn an_agent_can_look_up_the_models_of_a_provider() {
    let chat = chat(ThreadSettings::default(), PlaceRequest::ProjectFolder);
    let offers: Vec<ProviderOffer> = chat
        .engine
        .agent(&chat.parent.id)
        .get(routes::MODELS)
        .unwrap()
        .parse()
        .unwrap();
    let offered: Vec<Provider> = offers.iter().map(|offer| offer.provider).collect();
    assert_eq!(offered, Provider::ALL);
    let ProviderModels::Listed { models } = &offers[2].models else {
        panic!("Antigravity lists its models: {offers:?}");
    };
    assert_eq!(models[0].id, "claude-sonnet-5-5");
    assert_eq!(models[0].efforts, [Effort::Low, Effort::High]);
}

#[test]
fn messaging_an_active_helper_after_its_parent_is_archived_succeeds() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reader = chat.start(HelperKind::Reader, FINISHES);
    chat.wait_for_reports(1);
    let stopped = chat
        .client
        .post(&routes::thread_stop(&chat.parent.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let deadline = Instant::now() + WAIT;
    while !thread_details(&chat.client, &chat.parent).queue.is_empty()
        || thread_details(&chat.client, &chat.parent)
            .running_turn
            .is_some()
    {
        assert!(Instant::now() < deadline, "parent never became idle");
        std::thread::sleep(Duration::from_millis(5));
    }

    let archived = chat
        .client
        .post(
            &routes::thread_archive(&chat.parent.id),
            &json!({ "files": "keep" }),
        )
        .unwrap();
    assert_eq!(archived.status, 200, "{}", archived.body);

    let reply = chat
        .client
        .post(
            &routes::thread_messages(&reader.thread.id),
            &json!({ "input": [{ "type": "text", "text": "one more check" }] }),
        )
        .unwrap();
    assert_eq!(reply.status, 201, "{}", reply.body);
}

fn paused_reader(chat: &Chat) -> ThreadDetails {
    let saved = chat
        .client
        .put(
            routes::HELPER_MODELS,
            &json!({ "kind": "reader", "model": {
                "use": "chosen", "provider": "antigravity", "model": "missing",
            } }),
        )
        .unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);
    let reader = chat.start(HelperKind::Reader, FINISHES);
    assert_eq!(chat.wait_for_ends(1).len(), 1);
    assert!(
        thread_details(&chat.client, &reader.thread)
            .paused
            .is_some(),
        "helper should be paused after model refusal"
    );
    reader
}

struct HalfSentMessage {
    stream: BufReader<TcpStream>,
    body: String,
}

impl HalfSentMessage {
    fn from_parent(chat: &Chat, target: &ThreadId, text: &str) -> HalfSentMessage {
        let body = json!({ "text": text }).to_string();
        let mut stream = BufReader::new(chat.engine.connect());
        write!(
            stream.get_mut(),
            "POST /api/threads/{target}/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
            chat.engine.agent_key(&chat.parent.id),
            body.len()
        )
        .unwrap();
        let mut accepted = String::new();
        stream.read_line(&mut accepted).unwrap();
        assert!(accepted.contains(" 100 "), "{accepted}");
        stream.read_line(&mut String::new()).unwrap();
        HalfSentMessage { stream, body }
    }

    fn finish(mut self) -> String {
        self.stream
            .get_mut()
            .write_all(self.body.as_bytes())
            .unwrap();
        let mut reply = String::new();
        self.stream.read_to_string(&mut reply).unwrap();
        reply
    }
}

#[test]
fn a_message_refused_because_its_chat_stopped_does_not_wait_in_the_helper() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let reader = paused_reader(&chat);
    post(&chat.client, &reader.thread, "from the user");
    let late = HalfSentMessage::from_parent(&chat, &reader.thread.id, "from the stopped chat");

    let stopped = chat
        .client
        .post(&routes::thread_stop(&chat.parent.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let refused = late.finish();

    assert!(refused.starts_with("HTTP/1.1 409"), "{refused}");
    let helper = thread_details(&chat.client, &reader.thread);
    let waiting: Vec<Vec<MessageInput>> = [helper.queue, helper.drafts]
        .concat()
        .into_iter()
        .map(|message| message.input)
        .collect();
    let text = |text: &str| {
        vec![MessageInput::Text {
            text: RequiredText::new(text).unwrap(),
        }]
    };
    assert!(waiting.contains(&text("from the user")), "{waiting:?}");
    assert!(
        !waiting.contains(&text("from the stopped chat")),
        "{waiting:?}"
    );
}

#[test]
fn sending_a_follow_up_to_a_paused_helper_does_not_show_it_as_working() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let reader = paused_reader(&chat);

    post(&chat.client, &reader.thread, "follow up while paused");

    let starts = chat
        .parent_events()
        .into_iter()
        .filter(|event| matches!(event, ThreadEventBody::HelperStarted { .. }))
        .count();
    let ends = chat
        .parent_events()
        .into_iter()
        .filter(|event| matches!(event, ThreadEventBody::HelperEnded { .. }))
        .count();
    assert_eq!(
        starts, ends,
        "a paused helper with a queued follow-up must not be left shown as working forever"
    );
}

#[test]
fn resuming_a_paused_helper_reports_the_result_back_to_the_parent() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let saved = chat
        .client
        .put(
            routes::HELPER_MODELS,
            &json!({ "kind": "reader", "model": {
                "use": "chosen", "provider": "antigravity", "model": "missing",
            } }),
        )
        .unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);

    let reader = chat.start(HelperKind::Reader, FINISHES);
    assert_eq!(chat.wait_for_ends(1).len(), 1);
    let details = thread_details(&chat.client, &reader.thread);
    assert!(details.paused.is_some());

    let fixed = ThreadSettings {
        model: RequiredText::new("claude-sonnet-5-5"),
        effort: Some(Effort::Low),
        ..details.settings
    };
    let updated = chat
        .client
        .put(&routes::thread_settings(&reader.thread.id), &fixed)
        .unwrap();
    assert_eq!(updated.status, 200, "{}", updated.body);

    let resumed = chat
        .client
        .post(&routes::thread_resume(&reader.thread.id), &json!({}))
        .unwrap();
    assert_eq!(resumed.status, 200, "{}", resumed.body);

    let deadline = Instant::now() + WAIT;
    while !thread_details(&chat.client, &reader.thread)
        .queue
        .is_empty()
        || thread_details(&chat.client, &reader.thread)
            .running_turn
            .is_some()
    {
        assert!(Instant::now() < deadline, "resumed helper never finished");
        std::thread::sleep(Duration::from_millis(5));
    }

    let reports = chat.wait_for_reports(2);
    assert!(reports[1].contains("word"), "{reports:?}");
    assert_eq!(chat.wait_for_ends(2)[1], HelperEnd::Done);
}

#[test]
fn naming_the_same_model_as_the_setting_keeps_the_chosen_effort() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reply = chat.ask_as(
        &chat.parent.id,
        &json!({
            "kind": "reader",
            "name": "Look",
            "task": FINISHES,
            "model": "claude-sonnet-5-5",
        }),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let reader: ThreadDetails = reply.parse().unwrap();
    assert_eq!(reader.thread.provider, Provider::Antigravity);
    assert_eq!(
        reader.settings.model,
        RequiredText::new("claude-sonnet-5-5")
    );
    assert_eq!(reader.settings.effort, Some(Effort::Low));
}

#[test]
fn retrying_a_draft_on_a_helper_reports_the_result_back_to_the_parent() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let reader = chat.start(HelperKind::Reader, KEEPS_WORKING);
    wait_for_turn(&chat.client, &reader.thread, true);

    post(&chat.client, &reader.thread, FINISHES);
    let stopped = chat
        .client
        .post(&routes::thread_stop(&reader.thread.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    wait_for_turn(&chat.client, &reader.thread, false);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Stopped]);
    assert!(chat.wait_for_reports(1)[0].contains("was stopped by the user."));

    let details = thread_details(&chat.client, &reader.thread);
    assert_eq!(details.drafts.len(), 1, "stopped follow-up becomes a draft");
    let draft_id = details.drafts[0].id.clone();

    let retried = chat
        .client
        .post(
            &routes::message_retry(&reader.thread.id, &draft_id),
            &json!({}),
        )
        .unwrap();
    assert_eq!(retried.status, 200, "{}", retried.body);

    let deadline = Instant::now() + WAIT;
    while !thread_details(&chat.client, &reader.thread)
        .queue
        .is_empty()
        || thread_details(&chat.client, &reader.thread)
            .running_turn
            .is_some()
    {
        assert!(Instant::now() < deadline, "retried draft never finished");
        std::thread::sleep(Duration::from_millis(5));
    }

    let reports = chat.wait_for_reports(2);
    assert!(reports[1].contains("word"), "{reports:?}");
    assert_eq!(chat.wait_for_ends(2)[1], HelperEnd::Done);
}

#[test]
fn stopping_a_helper_before_its_turn_starts_marks_it_stopped() {
    let chat = chat_with(yolo(), PlaceRequest::ProjectFolder, |home| {
        RunningEngine::start_with_slow_codex(home, 5_000)
    });
    let reply = chat.ask_as(
        &chat.parent.id,
        &json!({
            "kind": "reader",
            "name": "Check the parser",
            "task": FINISHES,
            "provider": "codex",
        }),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let reader: ThreadDetails = reply.parse().unwrap();
    assert_eq!(reader.thread.provider, Provider::Codex);

    let stopped = chat
        .client
        .post(&routes::thread_stop(&reader.thread.id), &json!({}))
        .unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);

    let details = thread_details(&chat.client, &reader.thread);
    assert!(details.running_turn.is_none());
    assert!(details.queue.is_empty());
    assert_eq!(details.drafts.len(), 1);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Stopped]);
    assert!(chat.wait_for_reports(1)[0].contains("It had not completed any steps yet."));
}

#[test]
fn handing_off_a_helper_to_another_provider_reports_its_answer_to_the_parent() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let reply = chat.ask_as(
        &chat.parent.id,
        &json!({
            "kind": "reader",
            "name": "Check the parser",
            "task": FINISHES,
            "provider": "codex",
        }),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let reader: ThreadDetails = reply.parse().unwrap();
    assert_eq!(reader.thread.provider, Provider::Codex);

    chat.engine.start_turn();
    wait_for_turn(&chat.client, &reader.thread, true);
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_for_turn(&chat.client, &reader.thread, false);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
    let initial_reports = chat.wait_for_reports(1);
    assert_eq!(initial_reports.len(), 1);

    let handed_off = chat
        .client
        .post(
            &routes::thread_handoff(&reader.thread.id),
            &json!({
                "provider": "antigravity",
                "model": "claude-sonnet-5-5",
                "effort": "low",
                "input": [{ "type": "text", "text": FINISHES }],
            }),
        )
        .unwrap();
    assert_eq!(handed_off.status, 200, "{}", handed_off.body);

    let deadline = Instant::now() + WAIT;
    while !thread_details(&chat.client, &reader.thread)
        .queue
        .is_empty()
        || thread_details(&chat.client, &reader.thread)
            .running_turn
            .is_some()
    {
        assert!(
            Instant::now() < deadline,
            "handed-off helper never finished"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let reports = chat.wait_for_reports(2);
    assert!(reports[1].contains("word"), "{reports:?}");
    assert_eq!(chat.wait_for_ends(2)[1], HelperEnd::Done);
}

fn start_on_codex(chat: &Chat) -> Thread {
    codex_helper(chat, HelperKind::Reader)
}

fn codex_helper(chat: &Chat, kind: HelperKind) -> Thread {
    let reply = chat.ask_as(
        &chat.parent.id,
        &json!({ "kind": kind, "name": "Check the parser", "task": FINISHES, "provider": "codex" }),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    chat.engine.start_turn();
    reply.parse::<ThreadDetails>().unwrap().thread
}

fn start_lead(chat: &Chat) {
    let message = post(&chat.client, &chat.parent, "delegate");
    let log = chat.engine.fake_claude_log();
    first_process_received(&log);
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": message.id } }),
    );
    wait_for_turn(&chat.client, &chat.parent, true);
}

fn delegate(chat: &Chat) -> (Mcp, Thread) {
    start_lead(chat);
    let helper = start_on_codex(chat);
    wait_for_turn(&chat.client, &helper, true);
    (Mcp::start(&chat.engine, &chat.parent), helper)
}

fn ran_command(chat: &Chat, command: &str) {
    chat.engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0,
                "item": { "type": "commandExecution", "id": command, "command": command,
                          "commandActions": [], "cwd": chat.workspace.path,
                          "status": "completed", "exitCode": 0, "aggregatedOutput": "" } }),
    ));
}

#[test]
fn a_helper_without_a_reply_reports_its_latest_completed_step() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    start_on_codex(&chat);
    ran_command(&chat, "cargo check");
    ran_command(&chat, "cargo test");
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    let reports = chat.wait_for_reports(1);
    assert!(
        reports[0].contains("Latest step: Ran cargo test."),
        "{reports:?}"
    );
    assert!(!reports[0].contains("It left no message."));
}

#[test]
fn a_user_stopping_one_builder_leaves_the_lead_running_with_one_handoff() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    start_lead(&chat);
    let turn = thread_details(&chat.client, &chat.parent).running_turn;
    let builder = codex_helper(&chat, HelperKind::Builder);
    wait_for_turn(&chat.client, &builder, true);
    let Place::Worktree(copy) = place_of(&chat.client, &builder) else {
        panic!("the builder has a worktree");
    };
    fs::write(Path::new(&copy.path).join("parser.rs"), "work in progress").unwrap();
    ran_command(&chat, "cargo check");
    said(&chat, "Parser checked");
    stop_as_the_user(&chat, &builder);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Stopped]);
    let lead = thread_details(&chat.client, &chat.parent);
    assert_eq!(lead.running_turn, turn);
    assert_eq!(chat.reports().len(), 1);
    assert_eq!(lead.queue.len(), 1);
    assert_eq!(
        lead.queue[0].origin,
        MessageOrigin::HelperReport {
            helper: builder.id.clone()
        }
    );
    let [MessageInput::Text { text }] = lead.queue[0].input.as_slice() else {
        panic!("a single text handoff");
    };
    let report = text.as_str();
    for fact in [
        &format!(
            "\"Check the parser\" (thread {}) was stopped by the user.",
            builder.id
        ),
        "Do not restart it or redo its work. Check what it left, and ask the user if the rest of the task depends on it.",
        &copy.path,
        copy.branch.as_deref().unwrap(),
        "1 file was not committed.",
        "Latest step: Ran cargo check.",
        "Parser checked",
    ] {
        assert!(report.contains(fact), "missing {fact} in {report}");
    }
}

fn stop_as_the_user(chat: &Chat, builder: &Thread) {
    let stop = || {
        let stopped = chat
            .client
            .post(&routes::thread_stop(&builder.id), &json!({}))
            .unwrap();
        assert_eq!(stopped.status, 200, "{}", stopped.body);
    };
    std::thread::scope(|scope| {
        scope.spawn(stop);
        chat.engine.fake_codex_held("turn/interrupt", 1);
        chat.engine.fake_codex_request(codex_control::complete(
            "thread-A",
            "turn-1",
            "interrupted",
        ));
    });
    wait_for_turn(&chat.client, builder, false);
    stop();
}

#[test]
fn a_lead_waiting_on_a_builder_the_user_stops_still_gets_the_handoff() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    start_lead(&chat);
    let builder = codex_helper(&chat, HelperKind::Builder);
    wait_for_turn(&chat.client, &builder, true);
    let Place::Worktree(copy) = place_of(&chat.client, &builder) else {
        panic!("the builder has a worktree");
    };
    let mut mcp = Mcp::start(&chat.engine, &chat.parent);
    start_waiting(&mut mcp, &builder);
    ran_command(&chat, "cargo check");
    said(&chat, "Parser checked");

    stop_as_the_user(&chat, &builder);

    let outcome = waited(&mut mcp);
    assert_eq!(outcome["state"], "turnEnded", "{outcome}");
    assert_eq!(outcome["outcome"]["outcome"], "interrupted", "{outcome}");
    chat.wait_for_reports(1);
    let queue = thread_details(&chat.client, &chat.parent).queue;
    let [handoff] = queue.as_slice() else {
        panic!("one handoff, not {queue:?}");
    };
    let [MessageInput::Text { text }] = handoff.input.as_slice() else {
        panic!("a single text handoff");
    };
    for fact in [
        "was stopped by the user.",
        "Do not restart it or redo its work",
        &copy.path,
        "Latest step: Ran cargo check.",
        "Parser checked",
    ] {
        assert!(text.as_str().contains(fact), "missing {fact} in {text:?}");
    }
}

fn waiting_lead(chat: &Chat) -> Mcp {
    let (mut mcp, helper) = delegate(chat);
    start_waiting(&mut mcp, &helper);
    mcp
}

fn finish_with_reply(chat: &Chat) {
    said(chat, "Parser checked");
    complete_first_turn(chat);
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
}

fn assert_no_active_reports(chat: &Chat) {
    let deadline = Instant::now() + WAIT;
    loop {
        let mut active = HashSet::new();
        for event in chat.parent_events() {
            match event {
                ThreadEventBody::MessageQueued {
                    message_id,
                    origin: MessageOrigin::HelperReport { .. },
                    ..
                } => {
                    active.insert(message_id);
                }
                ThreadEventBody::MessageStatusChanged {
                    message_id,
                    status: MessageStatus::Cancelled,
                } => {
                    active.remove(&message_id);
                }
                _ => {}
            }
        }
        if active.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "unexpected reports: {active:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn mcp_wait_returns_the_reply_without_an_extra_helper_report() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let mut mcp = waiting_lead(&chat);
    finish_with_reply(&chat);
    let answer = mcp.answer_to(&json!("wait"));
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let outcome: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(outcome["state"], "turnEnded");
    assert_eq!(outcome["reply"], "Parser checked");
    assert_no_active_reports(&chat);
}

fn batch_wait(chat: &Chat) -> (Mcp, [ThreadId; 2], u16) {
    let (mut mcp, first) = delegate(chat);
    let port = codex_control::read_port(&chat.engine.fake_codex_control_file()).unwrap();
    let second = start_on_codex(chat);
    wait_for_turn(&chat.client, &second, true);
    let ids = [first.id, second.id];
    mcp.write(json!({
        "jsonrpc": "2.0", "id": "batch", "method": "tools/call",
        "params": { "name": "wait_for_turn", "arguments": { "threadIds": ids, "timeoutSeconds": 30 } }
    }));
    let (short, refused) = mcp.tool(
        "wait_for_turn",
        json!({ "threadIds": ids, "timeoutSeconds": 1 }),
    );
    assert!(!refused, "{short}");
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(short["results"][index]["threadId"], json!(id));
        assert_eq!(short["results"][index]["state"], "timedOut");
    }
    finish_with_reply(chat);
    (mcp, ids, port)
}

fn finish_first_helper(port: u16) {
    let request = codex_control::complete("thread-A", "turn-1", "completed");
    let answer = fake_codex_at(port, request.method, request.params).unwrap();
    assert!(answer.get("error").is_none(), "{answer}");
}

#[test]
fn mcp_batch_wait_returns_both_results_in_input_order_without_duplicate_reports() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, ids, port) = batch_wait(&chat);
    finish_first_helper(port);
    let answer = mcp.answer_to(&json!("batch"));
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    let outcome: Value =
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        outcome,
        json!({ "results": [
        { "threadId": ids[0], "state": "turnEnded", "outcome": { "outcome": "completed" }, "reply": null },
        { "threadId": ids[1], "state": "turnEnded", "outcome": { "outcome": "completed" }, "reply": "Parser checked" }
    ] })
    );
    assert_eq!(chat.wait_for_ends(2), [HelperEnd::Done, HelperEnd::Done]);
    assert_no_active_reports(&chat);
}

#[test]
fn cancelling_an_mcp_batch_wait_preserves_even_the_already_finished_helpers_report() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, ids, port) = batch_wait(&chat);
    assert!(chat.wait_for_reports(1)[0].contains("Parser checked"));
    mcp.write(
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                      "params": { "requestId": "batch" } }),
    );
    let answer = mcp.answer_to(&json!("batch"));
    assert_eq!(answer["result"]["content"][0]["text"], "Cancelled");
    finish_first_helper(port);
    assert_eq!(chat.wait_for_reports(2).len(), 2);
    let lead = thread_details(&chat.client, &chat.parent);
    assert_eq!(lead.queue.len(), 2);
    for helper in ids {
        assert!(lead.queue.iter().any(|message| message.origin
            == MessageOrigin::HelperReport {
                helper: helper.clone()
            }));
    }
}

#[test]
fn cancelled_and_timed_out_mcp_waits_leave_the_helper_report_for_the_lead() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let mut mcp = waiting_lead(&chat);
    mcp.write(
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                      "params": { "requestId": "wait" } }),
    );
    let answer = mcp.answer_to(&json!("wait"));
    assert_eq!(answer["result"]["content"][0]["text"], "Cancelled");
    finish_with_reply(&chat);
    let reports = chat.wait_for_reports(1);
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("Parser checked"));
    let lead = thread_details(&chat.client, &chat.parent);
    assert_eq!(lead.queue.len(), 1);
    assert!(matches!(
        lead.queue[0].origin,
        MessageOrigin::HelperReport { .. }
    ));
}

#[test]
fn mcp_wait_takes_a_blocking_question_but_leaves_the_run_report() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, helper) = delegate(&chat);
    chat.engine.fake_codex_request(codex_control::ask(
        Some("question-1".into()),
        "item/tool/requestUserInput",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "itemId": "q1", "isBlocking": true,
                "questions": [{ "id": "color", "header": "Color", "question": "Which color?",
                                "options": [{ "label": "Red", "description": "Red" }] }] }),
    ));
    assert!(chat.wait_for_reports(1)[0].contains("Which color?"));
    let (outcome, refused) = mcp.tool("wait_for_turn", json!({ "threadId": helper.id }));
    assert!(
        !refused && outcome["state"] == "waitingForInput",
        "{outcome}"
    );
    assert_no_active_reports(&chat);
    let (answer, refused) = mcp.tool(
        "answer_question",
        json!({
            "questionId": outcome["questions"][0]["id"], "answers": { "color": ["Red"] }
        }),
    );
    assert!(!refused, "{answer}");
    finish_with_reply(&chat);
    assert!(chat.wait_for_reports(2)[1].contains("Parser checked"));
}

#[test]
fn only_the_parent_thread_can_claim_a_helper_delivery() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    let other = chat.engine.create_thread_of(Provider::Claude);
    for client in [&chat.engine.agent(&other.id), &chat.client] {
        let reply = claim_run_ends(client, &[&helper.id]);
        assert_eq!(reply.status, 403, "{}", reply.body);
    }
}

fn claim_run_ends(client: &Client, helpers: &[&ThreadId]) -> kratos_api_client::ApiReply {
    let claims: Vec<Value> = helpers
        .iter()
        .map(|helper| json!({ "helper": helper, "kind": "runEnd", "settledSeq": 1_000 }))
        .collect();
    client
        .post(
            routes::HELPER_CLAIM_DELIVERIES,
            &json!({ "claims": claims }),
        )
        .unwrap()
}

#[test]
fn a_batch_with_someone_elses_helper_claims_none_of_them() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (_mcp, helper) = delegate(&chat);
    finish_with_reply(&chat);
    chat.wait_for_reports(1);
    let other = chat.engine.create_thread_of(Provider::Claude);
    let lead = chat.engine.agent(&chat.parent.id);

    let refused = claim_run_ends(&lead, &[&helper.id, &other.id]);
    assert_eq!(refused.status, 403, "{}", refused.body);
    let queue = thread_details(&chat.client, &chat.parent).queue;
    assert_eq!(queue.len(), 1, "the report still waits for the lead");

    let claimed = claim_run_ends(&lead, &[&helper.id, &helper.id]);
    assert_eq!(claimed.status, 200, "{}", claimed.body);
    assert_eq!(
        claimed.body,
        json!({ "outcomes": ["claimed", "alreadyClaimedByWait"] })
    );
    assert_no_active_reports(&chat);
}

#[test]
fn a_report_the_lead_already_read_is_not_claimed_again() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    wait_for_turn(&chat.client, &helper, true);
    finish_with_reply(&chat);
    chat.wait_for_reports(1);
    let log = chat.engine.fake_claude_log();
    let report = first_process_received(&log)
        .into_iter()
        .find(|frame| frame["type"] == "user")
        .expect("the report reached the lead");
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": report["uuid"] } }),
    );
    wait_for_turn(&chat.client, &chat.parent, true);
    let before = chat.parent_events();

    let lead = chat.engine.agent(&chat.parent.id);
    let reply = claim_run_ends(&lead, &[&helper.id]);

    assert_eq!(
        reply.body,
        json!({ "outcomes": ["alreadyDeliveredByFollow"] })
    );
    assert_eq!(chat.parent_events(), before, "the report stays accepted");
}

#[test]
fn of_two_waits_on_one_helper_only_one_returns_its_reply() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut first, helper) = delegate(&chat);
    let mut second = Mcp::start(&chat.engine, &chat.parent);
    for mcp in [&mut first, &mut second] {
        start_waiting(mcp, &helper);
    }
    finish_with_reply(&chat);

    let mut outcomes = [waited(&mut first), waited(&mut second)];
    outcomes.sort_by_key(|outcome| outcome["state"].to_string());

    assert_eq!(outcomes[0]["state"], "alreadyDelivered", "{outcomes:?}");
    assert!(outcomes[0].get("reply").is_none(), "{outcomes:?}");
    assert!(
        outcomes[0]["note"]
            .as_str()
            .unwrap()
            .contains("read_thread")
    );
    assert_eq!(outcomes[1]["state"], "turnEnded", "{outcomes:?}");
    assert_eq!(outcomes[1]["reply"], "Parser checked");
    assert_no_active_reports(&chat);
}

#[test]
fn a_wait_returns_a_reply_the_helper_wrote_before_the_lead_waited() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, helper) = delegate(&chat);
    said(&chat, "Parser checked");
    ran_command(&chat, "cargo test");
    wait_until_heard(&chat, &helper, "cargo test");
    start_waiting(&mut mcp, &helper);
    complete_first_turn(&chat);

    let outcome = waited(&mut mcp);
    assert_eq!(outcome["state"], "turnEnded", "{outcome}");
    assert_eq!(outcome["reply"], "Parser checked");
    assert_no_active_reports(&chat);
}

#[test]
fn a_wait_on_a_helper_without_a_reply_returns_its_latest_step() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, helper) = delegate(&chat);
    ran_command(&chat, "cargo check");
    wait_until_heard(&chat, &helper, "cargo check");
    start_waiting(&mut mcp, &helper);
    ran_command(&chat, "cargo test");
    complete_first_turn(&chat);

    let outcome = waited(&mut mcp);
    assert_eq!(outcome["state"], "turnEnded", "{outcome}");
    assert_eq!(outcome["reply"], "Latest step: Ran cargo test.");
    assert_no_active_reports(&chat);
}

fn said(chat: &Chat, text: &str) {
    chat.engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0,
                "item": { "type": "agentMessage", "id": "r1", "text": text } }),
    ));
}

fn complete_first_turn(chat: &Chat) {
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
}

fn wait_until_heard(chat: &Chat, helper: &Thread, words: &str) {
    super::handoff::wait_until("showed the step", || {
        chat.events_of(&helper.id).iter().any(|event| {
            matches!(event, ThreadEventBody::ItemCompleted { item, .. }
                if serde_json::to_string(item).unwrap().contains(words))
        })
    });
}

fn start_waiting(mcp: &mut Mcp, helper: &Thread) {
    mcp.write(json!({
        "jsonrpc": "2.0", "id": "wait", "method": "tools/call",
        "params": { "name": "wait_for_turn", "arguments": { "threadId": helper.id, "timeoutSeconds": 30 } }
    }));
    let (short, refused) = mcp.tool(
        "wait_for_turn",
        json!({ "threadId": helper.id, "timeoutSeconds": 1 }),
    );
    assert!(!refused && short["state"] == "timedOut", "{short}");
}

fn waited(mcp: &mut Mcp) -> Value {
    let answer = mcp.answer_to(&json!("wait"));
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn codex_usage(allowed: bool, used: u8, resets_at: u64) -> Value {
    json!({
        "accountId": "account-1",
        "ordinaryUsageAllowed": allowed,
        "rateLimits": { "limitId": "codex", "planType": "plus", "primary": {
            "usedPercent": used, "windowDurationMins": 300, "resetsAt": resets_at,
        } },
    })
}

fn stop_at_the_usage_limit(chat: &Chat, resets_after: Duration) -> u64 {
    let resets_at = (SystemTime::now() + resets_after)
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    chat.engine
        .fake_codex("test/rateLimits", codex_usage(false, 100, resets_at));
    chat.engine.fake_codex_request(codex_control::emit(
        "turn/completed",
        json!({ "threadId": "thread-A", "turn": {
            "id": "turn-1", "items": [], "status": "failed",
            "error": { "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" },
        } }),
    ));
    let ends = chat.wait_for_ends(1);
    assert!(matches!(ends[0], HelperEnd::Failed { .. }), "{ends:?}");
    resets_at
}

fn finish_second_codex_turn(chat: &Chat) {
    chat.engine.fake_codex_held("turn/start", 2);
    chat.engine
        .fake_codex_request(codex_control::settle_start("turn-2", "inProgress", None));
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-2", "completed"));
}

fn last_continuation(chat: &Chat, thread: &Thread) -> Option<ContinuationState> {
    chat.events_of(&thread.id)
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::ContinuationChanged { continuation } => Some(continuation.state),
            _ => None,
        })
        .next_back()
}

fn wait_until_scheduled(chat: &Chat, thread: &Thread) {
    let deadline = Instant::now() + WAIT;
    while last_continuation(chat, thread) != Some(ContinuationState::Scheduled) {
        assert!(Instant::now() < deadline, "the helper was never scheduled");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_helper_that_continues_after_a_usage_limit_reports_its_answer() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    ran_command(&chat, "cargo check");
    let resets_at = stop_at_the_usage_limit(&chat, Duration::from_secs(4));
    wait_until_scheduled(&chat, &helper);
    assert!(chat.wait_for_reports(1)[0].contains("Latest step: Ran cargo check."));
    chat.engine
        .fake_codex("test/rateLimits", codex_usage(true, 0, resets_at));

    finish_second_codex_turn(&chat);

    assert_eq!(chat.wait_for_ends(2)[1], HelperEnd::Done);
    assert_eq!(chat.wait_for_reports(2).len(), 2);
}

fn stopping_cancels_the_automatic_continue(stopped_thread: impl Fn(&Chat, &Thread) -> ThreadId) {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    stop_at_the_usage_limit(&chat, Duration::from_secs(3600));
    wait_until_scheduled(&chat, &helper);

    let stopped = chat
        .client
        .post(
            &routes::thread_stop(&stopped_thread(&chat, &helper)),
            &json!({}),
        )
        .unwrap();

    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let continuation = last_continuation(&chat, &helper);
    assert!(
        matches!(continuation, Some(ContinuationState::AwaitingUser { .. })),
        "{continuation:?}"
    );
}

#[test]
fn stopping_a_chat_keeps_a_helper_at_its_usage_limit_from_continuing_by_itself() {
    stopping_cancels_the_automatic_continue(|chat, _| chat.parent.id.clone());
}

#[test]
fn stopping_a_helper_at_its_usage_limit_keeps_it_from_continuing_by_itself() {
    stopping_cancels_the_automatic_continue(|_, helper| helper.id.clone());
}

#[test]
fn a_chat_gives_out_no_work_while_it_is_stopping() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    let finished = chat.start(HelperKind::Reader, FINISHES);
    chat.wait_for_reports(1);
    start_on_codex(&chat);
    let new_helper = json!({ "kind": "reader", "name": "Too late", "task": FINISHES });
    let agent = chat.engine.agent(&chat.parent.id);
    let messages = format!("/api/threads/{}/messages", finished.thread.id);
    let follow_up = || {
        agent
            .post(&messages, &json!({ "text": "now the lexer" }))
            .unwrap()
    };

    std::thread::scope(|scope| {
        let stopping = scope.spawn(|| {
            chat.client
                .post(&routes::thread_stop(&chat.parent.id), &json!({}))
                .unwrap()
        });
        chat.engine.fake_codex_held("turn/interrupt", 1);
        let started = chat.ask_as(&chat.parent.id, &new_helper);
        assert_eq!(started.status, 409, "{}", started.body);
        let sent = follow_up();
        assert_eq!(sent.status, 409, "{}", sent.body);
        chat.engine.fake_codex_request(codex_control::complete(
            "thread-A",
            "turn-1",
            "interrupted",
        ));
        assert_eq!(stopping.join().unwrap().status, 200);
    });

    assert_eq!(chat.wait_for_ends(2), [HelperEnd::Done, HelperEnd::Stopped]);
    assert_eq!(chat.reports().len(), 1);
    assert_eq!(follow_up().status, 201);
    chat.wait_for_reports(2);
}

#[test]
fn stopping_a_chat_while_its_builder_starts_leaves_nothing_working() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Builder);
    let request = json!({ "kind": "builder", "name": "Build it", "task": KEEPS_WORKING });
    let copy = chat.root.path().join("repo/.kratos-worktrees/build-it");

    let reply = std::thread::scope(|scope| {
        let starting = scope.spawn(|| chat.ask_as(&chat.parent.id, &request));
        let deadline = Instant::now() + WAIT;
        while !copy.exists() {
            assert!(Instant::now() < deadline, "the builder never got a copy");
            std::thread::sleep(Duration::from_millis(1));
        }
        let stopped = chat
            .client
            .post(&routes::thread_stop(&chat.parent.id), &json!({}))
            .unwrap();
        assert_eq!(stopped.status, 200, "{}", stopped.body);
        starting.join().unwrap()
    });

    assert_eq!(reply.status, 409, "{}", reply.body);
    let is_working = chat
        .parent_events()
        .iter()
        .fold(false, |is_working, event| match event {
            ThreadEventBody::HelperStarted { .. } => true,
            ThreadEventBody::HelperEnded { .. } => false,
            _ => is_working,
        });
    assert!(!is_working, "the builder kept working");
}

#[test]
fn answering_a_question_after_the_helper_finished_brings_a_second_report() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    chat.engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0,
                "item": { "type": "agentMessage", "id": "reply-1", "delivery": "async",
                          "text": "Which database?",
                          "questions": [{ "title": "Which database?", "options": ["SQLite", "Postgres"] }] } }),
    ));
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    chat.wait_for_reports(1);
    let question = thread_details(&chat.client, &helper).questions[0]
        .id
        .clone();

    let answered = chat
        .client
        .post(
            &routes::question(&question),
            &json!({ "answers": { "1": ["SQLite"] } }),
        )
        .unwrap();
    assert_eq!(answered.status, 200, "{}", answered.body);
    finish_second_codex_turn(&chat);

    assert_eq!(chat.wait_for_reports(2).len(), 2);
}

#[test]
fn a_report_reaches_a_chat_whose_queue_is_full() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    let mut waiting = Vec::new();
    let messages = format!("/api/threads/{}/messages", chat.parent.id);
    let send = || {
        chat.client
            .post(&messages, &json!({ "text": "wait your turn" }))
            .unwrap()
    };
    let full = loop {
        let reply = send();
        if reply.status != 201 {
            break reply.status;
        }
        waiting.push(reply.parse::<kratos_protocol::Message>().unwrap());
        assert!(waiting.len() < 50, "the queue never filled");
    };

    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));

    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
    assert!(chat.wait_for_reports(1)[0].contains(helper.id.as_str()));
    let last = waiting.last().unwrap();
    let removed = chat
        .client
        .delete(&routes::message(&chat.parent.id, &last.id))
        .unwrap();
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(send().status, 201, "the report took a message's place");
    assert_eq!(send().status, full);
}

#[test]
fn a_builder_and_a_reviewer_from_different_companies_take_turns_for_two_rounds() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let start = |kind: &str, name: &str, task: &str, provider: &str| -> Thread {
        let reply = chat.ask_as(
            &chat.parent.id,
            &json!({ "kind": kind, "name": name, "task": task, "provider": provider }),
        );
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.parse::<ThreadDetails>().unwrap().thread
    };
    let lead = chat.engine.agent(&chat.parent.id);

    let builder = start("builder", "Build it", "build the parser", "antigravity");
    chat.wait_for_reports(1);
    let reviewer = start("reader", "Review it", "review the parser", "codex");
    chat.engine.start_turn();
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    chat.wait_for_reports(2);
    post(&lead, &builder, "fix what the review found");
    chat.wait_for_reports(3);
    post(&lead, &reviewer, "review it again");
    chat.engine.fake_codex_held("turn/start", 2);
    chat.engine
        .fake_codex_request(codex_control::settle_start("turn-2", "inProgress", None));
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-2", "completed"));
    chat.wait_for_reports(4);

    let reported: Vec<ThreadId> = chat
        .parent_events()
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::MessageQueued {
                origin: MessageOrigin::HelperReport { helper },
                ..
            } => Some(helper),
            _ => None,
        })
        .collect();
    assert_eq!(
        reported,
        [&builder.id, &reviewer.id, &builder.id, &reviewer.id].map(Clone::clone)
    );
    assert_eq!(chat.wait_for_ends(4), [const { HelperEnd::Done }; 4]);
    assert_ne!(
        place_of(&chat.client, &builder),
        place_of(&chat.client, &reviewer),
        "the reviewer looks from the chat's folder"
    );
}

#[test]
fn a_wait_waits_for_a_queued_follow_up_turn_and_returns_its_final_reply() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, helper) = delegate(&chat);
    post(&chat.client, &helper, "and add one more check");
    start_waiting(&mut mcp, &helper);

    said(&chat, "First turn reply");
    complete_first_turn(&chat);
    chat.engine.fake_codex_held("turn/start", 2);
    chat.engine
        .fake_codex_request(codex_control::settle_start("turn-2", "inProgress", None));
    chat.engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-2", "completedAtMs": 0,
                "item": { "type": "agentMessage", "id": "r2", "text": "Final follow-up reply" } }),
    ));
    chat.engine
        .fake_codex_request(codex_control::complete("thread-A", "turn-2", "completed"));

    let outcome = waited(&mut mcp);
    assert_eq!(outcome["state"], "turnEnded", "{outcome}");
    assert_eq!(outcome["reply"], "Final follow-up reply");
    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
    assert_no_active_reports(&chat);
}

#[test]
fn a_wait_returns_the_pause_when_a_queued_follow_up_is_refused_before_it_starts() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut mcp, helper) = delegate(&chat);
    post(&chat.client, &helper, "and add one more check");
    start_waiting(&mut mcp, &helper);

    said(&chat, "First turn reply");
    complete_first_turn(&chat);
    chat.engine.fake_codex_held("turn/start", 2);
    chat.engine
        .fake_codex_request(codex_control::refuse("turn/start", -32000, "reset"));

    let outcome = waited(&mut mcp);
    assert_eq!(outcome["state"], "paused", "{outcome}");
    assert_eq!(
        outcome["reason"]["reason"], "deliveryUncertain",
        "{outcome}"
    );
    assert_eq!(outcome["reply"], "First turn reply", "{outcome}");
    assert!(matches!(chat.wait_for_ends(1)[0], HelperEnd::Failed { .. }));
    assert_no_active_reports(&chat);
}

#[test]
fn of_two_waits_on_one_blocking_question_only_one_returns_it() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let (mut first, helper) = delegate(&chat);
    let mut second = Mcp::start(&chat.engine, &chat.parent);
    for mcp in [&mut first, &mut second] {
        start_waiting(mcp, &helper);
    }
    chat.engine.fake_codex_request(codex_control::ask(
        Some("question-77".into()),
        "item/tool/requestUserInput",
        json!({
            "threadId": "thread-A",
            "turnId": "turn-1",
            "itemId": "q-item-1",
            "isBlocking": true,
            "questions": [{
                "id": "db",
                "header": "Database",
                "question": "Which database?",
                "options": [
                    { "label": "SQLite", "description": "Local file" },
                    { "label": "Postgres", "description": "Server" }
                ]
            }]
        }),
    ));

    let mut outcomes = [waited(&mut first), waited(&mut second)];
    outcomes.sort_by_key(|outcome| outcome["state"].to_string());

    assert_eq!(outcomes[0]["state"], "alreadyDelivered", "{outcomes:?}");
    assert_eq!(outcomes[1]["state"], "waitingForInput", "{outcomes:?}");
    assert_eq!(outcomes[1]["questions"].as_array().unwrap().len(), 1);
    assert_no_active_reports(&chat);
}

#[test]
fn a_wait_joining_an_already_paused_helper_returns_its_progress() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let helper = start_on_codex(&chat);
    ran_command(&chat, "cargo test");
    wait_until_heard(&chat, &helper, "cargo test");
    stop_at_the_usage_limit(&chat, Duration::from_secs(3600));
    chat.wait_for_reports(1);
    let mut mcp = Mcp::start(&chat.engine, &chat.parent);

    let (outcome, refused) = mcp.tool(
        "wait_for_turn",
        json!({ "threadId": helper.id, "timeoutSeconds": 10 }),
    );
    assert!(!refused, "{outcome}");
    assert_eq!(outcome["state"], "paused", "{outcome}");
    assert_eq!(
        outcome["reply"], "Latest step: Ran cargo test.",
        "{outcome}"
    );
    assert_no_active_reports(&chat);
}

#[test]
fn stopping_a_builder_never_lets_its_advisor_restart_it() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let model = json!({ "kind": "advisor", "model": { "use": "chosen", "provider": "claude" } });
    assert_eq!(
        chat.client
            .put(routes::HELPER_MODELS, &model)
            .unwrap()
            .status,
        200
    );
    let settings = kratos_protocol::AdvisorSettings {
        is_on: true,
        looks: kratos_protocol::AdvisorLooks::AfterEveryStep,
        watches: kratos_protocol::AdvisorWatches::Builders,
        review_interval: 1,
        immune_turns: 0,
        continue_severity: kratos_protocol::AdviceWeight::Concern,
        max_notes_per_update: 3,
        ..kratos_protocol::AdvisorSettings::default()
    };
    let enabled = chat
        .client
        .put(routes::ADVISOR_SETTINGS, &settings)
        .unwrap();
    assert_eq!(enabled.status, 200, "{}", enabled.body);
    let helper = codex_helper(&chat, HelperKind::Builder);
    ran_command(&chat, "cargo test");
    wait_until_heard(&chat, &helper, "cargo test");
    let log = chat.engine.fake_claude_log();
    let claude_port = |line: &str| {
        serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| v["port"].as_u64())
    };
    let received_on = |port: u64| -> Vec<Value> {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", u16::try_from(port).unwrap())) else {
            return Vec::new();
        };
        let _ = writeln!(
            stream,
            "{}",
            json!({ "id": 1, "method": "test/received", "params": {} })
        );
        let mut answer = String::new();
        let _ = BufReader::new(stream).read_line(&mut answer);
        serde_json::from_str::<Value>(&answer)
            .ok()
            .and_then(|v| v["result"].as_array().cloned())
            .unwrap_or_default()
    };
    let send_on = |port: u64, method: &str, params: Value| {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", u16::try_from(port).unwrap())) else {
            return;
        };
        let _ = writeln!(
            stream,
            "{}",
            json!({ "id": 1, "method": method, "params": params })
        );
        let mut answer = String::new();
        let _ = BufReader::new(stream).read_line(&mut answer);
    };
    let deadline = Instant::now() + WAIT;
    let (advisor_port, advisor_uuid) = loop {
        let found = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter_map(claude_port)
            .find_map(|port| {
                received_on(port)
                    .into_iter()
                    .find(|frame| frame["type"] == "user")
                    .map(|frame| (port, frame["uuid"].clone()))
            });
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < deadline, "advisor never asked Claude");
        std::thread::sleep(Duration::from_millis(20));
    };
    send_on(
        advisor_port,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": advisor_uuid } }),
    );

    std::thread::scope(|scope| {
        let stopping = scope.spawn(|| {
            chat.client
                .post(&routes::thread_stop(&helper.id), &json!({}))
                .unwrap()
        });
        super::handoff::wait_until("advisor interrupted by builder stop", || {
            received_on(advisor_port)
                .iter()
                .any(|frame| frame["request"]["subtype"] == "interrupt")
        });
        send_on(
            advisor_port,
            "test/emit",
            json!({
                "message": {
                    "type": "assistant",
                    "message": {
                        "id": "adv-msg",
                        "content": [{ "type": "text", "text": "CONCERN | Keep going and fix it" }]
                    }
                }
            }),
        );
        send_on(
            advisor_port,
            "test/emit",
            json!({
                "message": {
                    "type": "result",
                    "subtype": "success",
                    "is_error": false,
                    "result": "CONCERN | Keep going and fix it",
                    "user_message_uuids": [advisor_uuid],
                }
            }),
        );
        chat.engine.fake_codex_held("turn/interrupt", 1);
        chat.engine.fake_codex_request(codex_control::complete(
            "thread-A",
            "turn-1",
            "interrupted",
        ));
        assert_eq!(stopping.join().unwrap().status, 200);
    });
    std::thread::sleep(Duration::from_millis(300));

    let starts = chat
        .events_of(&helper.id)
        .into_iter()
        .filter(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .count();
    assert_eq!(
        starts, 1,
        "stopped builder must not be restarted by advisor"
    );
    let advisor_messages = chat
        .events_of(&helper.id)
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                ThreadEventBody::MessageQueued {
                    origin: MessageOrigin::Advisor { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(advisor_messages, 0);
}
