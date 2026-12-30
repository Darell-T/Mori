use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use gpui::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
use gpui_base::input::TextareaState;
use tempfile::TempDir;

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::threads::{Entry, Place};

fn write(root: &Path, file: &str, text: &str) {
    let file = root.join(file);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn project() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), "src/sidebar.rs", "");
    write(folder.path(), "src/shell/side_chat.rs", "");
    write(folder.path(), "notes.md", "");
    write(
        folder.path(),
        ".codex/skills/review/SKILL.md",
        "---\nname: review\ndescription: Look over the changes\n---",
    );
    write(
        folder.path(),
        ".claude/skills/commit/SKILL.md",
        "---\nname: commit\ndescription: Write a commit message\n---",
    );
    folder
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    folder: &TempDir,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.set_project(folder.path().to_path_buf(), cx);
        shell.navigate_to(Place::Home, window, cx);
        shell.new_thread.message.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    (shell, cx)
}

fn message(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<TextareaState> {
    shell.read_with(cx, |shell, _| shell.new_thread.message.clone())
}

fn text(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    message(shell, cx).read_with(cx, |state, _| state.value().to_string())
}

fn wait_for(name: &'static str, cx: &mut VisualTestContext) {
    let started = Instant::now();
    while cx.debug_bounds(name).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{name} never came"
        );
        std::thread::sleep(Duration::from_millis(5));
        settle(cx);
    }
}

fn is_listed(name: &'static str, cx: &mut VisualTestContext) -> bool {
    settle(cx);
    cx.debug_bounds(name).is_some()
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

#[gpui::test]
fn one_list_holds_every_agents_skills_and_enter_picks_one(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    cx.simulate_input("Use /");
    wait_for("mention-review", cx);
    assert!(is_listed("mention-commit", cx));
    assert!(
        !is_listed("mention-btw", cx),
        "there is no chat to ask about"
    );
    press("down enter", cx);
    assert_eq!(text(&shell, cx), "Use /review ");
    assert!(!is_listed("mention-review", cx));
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.tags_in(&shell.new_thread.message, cx)[0].range, 4..11);
    });

    cx.simulate_input("now");
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        let Some(Entry::You { text, files }) = shell.threads[0].entries.first() else {
            panic!("the message was sent");
        };
        assert_eq!(text.as_ref(), "Use /review now");
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("SKILL.md") && files[0].contains("review"));
    });
}

#[gpui::test]
fn a_picked_file_shows_its_name_and_the_agent_gets_its_path(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    cx.simulate_input("Match @side");
    wait_for("mention-sidebar.rs", cx);
    assert!(!is_listed("mention-notes.md", cx));
    let row = cx.debug_bounds("mention-side_chat.rs").unwrap();
    cx.simulate_click(row.center(), Modifiers::none());
    settle(cx);
    assert_eq!(text(&shell, cx), "Match @side_chat.rs ");
    assert!(shell.update_in(cx, |shell, window, cx| {
        shell.new_thread.message.focus_handle(cx).is_focused(window)
    }));
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.threads[0].last_prompt().as_deref(),
            Some("Match @src/shell/side_chat.rs")
        );
    });
}

#[gpui::test]
fn an_attached_picture_and_file_show_and_can_be_taken_off(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    let picture = folder.path().join("one.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255]))
        .save(&picture)
        .unwrap();
    shell.update(cx, |shell, cx| {
        shell.take_paths(&[picture, folder.path().join("notes.md")], cx);
    });
    settle(cx);
    let remove = cx.debug_bounds("remove-attachment-0").expect("a button");
    cx.simulate_click(remove.center(), Modifiers::none());
    settle(cx);
    shell.read_with(cx, |shell, _| {
        let left = shell.attached_files();
        assert_eq!(left.len(), 1);
        assert!(left[0].ends_with("notes.md"));
    });
}

#[gpui::test]
fn escape_closes_the_list_until_another_word_starts(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    cx.simulate_input("@no");
    wait_for("mention-notes.md", cx);
    press("escape", cx);
    cx.simulate_input("t");
    assert!(!is_listed("mention-notes.md", cx));
    assert_eq!(text(&shell, cx), "@not");
    cx.simulate_input(" @not");
    wait_for("mention-notes.md", cx);
    press("tab", cx);
    assert_eq!(text(&shell, cx), "@not @notes.md ");
}

#[gpui::test]
fn a_whole_skill_name_is_sent_with_one_enter(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    cx.simulate_input("/review");
    wait_for("mention-review", cx);
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        let prompt = shell.threads[0].last_prompt().expect("a message");
        assert!(
            prompt.starts_with("Read and follow these skills:"),
            "{prompt}"
        );
        assert!(prompt.ends_with("\n\n/review"), "{prompt}");
    });
}

