use std::{cell::RefCell, fs, path::Path, rc::Rc};

use gpui::{Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window};

use kratos_protocol::{ChangedFileStatus, ChangesBaseline, ThreadChanges};

use super::{
    Afterwards, Attention, ChatSource, Doing, GitEvent, GitTab, Looked, Reading, Said, Showing,
    Sight, Tick, Undo, chat::AFTER_AN_EDIT, is_feature_branch,
};
use crate::cli::run;
use crate::engine::fake::{CHANGES, FakeEngine, changed_file, changes_to};
use crate::git::{Branch, Head, Scope};
use crate::zed;

fn git(folder: &Path, args: &[&str]) -> String {
    run("git", folder, args).expect("git runs")
}

fn repo() -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("temp folder");
    let path = folder.path();
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
        &["config", "commit.gpgsign", "false"],
    ] {
        git(path, args);
    }
    fs::write(path.join("a.txt"), "a\n").unwrap();
    fs::write(path.join("b.txt"), "b\n").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "--quiet", "--message", "first"]);
    folder
}

type Sent = Rc<RefCell<Vec<String>>>;

fn open<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<GitTab>, Sent, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let project = folder.to_owned();
    let style = zed::code_style(crate::theme::Appearance::Dark);
    let (tab, cx) = cx.add_window_view(|window, cx| {
        gpui_base::init(cx);
        GitTab::new(project, &style, window, cx)
    });
    let sent = Sent::default();
    cx.update(|_, cx| {
        let sent = sent.clone();
        cx.subscribe(&tab, move |_, event: &GitEvent, _| {
            if let GitEvent::Send(message) = event {
                sent.borrow_mut().push(message.clone());
            }
        })
        .detach();
    });
    tab.update(cx, |tab, cx| {
        tab.show(UNCOMMITTED, cx);
        tab.watch(Attention::OnChanges, cx);
    });
    cx.run_until_parked();
    (tab, sent, cx)
}

const UNCOMMITTED: Showing = Showing::Repo(Scope::Uncommitted);

fn from_engine(engine: &FakeEngine) -> ChatSource {
    ChatSource::Engine {
        engine: engine.engine(),
        remote: kratos_protocol::ThreadId::new("t".into()),
    }
}

fn open_chat<'a>(
    folder: &Path,
    engine: &FakeEngine,
    cx: &'a mut TestAppContext,
) -> (Entity<GitTab>, &'a mut VisualTestContext) {
    let (tab, _, cx) = open(folder, cx);
    tab.update(cx, |tab, cx| {
        tab.show_chat(Some(0), from_engine(engine), cx)
    });
    cx.run_until_parked();
    (tab, cx)
}

fn listed(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
    tab.read_with(cx, |tab, _| {
        let diffs = tab.diffs()?;
        Some(diffs.iter().map(|diff| diff.path.to_string()).collect())
    })
}

