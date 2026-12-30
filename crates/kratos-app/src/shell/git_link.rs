use gpui::{App, Context, Window};
use kratos_api_client::Followed;

use super::{Shell, panes::Following};
use crate::{
    files_tab::Document,
    git_tab::{Afterwards, Attention, ChatSource, GitEvent, GitTab, Showing, Sight},
    live, motion,
    side_panel::PanelTab,
    threads::{Place, ThreadId},
};

impl Shell {
    pub(super) fn hear_changes_tab(
        &mut self,
        event: &GitEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GitEvent::Send(comments) => self.send_comments(comments, window, cx),
            GitEvent::Attach { lines, words } => {
                self.attach_lines(lines.clone(), window, cx);
                if let Some(words) = words {
                    self.add_to_message(words, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn send_comments(&mut self, comments: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Place::Thread(id) = self.place() {
            self.send_to_thread(id, comments.to_owned().into(), Vec::new(), cx);
            self.show_newest();
            return;
        }
        let input = self.active_input().clone();
        input.update(cx, |input, cx| {
            input.insert(comments.to_owned(), window, cx);
            crate::text_box::type_in(input, window, cx);
        });
    }

    pub(super) fn watch_git(&mut self, cx: &mut Context<Self>) {
        let sight = self.sight_of_changes();
        let attention = self.attention(sight, cx);
        let chat = self.current().map(|thread| thread.id);
        let source = self.chat_source();
        let followed = match &self.panes.following {
            Following::File(doc) if self.is_on_show(&PanelTab::Follow) => {
                Some(doc.view.path.clone())
            }
            _ => None,
        };
        let afterwards = self.panes.git.update(cx, |git, cx| {
            git.show_chat(chat, source, cx);
            git.watch(attention, cx);
            if let Some(path) = followed {
                git.saw_elsewhere(&path, cx);
            }
            git.come_into(sight, cx)
        });
        if afterwards == Afterwards::HasNothingLeft {
            self.panes.panel.close(&PanelTab::Changes);
        }
    }

    fn sight_of_changes(&self) -> Sight {
        if self.panes.dock.is_panel_open() && self.panes.panel.shows(PanelTab::Changes) {
            Sight::InFront
        } else {
            Sight::Away
        }
    }

    fn attention(&self, sight: Sight, cx: &App) -> Attention {
        if motion::is_out_of_sight(cx) {
            Attention::Elsewhere
        } else if sight == Sight::InFront {
            Attention::OnChanges
        } else if self.current().is_some() || self.is_launcher_showing() {
            Attention::OnChat
        } else {
            Attention::Elsewhere
        }
    }

    fn chat_source(&self) -> ChatSource {
        let Some(remote) = self.current().and_then(|thread| thread.remote()).cloned() else {
            return ChatSource::NothingSent;
        };
        match self.engine.connected().cloned() {
            Some(engine) => ChatSource::Engine { engine, remote },
            None => ChatSource::EngineAway,
        }
    }

    pub(super) fn show_chat_changes(&mut self, cx: &mut Context<Self>) {
        self.show_tab(PanelTab::Changes);
        self.panes
            .git
            .update(cx, |git, cx| git.show(Showing::ThisChat, cx));
    }

    pub(super) fn show_chat_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.show_tab(PanelTab::Changes);
        self.panes
            .git
            .update(cx, |git, cx| git.open_in_chat(path, cx));
    }

    pub(super) fn follow_edits(
        &mut self,
        id: ThreadId,
        batch: &[Followed],
        cx: &mut Context<Self>,
    ) {
        let is_on_screen = self.place() == Place::Thread(id);
        if batch.iter().any(live::may_change_files) && self.works_in_the_open_folder(id) {
            self.panes.git.update(cx, GitTab::files_were_edited);
        }
        if !is_on_screen || !self.panes.panel.follows_agent() {
            return;
        }
        let Some(edited) = batch.iter().rev().find_map(live::edited_file) else {
            return;
        };
        let path = self.path_in_folder(edited);
        self.panes.following = Following::File(Document::open(
            crate::file_link::FileLink {
                path: path.into(),
                lines: None,
            },
            None,
            &self.panes.folder,
            &self.code_style,
            cx,
        ));
    }

    fn works_in_the_open_folder(&self, id: ThreadId) -> bool {
        self.current()
            .zip(self.thread(id))
            .is_some_and(|(open, worker)| {
                open.workspace.working_folder() == worker.workspace.working_folder()
            })
    }

    pub(super) fn show_change(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = self.path_in_folder(path);
        if self.panes.git.read(cx).is_unreadable() {
            self.open_file(path.into(), cx);
            return;
        }
        self.show_tab(PanelTab::Changes);
        self.panes
            .git
            .update(cx, |git, cx| git.follow_edit(path, cx));
    }

    fn path_in_folder(&self, path: &str) -> String {
        let folder = self.panes.folder.to_string_lossy().replace('\\', "/");
        let path = path.replace('\\', "/");
        match path.get(..folder.len()) {
            Some(start) if start.eq_ignore_ascii_case(&folder) => {
                path[folder.len()..].trim_start_matches('/').to_owned()
            }
            Some(_) | None => path,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::{
        AgentItem, CappedText, ChangedFileStatus, FileChange, FileChangeKind, ItemStatus,
        ThreadEventBody, TurnId,
    };

    use super::*;
    use crate::{
        engine::fake::{CHANGES, FakeEngine, changed_file, changes_to},
        live::sample_event,
        shell::{
            long_thread::{open_threads, settle},
            session_card::tests::repo_on,
        },
        side_panel::TabSlot,
        threads::{ProjectPlace, WorkspaceTarget},
    };

    fn in_repo<'a>(
        folder: &tempfile::TempDir,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let edited = ["one.txt", "two.txt"].map(|name| {
            fs::write(folder.path().join(name), "a line\n").expect("a new file");
            changed_file(
                name,
                ChangedFileStatus::Untracked,
                "@@ -0,0 +1 @@\n+a line\n",
            )
        });
        engine.answer(CHANGES, 200, &changes_to(edited.into()));
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the thread");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.workspace = WorkspaceTarget::Project {
                name: "Kratos".into(),
                folder: folder.path().to_path_buf(),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sync_panes_folder(window, cx);
            cx.notify();
        });
        settle(cx);
        (shell, cx)
    }

    fn agent_edits(
        shell: &Entity<Shell>,
        folder: &tempfile::TempDir,
        name: &str,
        cx: &mut VisualTestContext,
    ) {
        let edit = sample_event(ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new("turn".into()),
            item: AgentItem::FileChanges {
                id: name.to_owned(),
                status: ItemStatus::Completed,
                changes: vec![FileChange {
                    path: folder.path().join(name).display().to_string(),
                    kind: FileChangeKind::Add,
                    diff: CappedText::new("a line\n", 100),
                }],
            },
            reason: None,
        });
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![edit], cx);
        });
        settle(cx);
    }

    fn open_change(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |shell, cx| {
            shell.panes.git.read(cx).open_path().map(str::to_owned)
        })
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let button = cx.debug_bounds(name).expect(name);
        cx.simulate_click(button.center(), Modifiers::none());
        settle(cx);
    }

    #[gpui::test]
    fn follow_agent_opens_each_file_the_agent_edits(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, cx) = in_repo(&folder, cx);
        agent_edits(&shell, &folder, "two.txt", cx);
        shell.read_with(cx, |shell, _| {
            assert!(
                !shell.panes.dock.is_panel_open(),
                "a closed panel stays closed"
            );
        });
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            cx.notify();
        });
        settle(cx);
        agent_edits(&shell, &folder, "one.txt", cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.panes.panel.slots, [TabSlot::One(PanelTab::Files)]);
            assert!(matches!(shell.panes.following, Following::Waiting));
        });
        click("panel-launcher", cx);
        click("open-panel-follow", cx);
        let before = open_change(&shell, cx);
        for name in ["two.txt", "one.txt", "two.txt"] {
            agent_edits(&shell, &folder, name, cx);
            shell.read_with(cx, |shell, _| {
                let Following::File(doc) = &shell.panes.following else {
                    panic!("Follow shows the latest edit")
                };
                assert_eq!(doc.view.path.as_ref(), name);
                assert!(shell.panes.panel.shows(PanelTab::Follow));
            });
            assert_eq!(open_change(&shell, cx), before);
        }
        click("panel-files", cx);
        agent_edits(&shell, &folder, "one.txt", cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.panes.panel.shows(PanelTab::Files));
            assert!(
                matches!(&shell.panes.following, Following::File(doc) if doc.view.path == "one.txt")
            );
        });
        click("close-panel-follow", cx);
        agent_edits(&shell, &folder, "two.txt", cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.panes.panel.slots, [TabSlot::One(PanelTab::Files)]);
            assert!(matches!(shell.panes.following, Following::Waiting));
        });
        assert_eq!(open_change(&shell, cx), before, "Changes stays undisturbed");
    }

    #[gpui::test]
    fn a_comment_added_to_the_chat_follows_what_you_wrote(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let add = |words: Option<&'static str>, cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                let event = GitEvent::Attach {
                    lines: "stats.py:3".into(),
                    words: words.map(Into::into),
                };
                shell.hear_changes_tab(&event, window, cx);
                let typed = shell.reply.read(cx).value().to_string();
                (typed, shell.attached_files().len())
            })
        };
        assert_eq!(add(None, cx), (String::new(), 1));
        assert_eq!(add(Some("Fix this."), cx), ("Fix this.".to_owned(), 2));
        let both = "Fix this.\n\nAnd this.".to_owned();
        assert_eq!(add(Some("And this."), cx), (both.clone(), 3));
        shell.read_with(cx, |shell, _| {
            let kept = &shell.thread(0).expect("the chat").draft.text;
            assert_eq!(*kept, both, "it is still there after a visit elsewhere");
        });
    }

    #[gpui::test]
    fn a_message_of_only_lines_has_no_empty_bubble(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        for (text, entry, bubble) in [("", 2, "words-2-0"), ("Fix this.", 4, "words-4-0")] {
            shell.update(cx, |shell, cx| {
                shell.send_to_thread(0, text.into(), vec!["stats.py:3".into()], cx);
                let sent = &shell.thread(0).expect("the chat").entries[entry];
                assert!(matches!(sent, crate::threads::Entry::You { .. }));
                shell.show_newest();
                cx.notify();
            });
            settle(cx);
            assert_eq!(cx.debug_bounds(bubble).is_some(), !text.is_empty());
        }
    }

    #[gpui::test]
    fn a_denied_edit_is_not_followed(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            shell.panes.panel.open_beside(PanelTab::Follow);
            let denied = sample_event(ThreadEventBody::ItemCompleted {
                turn_id: TurnId::new("turn".into()),
                item: AgentItem::FileChanges {
                    id: "edit".into(),
                    status: ItemStatus::Declined,
                    changes: vec![FileChange {
                        path: "one.txt".into(),
                        kind: FileChangeKind::Add,
                        diff: CappedText::new("a line\n", 100),
                    }],
                },
                reason: None,
            });
            shell.apply_live_events(0, vec![denied], cx);
            assert!(shell.panes.panel.shows(PanelTab::Files));
            assert!(shell.panes.files.is_empty(), "it opens no file either");
            assert!(matches!(shell.panes.following, Following::Waiting));
        });
    }

    #[gpui::test]
    fn maximize_and_back_keeps_the_layout(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, cx) = in_repo(&folder, cx);
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Changes);
            shell.panes.dock.open_terminal();
            cx.notify();
        });
        settle(cx);
        click("split-panel", cx);
        click("open-panel-files", cx);
        let layout = |cx: &mut VisualTestContext| {
            ["side-panel", "terminal"].map(|part| cx.debug_bounds(part).expect(part))
        };
        let before = layout(cx);
        click("resize-panel", cx);
        assert!(
            layout(cx)[0].size.width > before[0].size.width,
            "it fills the window"
        );
        click("resize-panel", cx);
        assert_eq!(layout(cx), before);
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.panes.panel.current(),
                Some(&TabSlot::Pair(PanelTab::Changes, PanelTab::Files))
            );
        });
    }

    #[gpui::test]
    fn the_open_files_counts_show_above_it_only_when_the_list_hides_them(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        fs::create_dir(folder.path().join("deep")).unwrap();
        let (shell, cx) = in_repo(&folder, cx);
        fs::write(folder.path().join("deep/new.txt"), "a line\n").unwrap();
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Changes);
            cx.notify();
        });
        settle(cx);
        settle(cx);
        shell.update(cx, |shell, cx| {
            shell.open_file("deep/new.txt".into(), cx);
        });
        settle(cx);
        assert!(cx.debug_bounds("open-file-counts").is_none());

        shell.update(cx, |shell, cx| {
            shell.tree.toggle("deep");
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("open-file-counts").is_some());
    }
}