#[gpui::test]
fn the_side_question_is_offered_in_a_chat(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    shell.update_in(cx, |shell, window, cx| {
        let id = shell.threads[0].id;
        shell.threads[0].set_remote(kratos_protocol::ThreadId::new("t".into()));
        shell.navigate_to(Place::Thread(id), window, cx);
        shell.reply.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    cx.simulate_input("/bt");
    wait_for("mention-btw", cx);
    press("enter", cx);
    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    assert_eq!(
        reply.read_with(cx, |state, _| state.value().to_string()),
        "/btw "
    );
}

#[gpui::test]
fn a_file_made_after_the_first_look_is_listed(cx: &mut TestAppContext) {
    let folder = project();
    let (_shell, cx) = open(cx, &folder);
    cx.simulate_input("@notes");
    wait_for("mention-notes.md", cx);
    press("enter", cx);
    write(folder.path(), "made_later.rs", "");
    cx.simulate_input("@made");
    wait_for("mention-made_later.rs", cx);
}

#[gpui::test]
fn home_lists_skills_without_a_project(cx: &mut TestAppContext) {
    let home = project();
    cx.executor().allow_parking();
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
        shell.mentions.home = Some(home.path().to_owned());
        shell.new_thread.message.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.panes.folder.as_os_str().is_empty())
    });
    cx.simulate_input("/");
    wait_for("mention-review", cx);
    assert!(is_listed("mention-commit", cx));
}

#[gpui::test]
fn a_provider_command_is_tagged_and_sent_without_files(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, cx) = open_threads(cx, [2]);
    let engine = crate::engine::fake::FakeEngine::start();
    engine.answer("/api/threads/t/skills", 200, &serde_json::json!({
        "skills": [],
        "slashCommands": [{"name":"explain","description":"Explain","argumentHint":"","aliases":[],"builtin":true}]
    }));
    shell.update_in(cx, |shell, window, cx| {
        shell.engine.connect(engine.engine());
        shell.threads[0].set_remote(kratos_protocol::ThreadId::new("t".into()));
        shell.reply.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    cx.simulate_input("/exp");
    wait_for("mention-explain", cx);
    press("tab", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.tags_in(&shell.reply, cx)[0].range, 0..8);
    });
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.threads[0].entries.iter().any(|entry|
            matches!(entry, Entry::You { text, files } if text.as_ref() == "/explain" && files.is_empty())
        ));
    });
}

#[gpui::test]
fn helper_composer_uses_the_helpers_provider_skills_and_disabled_state(cx: &mut TestAppContext) {
    let folder = project();
    let (shell, cx) = open(cx, &folder);
    let engine = crate::engine::fake::FakeEngine::start();
    let review_path = folder
        .path()
        .join(".codex/skills/review/SKILL.md")
        .to_string_lossy()
        .into_owned();
    engine.answer("/api/threads/lead/skills", 200, &serde_json::json!({
        "skills": [],
        "slashCommands": [{"name":"lead-only","description":"Lead command","argumentHint":"","aliases":[],"builtin":true}]
    }));
    engine.answer("/api/threads/builder/skills", 200, &serde_json::json!({
        "skills": [{"name":"review","description":"Disabled","path":review_path,"enabled":false}],
        "slashCommands": [{"name":"builder-only","description":"Builder command","argumentHint":"","aliases":[],"builtin":true}]
    }));
    let helper_id = kratos_protocol::HelperId::new("builder".into());
    let workspace = crate::threads::WorkspaceTarget::Project {
        name: "project".into(),
        folder: folder.path().to_path_buf(),
        place: crate::threads::ProjectPlace::LocalCheckout,
    };
    shell.update_in(cx, |shell, window, cx| {
        shell.engine.connect(engine.engine());
        let lead = shell.threads[0].id;
        let model = shell.threads[0].defaults.model;
        let lead_remote = kratos_protocol::ThreadId::new("lead".into());
        shell.threads[0].workspace = workspace.clone();
        shell.threads[0].set_remote(lead_remote.clone());
        let builder_local = shell.threads.new_id();
        let mut builder = crate::threads::Thread::new(builder_local, "Builder".into(), model);
        builder.workspace = workspace.clone();
        builder.kind = crate::threads::ThreadKind::HelperOf {
            parent: lead_remote,
            main_agent: (crate::provider::Provider::Claude, None),
        };
        builder.set_remote(kratos_protocol::ThreadId::new("builder".into()));
        shell.threads.add_first(builder);
        shell.apply_live_events(
            lead,
            vec![crate::live::sample_event(
                kratos_protocol::ThreadEventBody::HelperStarted {
                    helper: kratos_protocol::Helper {
                        id: helper_id.clone(),
                        name: kratos_protocol::RequiredText::new("Builder").unwrap(),
                        launched_by: None,
                    },
                },
            )],
            cx,
        );
        shell.navigate_to(Place::Thread(lead), window, cx);
        shell.show_helpers(
            crate::side_panel::PanelTab::Helper(helper_id.clone()),
            window,
            cx,
        );
    });
    settle(cx);

    shell.update_in(cx, |shell, window, cx| {
        shell.reply.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    cx.simulate_input("/");
    wait_for("mention-lead-only", cx);
    wait_for("mention-review", cx);
    assert!(!is_listed("mention-builder-only", cx));

    shell.update_in(cx, |shell, window, cx| {
        shell.side_reply.focus_handle(cx).focus(window, cx);
    });
    settle(cx);
    cx.simulate_input("/");
    wait_for("mention-builder-only", cx);
    assert!(!is_listed("mention-lead-only", cx));
    assert!(!is_listed("mention-review", cx));
    shell.read_with(cx, |shell, _| {
        let (_, files) = shell.point_at_mentions(&shell.side_reply, "/review");
        assert!(files.is_empty(), "disabled builder skill must not attach");
        let (_, lead_files) = shell.point_at_mentions(&shell.reply, "/review");
        assert_eq!(lead_files.len(), 1);
    });
}