fn reread(tab: &Entity<GitTab>, cx: &mut VisualTestContext) {
    tab.update(cx, |tab, cx| tab.refresh(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_new_chat_lists_none_of_what_was_already_changed(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmine\n").unwrap();
    let engine = FakeEngine::start();
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    assert_eq!(listed(&tab, cx), Some(Vec::new()));
    assert_eq!(on_screen(&tab, cx), None);
    assert_eq!(tab.read_with(cx, |tab, _| tab.count()), Some(0));
    assert!(cx.debug_bounds("no-chat-changes").is_some());
    click_on("see-uncommitted", cx);
    assert_eq!(listed(&tab, cx), Some(vec!["a.txt".to_owned()]));
    assert_eq!(
        on_screen(&tab, cx),
        Some(("a.txt".to_owned(), Undo::Offered))
    );
    click_on("This chat", cx);
    assert_eq!(on_screen(&tab, cx), None);
    assert!(cx.debug_bounds("no-chat-changes").is_some());
}

#[gpui::test]
fn undo_in_this_chat_keeps_what_was_there_before_it(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a\nmine\nthe agent's\n").unwrap();
    fs::write(path.join("b.txt"), "b\nalso mine\n").unwrap();
    let engine = FakeEngine::start();
    let edit = changed_file(
        "a.txt",
        ChangedFileStatus::Modified,
        "@@ -1,2 +1,3 @@\n a\n mine\n+the agent's\n",
    );
    engine.answer(CHANGES, 200, &changes_to(vec![edit]));
    let (tab, cx) = open_chat(path, &engine, cx);
    assert_eq!(listed(&tab, cx), Some(vec!["a.txt".to_owned()]));
    assert_eq!(
        on_screen(&tab, cx),
        Some(("a.txt".to_owned(), Undo::Offered))
    );
    tab.update(cx, |tab, cx| tab.undo_change(0, cx));
    cx.run_until_parked();
    let left = fs::read_to_string(path.join("a.txt")).unwrap();
    assert_eq!(left.replace('\r', ""), "a\nmine\n");
}

#[gpui::test]
fn each_chat_starts_on_its_own_changes(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmine\n").unwrap();
    let engine = FakeEngine::start();
    let edit = changed_file(
        "new.txt",
        ChangedFileStatus::Untracked,
        "@@ -0,0 +1 @@\n+x\n",
    );
    engine.answer(CHANGES, 200, &changes_to(vec![edit]));
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    assert_eq!(
        on_screen(&tab, cx),
        Some(("new.txt".to_owned(), Undo::Unavailable))
    );
    tab.update(cx, |tab, cx| tab.show(UNCOMMITTED, cx));
    tab.update(cx, |tab, cx| {
        tab.show_chat(Some(0), from_engine(&engine), cx);
    });
    assert_eq!(tab.read_with(cx, |tab, _| tab.showing), UNCOMMITTED);
    tab.update(cx, |tab, cx| {
        tab.show_chat(Some(1), ChatSource::NothingSent, cx);
    });
    cx.run_until_parked();
    assert_eq!(tab.read_with(cx, |tab, _| tab.showing), Showing::ThisChat);
    assert_eq!(listed(&tab, cx), Some(Vec::new()));
}

#[gpui::test]
fn a_missed_answer_keeps_the_changes_already_read(cx: &mut TestAppContext) {
    let folder = repo();
    let engine = FakeEngine::start();
    let edit = changed_file(
        "a.txt",
        ChangedFileStatus::Modified,
        "@@ -1 +1 @@\n-a\n+b\n",
    );
    engine.answer(CHANGES, 200, &changes_to(vec![edit]));
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    engine.answer(CHANGES, 500, &serde_json::json!({ "error": "busy" }));
    reread(&tab, cx);
    assert_eq!(listed(&tab, cx), Some(vec!["a.txt".to_owned()]));
}

#[gpui::test]
fn a_chat_kratos_could_not_trace_says_so_and_follows_the_repo(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmine\n").unwrap();
    fs::write(folder.path().join("b.txt"), "b\nmine\n").unwrap();
    let engine = FakeEngine::start();
    let untraced = ThreadChanges::none_since(ChangesBaseline::Unavailable);
    let untraced = serde_json::to_value(untraced).expect("json");
    engine.answer(CHANGES, 200, &untraced);
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    assert_eq!(listed(&tab, cx), None, "it never claims nothing changed");
    tab.update(cx, |tab, cx| tab.follow_edit("b.txt".into(), cx));
    cx.executor().advance_clock(AFTER_AN_EDIT);
    cx.run_until_parked();
    assert_eq!(
        on_screen(&tab, cx),
        Some(("b.txt".to_owned(), Undo::Offered))
    );
}

#[gpui::test]
fn a_followed_edit_opens_once_the_engine_has_noted_it(cx: &mut TestAppContext) {
    let folder = repo();
    let engine = FakeEngine::start();
    let edit =
        |path: &str| changed_file(path, ChangedFileStatus::Modified, "@@ -1 +1 @@\n-a\n+b\n");
    engine.answer(CHANGES, 200, &changes_to(vec![edit("a.txt")]));
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    tab.update(cx, |tab, cx| tab.follow_edit("b.txt".into(), cx));
    cx.executor().advance_clock(AFTER_AN_EDIT);
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| on_screen(&tab, cx).map(|(path, _)| path);
    assert_eq!(shown(cx).as_deref(), Some("a.txt"), "not noted yet");
    let both = vec![edit("a.txt"), edit("b.txt")];
    engine.answer(CHANGES, 200, &changes_to(both));
    reread(&tab, cx);
    assert_eq!(shown(cx).as_deref(), Some("b.txt"));
}

fn on_screen(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Option<(String, Undo)> {
    tab.read_with(cx, |tab, _| {
        tab.project
            .open
            .as_ref()
            .map(|open| (open.diff.path.to_string(), open.undo))
    })
}

fn changed(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Vec<String> {
    tab.read_with(cx, |tab, _| match &tab.project.read {
        Reading::Read(Looked { snapshot, .. }) => snapshot
            .diffs
            .iter()
            .map(|diff| diff.path.to_string())
            .collect(),
        Reading::Loading => panic!("git has not answered"),
        Reading::Failed(why) => panic!("git failed: {why}"),
    })
}

#[gpui::test]
fn the_tab_lists_what_changed_and_opens_a_files_diff(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmore\n").unwrap();
    fs::write(folder.path().join("new.txt"), "new\n").unwrap();
    let (tab, _, cx) = open(folder.path(), cx);
    assert_eq!(changed(&tab, cx), ["a.txt", "new.txt"]);
    assert_eq!(tab.read_with(cx, |tab, _| tab.count()), Some(2));
    assert_eq!(
        on_screen(&tab, cx),
        Some(("a.txt".to_owned(), Undo::Offered)),
        "the first file is open from the start, and a change to a committed file can be undone"
    );
    tab.update(cx, |tab, cx| tab.open("new.txt", cx));
    assert_eq!(
        on_screen(&tab, cx),
        Some(("new.txt".to_owned(), Undo::Unavailable)),
        "a new file has nothing to go back to"
    );
}

#[gpui::test]
fn commit_takes_the_ticked_files_and_clears_the_message(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.set_tick("b.txt".into(), Tick::LeftOut, cx);
        tab.project
            .unfinished
            .commit
            .message
            .update(cx, |message, cx| message.set_value("Change a", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(git(path, &["log", "-1", "--format=%s"]).trim(), "Change a");
    assert_eq!(
        changed(&tab, cx),
        ["b.txt"],
        "the unticked file is still uncommitted"
    );
    assert_eq!(
        tab.read_with(cx, |tab, cx| tab
            .project
            .unfinished
            .commit
            .message
            .read(cx)
            .value()
            .to_string()),
        ""
    );
}

#[gpui::test]
fn a_new_file_waits_to_be_ticked_before_a_commit_takes_it(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("stray.txt"), "not meant for the repo\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.project
            .unfinished
            .commit
            .message
            .update(cx, |message, cx| message.set_value("Change a", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        changed(&tab, cx),
        ["stray.txt"],
        "the new file was left out"
    );
    tab.update_in(cx, |tab, window, cx| {
        tab.set_tick("stray.txt".into(), Tick::Included, cx);
        tab.project
            .unfinished
            .commit
            .message
            .update(cx, |message, cx| message.set_value("Add stray", window, cx));
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    assert!(changed(&tab, cx).is_empty(), "ticked, it is committed");
}

#[gpui::test]
fn a_commit_needs_a_message(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    cx.run_until_parked();
    assert_eq!(git(path, &["log", "-1", "--format=%s"]).trim(), "first");
    assert_eq!(changed(&tab, cx), ["a.txt"]);
}

#[gpui::test]
fn undoing_the_only_change_to_a_file_takes_it_off_the_list(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update(cx, |tab, cx| {
        tab.open("a.txt", cx);
        tab.undo_change(0, cx);
    });
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap().trim(), "a");
    assert!(changed(&tab, cx).is_empty());
    assert_eq!(
        on_screen(&tab, cx),
        None,
        "a change that is gone is no longer shown"
    );
}

fn numbered(changed: &[(usize, &str)]) -> String {
    (1..=40)
        .map(|line| {
            let text = changed
                .iter()
                .find(|(at, _)| *at == line)
                .map_or_else(|| format!("line {line}"), |(_, text)| (*text).to_owned());
            format!("{text}\n")
        })
        .collect()
}

#[gpui::test]
fn undo_this_change_reverts_one_hunk_only(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), numbered(&[])).unwrap();
    git(
        path,
        &["commit", "--quiet", "--all", "--message", "forty lines"],
    );
    fs::write(path.join("a.txt"), numbered(&[(3, "top"), (35, "bottom")])).unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update(cx, |tab, cx| {
        if let Some(open) = tab.project.open.as_mut() {
            open.show_more(crate::diff::Gap::Above(1));
        }
        tab.undo_change(1, cx);
    });
    cx.run_until_parked();
    let left = fs::read_to_string(path.join("a.txt")).unwrap();
    assert_eq!(left.replace('\r', ""), numbered(&[(3, "top")]));
}

#[gpui::test]
fn comments_collect_until_you_send_them(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    let (tab, sent, cx) = open(path, cx);
    for (file, text) in [("a.txt", "Why?"), ("b.txt", "Say more.")] {
        tab.update_in(cx, |tab, window, cx| {
            tab.open(file, cx);
            tab.pick(1, false, window, cx);
            write_comment(tab, text, window, cx);
            tab.add_comment(cx);
        });
        assert!(sent.borrow().is_empty(), "nothing goes out by itself");
    }
    tab.update(cx, |tab, cx| {
        tab.send_comments(cx);
        tab.send_comments(cx);
    });
    assert_eq!(
        *sent.borrow(),
        ["My comments on the changes:\n\n`a.txt:1`\nWhy?\n\n`b.txt:1`\nSay more."]
    );
}

#[gpui::test]
fn a_folder_outside_git_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (tab, _, cx) = open(folder.path(), cx);
    let said = tab.read_with(cx, |tab, _| match &tab.project.read {
        Reading::Failed(why) => why.to_string(),
        Reading::Loading | Reading::Read(_) => String::new(),
    });
    assert_eq!(said, "This folder isn't a git repository.");
}

#[test]
fn only_a_branch_other_than_the_base_can_open_a_pull_request() {
    let on = |head| Branch {
        head,
        upstream: None,
        ahead: 0,
        behind: 0,
    };
    assert!(is_feature_branch(
        &on(Head::Branch("fix".into())),
        Some("origin/main")
    ));
    assert!(!is_feature_branch(
        &on(Head::Branch("main".into())),
        Some("origin/main")
    ));
    assert!(!is_feature_branch(
        &on(Head::Branch("release/stable".into())),
        Some("origin/release/stable")
    ));
    assert!(is_feature_branch(
        &on(Head::Branch("stable".into())),
        Some("origin/release/stable")
    ));
    assert!(!is_feature_branch(&on(Head::Branch("fix".into())), None));
    assert!(!is_feature_branch(&on(Head::Detached), Some("origin/main")));
}

#[gpui::test]
fn lines_clicked_in_a_change_name_the_new_files_lines(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(
        path,
        &["commit", "--quiet", "--all", "--message", "three lines"],
    );
    fs::write(
        path.join("a.txt"),
        "added\nadded too\none\ntwo changed\nthree\n",
    )
    .unwrap();
    let (tab, sent, cx) = open(path, cx);
    for (line, held) in [
        ("diff-line-5", Modifiers::none()),
        ("diff-line-4", Modifiers::shift()),
    ] {
        let row = cx.debug_bounds(line).expect("the line is on screen");
        cx.simulate_click(row.center(), held);
        cx.run_until_parked();
    }
    tab.update_in(cx, |tab, window, cx| {
        write_comment(tab, "Why both?", window, cx);
        tab.add_comment(cx);
        tab.send_comments(cx);
    });
    assert_eq!(
        *sent.borrow(),
        ["My comments on the changes:\n\n`a.txt:4-5`\nWhy both?"]
    );
}

#[gpui::test]
fn a_comment_stays_with_the_lines_it_was_written_for(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    let lines = |changed: &str| {
        (1..=90)
            .map(|at| format!("{changed}{at}\n"))
            .collect::<String>()
    };
    fs::write(path.join("a.txt"), lines("line ")).unwrap();
    let (tab, sent, cx) = open(path, cx);
    let click = |line: u32, cx: &mut VisualTestContext| {
        tab.update_in(cx, |tab, window, cx| {
            tab.open("a.txt", cx);
            tab.pick(line, false, window, cx);
        });
    };
    let open_comment = |cx: &mut VisualTestContext| {
        tab.read_with(cx, |tab, cx| {
            let comment = tab.unfinished_comment()?;
            Some((comment.lines(), comment.text.read(cx).value().to_string()))
        })
    };
    let written = Some(((12, 12), "Why?".to_owned()));
    let leaves: [fn(&mut GitTab, &mut Window, &mut Context<GitTab>); 2] = [
        |tab, window, cx| {
            tab.pick(80, false, window, cx);
            tab.pick(80, false, window, cx);
        },
        |tab, window, cx| tab.pick(12, false, window, cx),
    ];
    click(12, cx);
    tab.update_in(cx, |tab, window, cx| write_comment(tab, "Why?", window, cx));
    for leave in leaves {
        tab.update_in(cx, leave);
        assert_eq!(open_comment(cx), None);
        click(80, cx);
        assert_eq!(open_comment(cx), Some(((80, 80), String::new())));
        click(12, cx);
        assert_eq!(open_comment(cx), written);
    }
    click(80, cx);
    tab.update_in(cx, |tab, window, cx| {
        write_comment(tab, "Too long.", window, cx);
        tab.add_comment(cx);
        tab.send_comments(cx);
    });
    assert_eq!(
        *sent.borrow(),
        ["My comments on the changes:\n\n`a.txt:80`\nToo long."]
    );
    click(12, cx);
    assert_eq!(open_comment(cx), written);
}

#[gpui::test]
fn lines_added_to_the_chat_take_the_comment_along(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), numbered(&[])).unwrap();
    let (tab, _, cx) = open(path, cx);
    type Taken = Vec<(String, Option<String>)>;
    let taken = Rc::new(RefCell::new(Taken::new()));
    let heard = taken.clone();
    cx.update(|_, cx| {
        cx.subscribe(&tab, move |_, event, _| {
            if let GitEvent::Attach { lines, words } = event {
                let words = words.as_ref().map(ToString::to_string);
                heard.borrow_mut().push((lines.to_string(), words));
            }
        })
        .detach();
    });
    for text in ["Remove this one.", ""] {
        tab.update_in(cx, |tab, window, cx| {
            tab.open("a.txt", cx);
            tab.pick(3, false, window, cx);
            let left = tab.unfinished_comment().expect("a box").words(cx);
            assert_eq!(left, None, "nothing is left behind");
            write_comment(tab, text, window, cx);
            tab.attach_lines(cx);
            assert!(tab.unfinished_comment().is_none());
        });
    }
    let words = Some("Remove this one.".to_owned());
    let lines = "a.txt:3".to_owned();
    assert_eq!(*taken.borrow(), [(lines.clone(), words), (lines, None)]);
}

#[gpui::test]
fn a_line_inside_a_range_can_have_its_own_comment(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), numbered(&[])).unwrap();
    let (tab, _, cx) = open(path, cx);
    let click = |line: u32, cx: &mut VisualTestContext| {
        tab.update_in(cx, |tab, window, cx| {
            tab.open("a.txt", cx);
            tab.pick(line, false, window, cx);
            let comment = tab.unfinished_comment()?;
            Some((comment.lines(), comment.text.read(cx).value().to_string()))
        })
    };
    let write = |text: &'static str, cx: &mut VisualTestContext| {
        tab.update_in(cx, |tab, window, cx| write_comment(tab, text, window, cx));
    };
    click(10, cx);
    tab.update_in(cx, |tab, window, cx| tab.pick(30, true, window, cx));
    write("All of it", cx);
    assert_eq!(click(10, cx), None);
    assert_eq!(click(18, cx), Some(((18, 18), String::new())));
    write("Just this", cx);
    let (range, line) = (
        Some(((10, 30), "All of it".to_owned())),
        Some(((18, 18), "Just this".to_owned())),
    );
    assert_eq!(click(10, cx), range);
    assert_eq!(click(18, cx), line);
    assert_eq!(click(18, cx), None);
    assert_eq!(click(10, cx), range);
}

fn write_comment(tab: &GitTab, text: &'static str, window: &mut Window, cx: &mut Context<GitTab>) {
    let comment = tab.unfinished_comment().expect("lines are picked");
    comment
        .text
        .update(cx, |comment, cx| comment.set_value(text, window, cx));
}

fn write_message(tab: &Entity<GitTab>, text: &'static str, cx: &mut VisualTestContext) {
    tab.update_in(cx, |tab, window, cx| {
        let message = tab.project.unfinished.commit.message.clone();
        message.update(cx, |message, cx| message.set_value(text, window, cx));
    });
}

fn message(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> String {
    tab.read_with(cx, |tab, cx| {
        let message = tab.project.unfinished.commit.message.read(cx);
        message.value().to_string()
    })
}

fn go_to(tab: &Entity<GitTab>, folder: &Path, cx: &mut VisualTestContext) {
    tab.update_in(cx, |tab, window, cx| {
        tab.set_folder(folder.to_owned(), window, cx);
    });
}

fn said(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Option<String> {
    tab.read_with(cx, |tab, _| {
        match tab.project.unfinished.commit.activity.said()? {
            Said::Committed(text)
            | Said::Done(text)
            | Said::CommittedButNotPushed(text)
            | Said::Failed(text)
            | Said::Opened(text) => Some(text.to_string()),
        }
    })
}

#[gpui::test]
fn a_commit_that_ends_after_you_left_its_project_stays_with_that_project(cx: &mut TestAppContext) {
    let (first, second) = (repo(), repo());
    fs::write(first.path().join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(first.path(), cx);
    write_message(&tab, "Change a", cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    go_to(&tab, second.path(), cx);
    assert!(
        !tab.read_with(cx, |tab, _| tab
            .project
            .unfinished
            .commit
            .activity
            .is_busy()),
        "the second project can commit while the first is busy"
    );
    write_message(&tab, "Still writing this", cx);
    cx.run_until_parked();
    assert_eq!(message(&tab, cx), "Still writing this");
    assert_eq!(said(&tab, cx), None);

    go_to(&tab, first.path(), cx);
    cx.run_until_parked();
    assert_eq!(message(&tab, cx), "");
    assert_eq!(said(&tab, cx).as_deref(), Some("Committed · Change a"));
    go_to(&tab, second.path(), cx);
    assert_eq!(message(&tab, cx), "Still writing this");
}

#[gpui::test]
fn a_message_written_while_a_commit_runs_stays(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(folder.path(), cx);
    write_message(&tab, "Change a", cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    write_message(&tab, "And the next one", cx);
    cx.run_until_parked();
    assert_eq!(message(&tab, cx), "And the next one");
}

#[gpui::test]
fn a_file_left_out_once_is_ticked_when_it_changes_again_later(cx: &mut TestAppContext) {
    let folder = repo();
    let file = folder.path().join("a.txt");
    let (tab, _, cx) = open(folder.path(), cx);
    let write = |text: &str, cx: &mut VisualTestContext| {
        fs::write(&file, text).unwrap();
        tab.update(cx, |tab, cx| tab.refresh(cx));
        cx.run_until_parked();
    };
    write("a changed\n", cx);
    tab.update(cx, |tab, cx| {
        tab.set_tick("a.txt".into(), Tick::LeftOut, cx)
    });
    write("a\n", cx);
    write("a changed again\n", cx);
    assert!(first_file_is_ticked(&tab, cx));
}

fn first_file_is_ticked(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> bool {
    tab.read_with(cx, |tab, _| {
        let file = &tab.snapshot().expect("git answered").status.files[0];
        tab.ticked(file)
    })
}

#[gpui::test]
fn a_new_file_you_committed_is_ticked_when_it_changes_again(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("new.txt"), "new\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    write_message(&tab, "Add new", cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.set_tick("new.txt".into(), Tick::Included, cx);
        tab.run(Doing::Commit, window, cx);
    });
    cx.run_until_parked();
    fs::write(path.join("new.txt"), "newer\n").unwrap();
    tab.update(cx, |tab, cx| tab.refresh(cx));
    cx.run_until_parked();
    assert!(first_file_is_ticked(&tab, cx));
}

#[gpui::test]
fn a_commit_whose_push_fails_says_it_was_saved(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    write_message(&tab, "Change a", cx);
    tab.update_in(cx, |tab, window, cx| {
        tab.run(Doing::CommitAndPush, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(git(path, &["log", "-1", "--format=%s"]).trim(), "Change a");
    assert_eq!(message(&tab, cx), "");
    tab.read_with(cx, |tab, _| {
        let said = tab.project.unfinished.commit.activity.said();
        assert!(matches!(said, Some(Said::CommittedButNotPushed(_))));
    });
}

#[gpui::test]
fn one_renamed_file_counts_as_one(cx: &mut TestAppContext) {
    let folder = repo();
    git(folder.path(), &["mv", "a.txt", "renamed.txt"]);
    let (tab, _, cx) = open(folder.path(), cx);
    tab.read_with(cx, |tab, _| {
        let snapshot = tab.snapshot().expect("git answered");
        assert_eq!(tab.ticked_files(snapshot).count(), 1);
        assert_eq!(tab.commit_paths(snapshot), ["renamed.txt", "a.txt"]);
    });
}

#[gpui::test]
fn files_left_out_stay_left_out_after_a_visit_to_another_project(cx: &mut TestAppContext) {
    let (first, second) = (repo(), repo());
    let path = first.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update(cx, |tab, cx| {
        tab.set_tick("b.txt".into(), Tick::LeftOut, cx)
    });
    go_to(&tab, second.path(), cx);
    cx.run_until_parked();
    go_to(&tab, path, cx);
    cx.run_until_parked();
    write_message(&tab, "Change a", cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    cx.run_until_parked();
    let committed = git(path, &["show", "--name-only", "--format="]);
    assert_eq!(committed.trim(), "a.txt");
}

#[gpui::test]
fn an_unfinished_comment_stays_with_its_project(cx: &mut TestAppContext) {
    let (first, second) = (repo(), repo());
    for folder in [&first, &second] {
        fs::write(folder.path().join("a.txt"), "a changed\n").unwrap();
    }
    let (tab, _, cx) = open(first.path(), cx);
    let comment = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        tab.read_with(cx, |tab, cx| {
            let comment = tab.unfinished_comment()?;
            Some(comment.text.read(cx).value().to_string())
        })
    };
    tab.update_in(cx, |tab, window, cx| {
        tab.pick(1, false, window, cx);
        write_comment(tab, "Why?", window, cx);
    });
    go_to(&tab, second.path(), cx);
    assert_eq!(comment(cx), None);
    go_to(&tab, first.path(), cx);
    assert_eq!(comment(cx).as_deref(), Some("Why?"));
}

#[gpui::test]
fn a_failed_push_is_shown_at_once(cx: &mut TestAppContext) {
    let folder = repo();
    let (tab, _, cx) = open(folder.path(), cx);
    tab.update(cx, |tab, cx| tab.watch(Attention::OnChat, cx));
    let redraws = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let redraws = redraws.clone();
        cx.observe(&tab, move |tab, cx| {
            let has_said = tab
                .read(cx)
                .project
                .unfinished
                .commit
                .activity
                .said()
                .is_some();
            redraws.borrow_mut().push(has_said);
        })
        .detach();
    });
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Push, window, cx));
    cx.run_until_parked();
    assert_eq!(redraws.borrow().last(), Some(&true));
}

#[track_caller]
fn click_on(name: &'static str, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let bounds = cx.debug_bounds(name).expect("it is on screen");
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn an_unfinished_comment_waits_on_its_own_file_and_line(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a\nmore\n").unwrap();
    fs::write(path.join("b.txt"), "b\nmore\nand more\n").unwrap();
    let (tab, sent, cx) = open(path, cx);
    click_on("diff-line-2", cx);
    cx.simulate_input("Why?");
    tab.update(cx, |tab, cx| tab.open("b.txt", cx));
    click_on("diff-line-3", cx);
    cx.simulate_input("Say more.");
    click_on("add-comment", cx);
    tab.update(cx, |tab, cx| tab.open("a.txt", cx));
    click_on("add-comment", cx);
    tab.update(cx, |tab, cx| tab.send_comments(cx));
    assert_eq!(
        *sent.borrow(),
        ["My comments on the changes:\n\n`b.txt:3`\nSay more.\n\n`a.txt:2`\nWhy?"]
    );
}

fn hover(name: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(name).expect("it is on screen");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
}

fn wait_for_the_list_to_close(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
}

#[gpui::test]
fn the_minimap_names_its_files_when_you_point_at_it_and_a_click_goes_there(
    cx: &mut TestAppContext,
) {
    let folder = repo();
    let path = folder.path();
    fs::create_dir_all(path.join("deep/er")).unwrap();
    fs::write(path.join("a.txt"), "a\nmore\n").unwrap();
    fs::write(path.join("deep/er/new.txt"), "new\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update(cx, |tab, cx| tab.fit(600., 0., cx));
    cx.run_until_parked();
    let strip = cx.debug_bounds("minimap").expect("the strip");
    assert!(strip.size.width <= gpui::px(20.), "it stays thin");
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(strip.right(), window.width, "at the right edge");
    assert!(cx.debug_bounds("changed-0").is_some());
    assert!(cx.debug_bounds("changed-1").is_some());
    assert!(cx.debug_bounds("file-list").is_none());

    hover("minimap", cx);
    let list = cx.debug_bounds("file-list").expect("the names");
    assert!(list.right() < strip.left(), "it covers no part of the map");
    assert_eq!(
        listed(&tab, cx).expect("the files"),
        ["a.txt", "deep/er/new.txt"]
    );
    hover("changed-file-1", cx);
    wait_for_the_list_to_close(cx);
    assert!(
        cx.debug_bounds("file-list").is_some(),
        "it stays under you on the way"
    );
    click_on("changed-file-1", cx);
    let shown = |cx: &mut VisualTestContext| on_screen(&tab, cx).map(|(path, _)| path);
    assert_eq!(shown(cx).as_deref(), Some("deep/er/new.txt"));

    cx.simulate_mouse_move(
        gpui::point(gpui::px(30.), window.height - gpui::px(90.)),
        None,
        Modifiers::none(),
    );
    wait_for_the_list_to_close(cx);
    assert!(cx.debug_bounds("file-list").is_none());
    click_on("changed-0", cx);
    assert_eq!(
        shown(cx).as_deref(),
        Some("a.txt"),
        "the map itself works too"
    );
}

#[gpui::test]
fn files_for_a_commit_are_still_ticked_from_the_list(cx: &mut TestAppContext) {
    let folder = repo();
    fs::write(folder.path().join("a.txt"), "a\nmore\n").unwrap();
    let (tab, _, cx) = open(folder.path(), cx);
    tab.update(cx, |tab, cx| tab.fit(600., 0., cx));
    cx.run_until_parked();
    assert!(first_file_is_ticked(&tab, cx));
    hover("minimap", cx);
    click_on("tick-0", cx);
    assert!(!first_file_is_ticked(&tab, cx));
}

fn aimed(tab: &Entity<GitTab>, cx: &mut VisualTestContext) -> Showing {
    tab.update(cx, GitTab::aim_at_first_files);
    cx.run_until_parked();
    tab.read_with(cx, |tab, _| tab.showing)
}

#[gpui::test]
fn opening_changes_picks_the_first_scope_that_has_files(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    let engine = FakeEngine::start();
    let (tab, cx) = open_chat(path, &engine, cx);
    assert_eq!(aimed(&tab, cx), Showing::ThisChat, "nothing changed at all");

    git(path, &["switch", "--quiet", "--create", "side-work"]);
    reread(&tab, cx);
    assert_eq!(
        aimed(&tab, cx),
        Showing::ThisChat,
        "the branch is empty too"
    );

    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    git(
        path,
        &["commit", "--quiet", "--all", "--message", "Change a"],
    );
    reread(&tab, cx);
    assert_eq!(aimed(&tab, cx), Showing::Repo(Scope::Branch));
    assert_eq!(listed(&tab, cx), Some(vec!["a.txt".to_owned()]));

    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    reread(&tab, cx);
    assert_eq!(aimed(&tab, cx), UNCOMMITTED);

    let edit = changed_file(
        "b.txt",
        ChangedFileStatus::Modified,
        "@@ -1 +1 @@\n-b\n+b changed\n",
    );
    engine.answer(CHANGES, 200, &changes_to(vec![edit]));
    reread(&tab, cx);
    assert_eq!(aimed(&tab, cx), Showing::ThisChat);
}

fn commit(tab: &Entity<GitTab>, text: &'static str, cx: &mut VisualTestContext) {
    write_message(tab, text, cx);
    tab.update_in(cx, |tab, window, cx| tab.run(Doing::Commit, window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_commit_leaves_a_receipt_until_you_look_elsewhere(cx: &mut TestAppContext) {
    let folder = repo();
    let path = folder.path();
    fs::write(path.join("a.txt"), "a changed\n").unwrap();
    fs::write(path.join("b.txt"), "b changed\n").unwrap();
    let (tab, _, cx) = open(path, cx);
    tab.update(cx, |tab, cx| {
        tab.come_into(Sight::InFront, cx);
        tab.set_tick("b.txt".into(), Tick::LeftOut, cx);
    });
    commit(&tab, "Change a\n\nAnd say why.", cx);
    assert_eq!(said(&tab, cx).as_deref(), Some("Committed · Change a"));
    assert!(cx.debug_bounds("commit-receipt").is_none());
    assert!(cx.debug_bounds("changed-0").is_some(), "b.txt is left");

    tab.update(cx, |tab, cx| {
        tab.set_tick("b.txt".into(), Tick::Included, cx)
    });
    commit(&tab, "Change b", cx);
    assert!(cx.debug_bounds("commit-receipt").is_some());
    assert!(
        cx.debug_bounds("minimap").is_none(),
        "no old lines are left"
    );
    let leave =
        |cx: &mut VisualTestContext| tab.update(cx, |tab, cx| tab.come_into(Sight::Away, cx));
    assert_eq!(leave(cx), Afterwards::HasNothingLeft);
    assert_eq!(said(&tab, cx), None);
    tab.update(cx, |tab, cx| tab.come_into(Sight::InFront, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("commit-receipt").is_none(), "it is gone");
    assert_eq!(leave(cx), Afterwards::Stays, "only a receipt goes away");
}

#[gpui::test]
fn only_edits_made_since_you_last_looked_are_marked(cx: &mut TestAppContext) {
    let folder = repo();
    let engine = FakeEngine::start();
    let edit = |path: &str, to: &str| {
        let diff = format!("@@ -1 +1 @@\n-a\n+{to}\n");
        changed_file(path, ChangedFileStatus::Modified, &diff)
    };
    engine.answer(CHANGES, 200, &changes_to(vec![edit("a.txt", "one")]));
    let (tab, cx) = open_chat(folder.path(), &engine, cx);
    let unseen = |cx: &mut VisualTestContext| tab.read_with(cx, |tab, _| tab.has_unseen_edits());
    assert!(!unseen(cx), "what was there before you came is no news");

    let two = vec![edit("a.txt", "two"), edit("b.txt", "one")];
    engine.answer(CHANGES, 200, &changes_to(two));
    reread(&tab, cx);
    assert!(unseen(cx));
    assert!(cx.debug_bounds("unseen-on-map-0").is_some());
    tab.update(cx, |tab, cx| tab.come_into(Sight::InFront, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("unseen-on-map-0").is_none(), "it is open");
    assert!(cx.debug_bounds("unseen-on-map-1").is_some());
    click_on("changed-1", cx);
    assert!(!unseen(cx));

    let three = vec![edit("a.txt", "three"), edit("b.txt", "one")];
    engine.answer(CHANGES, 200, &changes_to(three));
    reread(&tab, cx);
    assert!(unseen(cx), "a.txt changed again behind b.txt");
    tab.update(cx, |tab, cx| tab.come_into(Sight::Away, cx));
    assert!(!unseen(cx), "you had the map in front of you");
}
