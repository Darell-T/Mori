use std::{path::Path, rc::Rc};

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};

use super::{
    Shell,
    compacting::compact_now,
    panes::{CardOverChat, CardPlace, PANE_GAP},
};
use crate::{
    assets::Icon,
    escape::closes_on_escape,
    git::Head,
    git_tab::GitTab,
    project_chip::{OnBranch, WorksOn},
    saved::SessionCard,
    session_card::{
        Actions, Branch, Changed, Contents, ContextUse, Project, WorksIn, session_card,
    },
    threads::{ProjectPlace, Thread, ThreadId, WorkspaceTarget},
    usage,
};

impl Shell {
    pub(super) fn watch_branch_pull(&mut self, cx: &mut Context<Self>) {
        let branch = self
            .current()
            .and_then(|_| self.panes.git.read(cx).feature_branch())
            .map(str::to_owned);
        let folder = self.panes.folder.clone();
        self.panes.branch_pull.update(cx, |pull, cx| {
            pull.watch(
                branch.as_deref().map(|branch| (folder.as_path(), branch)),
                cx,
            );
        });
    }

    pub(super) fn is_session_card_open(&self, window: &Window) -> bool {
        self.card_place(window) != CardPlace::Away
    }

    pub(super) fn keep_early_look(
        &mut self,
        id: ThreadId,
        engine_title: &str,
        cx: &mut Context<Self>,
    ) {
        let is_changed = self.thread(id).is_some_and(|thread| {
            thread.pinned
                || thread.session_card == SessionCard::Hidden
                || thread.title != engine_title
        });
        if is_changed {
            self.remember_look(id, cx);
        }
    }

    pub(super) fn card_beside_chat(&self, shown: f32, cx: &Context<Self>) -> Option<Div> {
        let card = self.card(cx).filter(|_| shown > 0.)?;
        Some(
            div()
                .absolute()
                .top(px(PANE_GAP))
                .right(px(PANE_GAP - 24. * (1. - shown)))
                .opacity(shown)
                .child(card),
        )
    }

    pub(super) fn card_over_chat(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        if self.card_place(window) != CardPlace::OverChat {
            return None;
        }
        let close = Self::action(cx, |shell, _, cx| {
            if !shell.panes.open_folder_in.read(cx).is_menu_open() {
                shell.panes.card_over_chat = CardOverChat::Closed;
            }
        });
        let right = if self.is_chat_covered(window) {
            0.
        } else {
            self.panes.covered_right
        };
        Some(
            div()
                .absolute()
                .top(px(PANE_GAP))
                .right(px(right + PANE_GAP))
                .child(closes_on_escape(
                    "session-card-keys",
                    Rc::new(move |_, window, cx| close(window, cx)),
                    self.card(cx)?,
                )),
        )
    }

    pub(super) fn works_on(&self, thread: &Thread, window: &Window, cx: &Context<Self>) -> WorksOn {
        let WorkspaceTarget::Project { name, .. } = &thread.workspace else {
            return WorksOn::NoProject;
        };
        if self.is_session_card_open(window) {
            return WorksOn::ShownOnTheCard;
        }
        let head = self.panes.git.read(cx).branch().map(|branch| &branch.head);
        WorksOn::Project {
            name: name.clone(),
            path: thread
                .workspace
                .working_folder()
                .display()
                .to_string()
                .into(),
            branch: branch_name(head).map(|name| OnBranch {
                name,
                show_changes: Self::action(cx, |shell, _, cx| shell.show_changes(cx)),
            }),
        }
    }

    fn card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let thread = self.current()?;
        let git = self.panes.git.read(cx);
        let unused = thread.entries.is_empty().then_some(0.);
        let contents = Contents {
            project: self.card_project(thread, git, cx),
            plan: usage::subscription(thread.in_charge().model.subscription, cx),
            context: ContextUse {
                used: thread.context.fraction().or(unused),
                compact: compact_now(thread),
            },
        };
        let card = session_card(contents, &Self::card_actions(thread.id, cx));
        Some(thread.transcript.holding(card).into_any_element())
    }

    fn card_project<'a>(
        &self,
        thread: &Thread,
        git: &'a GitTab,
        cx: &Context<Self>,
    ) -> Option<Project<'a>> {
        let WorkspaceTarget::Project {
            name,
            folder,
            place,
        } = &thread.workspace
        else {
            return None;
        };
        let head = git.branch().map(|branch| &branch.head);
        Some(Project {
            name: name.clone(),
            open_in: self.panes.open_folder_in.clone(),
            works_in: works_in(folder, place),
            branch: branch_in(place, head).map(|name| Branch {
                name,
                pull: self.panes.branch_pull.read(cx).found().cloned(),
            }),
            changed: git.chat_files().map_or(Changed::NotKnown, Changed::Files),
        })
    }

    fn card_actions(chat: ThreadId, cx: &Context<Self>) -> Actions {
        Actions {
            open_pull: Self::action(cx, |shell, window, cx| {
                let found = shell.panes.branch_pull.read(cx).found().cloned();
                if let Some(pull) = found {
                    let folder = shell.panes.folder.clone();
                    shell.open_pull(folder, pull, window, cx);
                }
            }),
            show_changes: Self::action(cx, |shell, _, cx| shell.show_chat_changes(cx)),
            show_file: Self::callback(cx, |shell, path: SharedString, _, cx| {
                shell.show_chat_file(&path, cx);
            }),
            compact: Self::action(cx, move |shell, _, cx| shell.compact(chat, cx)),
        }
    }
}

fn branch_name(head: Option<&Head>) -> Option<SharedString> {
    match head {
        Some(Head::Branch(branch)) => Some(branch.clone().into()),
        Some(Head::Detached) | None => None,
    }
}

fn branch_in(place: &ProjectPlace, head: Option<&Head>) -> Option<SharedString> {
    match place {
        ProjectPlace::LocalCheckout => branch_name(head),
        ProjectPlace::NewWorktree => None,
        ProjectPlace::ExistingWorktree { label, .. } => {
            branch_name(head).or_else(|| Some(label.clone()))
        }
    }
}

fn works_in(folder: &Path, place: &ProjectPlace) -> WorksIn {
    match place {
        ProjectPlace::LocalCheckout => WorksIn {
            name: "Local checkout",
            icon: Icon::LAPTOP,
            explained: format!(
                "Works in your own copy of the project: {}",
                folder.display()
            )
            .into(),
        },
        ProjectPlace::NewWorktree => WorksIn {
            name: "New worktree",
            icon: Icon::COPY,
            explained: "Kratos is making a separate copy of the project for this thread".into(),
        },
        ProjectPlace::ExistingWorktree { path, .. } => WorksIn {
            name: "Worktree",
            icon: Icon::COPY,
            explained: format!(
                "Works in a separate copy of the project: {}",
                path.display()
            )
            .into(),
        },
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};
    use kratos_protocol::{
        ChangedFile, ChangedFileStatus, ThreadEventBody, TurnChanges, TurnId, TurnOutcome,
    };

    use super::*;
    use crate::dictation::AVAILABLE;
    use crate::{
        branch_pull::BranchPull,
        cli::run,
        compacted::ContextSize,
        editors::Editor,
        engine::fake::{CHANGES, FakeEngine, changed_file, changes_to},
        git::Scope,
        git_tab::Showing,
        live::sample_event,
        perf::Counted,
        pulls::sample_pull,
        shell::long_thread::{open_threads, settle},
        side_panel::PanelTab,
        threads::{ContextLevel, Place},
        usage::{Limit, Subscription},
    };

    pub(in crate::shell) fn repo_on(branch: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a temp folder");
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "--quiet", "--allow-empty", "--message", "first"],
            &["switch", "--quiet", "--create", branch],
        ] {
            run("git", folder.path(), args).expect("git runs");
        }
        folder
    }

    const COMPACT: &str = "/api/threads/t/compact";

    fn in_dirty_repo<'a>(
        folder: &tempfile::TempDir,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, FakeEngine, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        std::fs::write(folder.path().join("mine.txt"), "one\ntwo\n").expect("a new file");
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2]);
        assert!(
            cx.debug_bounds("thread-works-in").is_none(),
            "no project, no branch"
        );
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the thread");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.workspace = WorkspaceTarget::Project {
                name: "Kratos".into(),
                folder: folder.path().to_path_buf(),
                place: ProjectPlace::LocalCheckout,
            };
            cx.notify();
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn agent_edits(
        shell: &Entity<Shell>,
        engine: &FakeEngine,
        files: Vec<ChangedFile>,
        cx: &mut VisualTestContext,
    ) {
        engine.answer(CHANGES, 200, &changes_to(files));
        let ended = sample_event(ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges::default(),
            context: None,
            thought_ms: 0,
        });
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![ended], cx);
            cx.notify();
        });
        settle(cx);
    }

    fn edited(path: &str) -> ChangedFile {
        let hunk = "@@ -1,2 +1,3 @@\n one\n-two\n+2\n+three\n";
        changed_file(path, ChangedFileStatus::Modified, hunk)
    }

    fn on_changes_tab(shell: &Entity<Shell>, cx: &VisualTestContext) -> (bool, Option<String>) {
        shell.read_with(cx, |shell, cx| {
            let is_open =
                shell.panes.dock.is_panel_open() && shell.panes.panel.shows(PanelTab::Changes);
            let path = shell.panes.git.read(cx).open_path().map(str::to_owned);
            (is_open, path)
        })
    }

    #[gpui::test]
    fn the_card_shows_the_threads_branch_and_pr(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, _engine, cx) = in_dirty_repo(&folder, cx);
        shell.read_with(cx, |shell, cx| {
            let git = shell.panes.git.read(cx);
            assert_eq!(git.feature_branch(), Some("side-work"));
        });
        assert!(cx.debug_bounds("thread-pull").is_none());
        shell.update(cx, |shell, cx| {
            shell.panes.branch_pull.update(cx, |found, cx| {
                *found = BranchPull::already_found(folder.path(), sample_pull(52, "side-work"));
                cx.notify();
            });
        });
        cx.run_until_parked();
        let project = cx.debug_bounds("card-project").expect("the project shows");
        let checkout = cx.debug_bounds("thread-works-in").expect("where it works");
        let branch = cx.debug_bounds("thread-branch").expect("the branch shows");
        let pull = cx
            .debug_bounds("thread-pull")
            .expect("the pull request shows");
        assert!(project.bottom() <= checkout.top() && checkout.bottom() <= branch.top());
        assert!(branch.contains(&pull.center()), "it sits on the branch row");
        cx.simulate_click(pull.center(), Modifiers::none());
        shell.read_with(cx, |shell, cx| {
            let Place::PullRequest(page) = shell.place() else {
                panic!("{:?} is not the pull request", shell.place());
            };
            assert_eq!(shell.pulls.page(page).read(cx).pull().number, 52);
        });
    }

    #[gpui::test]
    fn a_new_chat_in_a_dirty_repo_shows_no_changes(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, _engine, cx) = in_dirty_repo(&folder, cx);
        assert!(cx.debug_bounds("thread-changes-none").is_some());
        assert!(cx.debug_bounds("thread-changes-lines").is_none());
        assert!(cx.debug_bounds("thread-file-0").is_none());

        press("thread-changes", cx);
        assert_eq!(on_changes_tab(&shell, cx), (true, None));
        assert!(cx.debug_bounds("no-chat-changes").is_some());
        assert!(cx.debug_bounds("changed-0").is_none());

        press("see-uncommitted", cx);
        let shown = Some("mine.txt".to_owned());
        assert_eq!(on_changes_tab(&shell, cx), (true, shown));
        assert!(cx.debug_bounds("changed-0").is_some());
    }

    #[gpui::test]
    fn the_closed_panels_button_tells_of_edits_until_you_look(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, engine, cx) = in_dirty_repo(&folder, cx);
        assert!(cx.debug_bounds("panel-toggle").is_some());
        assert!(cx.debug_bounds("panel-news").is_none(), "nothing is new");

        agent_edits(&shell, &engine, vec![edited("src/one.rs")], cx);
        let toggle = cx.debug_bounds("panel-toggle").expect("the button");
        let dot = cx.debug_bounds("panel-news").expect("a dot");
        assert!(toggle.contains(&dot.center()));

        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-news").is_none(), "tabs tell it now");
        shell.read_with(cx, |shell, cx| {
            assert!(shell.panes.git.read(cx).has_unseen_edits());
            let look = shell.look_of(&PanelTab::Changes, shell.edits(cx));
            assert_eq!(look.status, crate::side_panel::strip::Status::NeedsYou);
        });
        shell.update(cx, |shell, cx| {
            shell.show_changes(cx);
            cx.notify();
        });
        settle(cx);
        press("resize-panel", cx);
        shell.update(cx, |shell, cx| {
            shell.toggle_panel();
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-news").is_none(), "you saw it");
        shell.read_with(cx, |shell, cx| {
            let look = shell.look_of(&PanelTab::Changes, shell.edits(cx));
            assert_ne!(look.status, crate::side_panel::strip::Status::NeedsYou);
        });
    }

    #[gpui::test]
    fn a_peek_counts_the_lines_that_changed(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, _engine, cx) = in_dirty_repo(&folder, cx);
        let reply = crate::live::Part::Reply {
            id: "r".into(),
            text: "[your own file](mine.txt)".into(),
        };
        crate::shell::long_thread::say(&shell, reply, cx);
        settle(cx);
        let words = cx.debug_bounds("links").expect("the link");
        let link = words.origin + gpui::point(gpui::px(30.), gpui::px(8.));
        cx.simulate_mouse_move(link, None, Modifiers::none());
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(260));
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-peek").is_some());
        assert!(cx.debug_bounds("file-peek-counts").is_some());
    }

    #[gpui::test]
    fn the_changes_tab_leaves_with_its_receipt(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, _engine, cx) = in_dirty_repo(&folder, cx);
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            shell.show_changes(cx);
            cx.notify();
        });
        settle(cx);
        let shown = Some("mine.txt".to_owned());
        assert_eq!(
            on_changes_tab(&shell, cx),
            (true, shown),
            "not an empty page"
        );

        shell.update_in(cx, |shell, window, cx| {
            shell.panes.git.update(cx, |git, cx| {
                git.commit_everything("Keep mine", window, cx);
            });
        });
        settle(cx);
        settle(cx);
        assert!(cx.debug_bounds("commit-receipt").is_some());
        assert_eq!(on_changes_tab(&shell, cx), (true, None), "it stays open");
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            cx.notify();
        });
        settle(cx);
        settle(cx);
        shell.read_with(cx, |shell, _| {
            let tabs: Vec<_> = shell.panes.panel.tabs().cloned().collect();
            assert_eq!(tabs, [PanelTab::Files]);
        });
    }

    #[gpui::test]
    fn files_the_chat_changed_are_listed_and_open_in_this_chat(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, engine, cx) = in_dirty_repo(&folder, cx);
        agent_edits(
            &shell,
            &engine,
            vec![edited("src/one.rs"), edited("src/two.rs")],
            cx,
        );
        shell.read_with(cx, |shell, cx| {
            let files = shell
                .panes
                .git
                .read(cx)
                .chat_files()
                .expect("they are read");
            assert_eq!(crate::git_tab::lines_changed(files), (4, 2));
        });
        assert!(cx.debug_bounds("thread-changes-none").is_none());
        assert!(cx.debug_bounds("thread-changes-lines").is_some());
        assert!(cx.debug_bounds("thread-file-2").is_none(), "not mine.txt");
        shell.update(cx, |shell, cx| {
            let uncommitted = Showing::Repo(Scope::Uncommitted);
            let git = shell.panes.git.clone();
            git.update(cx, |git, cx| git.show(uncommitted, cx));
        });
        settle(cx);

        press("thread-file-1", cx);
        let second = Some("src/two.rs".to_owned());
        assert_eq!(on_changes_tab(&shell, cx), (true, second));
        assert!(cx.debug_bounds("changed-1").is_some());

        press("Uncommitted", cx);
        let mine = Some("mine.txt".to_owned());
        assert_eq!(on_changes_tab(&shell, cx), (true, mine));
        assert!(cx.debug_bounds("changed-1").is_none());
    }

    #[gpui::test]
    fn a_long_list_of_files_ends_in_how_many_more(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, engine, cx) = in_dirty_repo(&folder, cx);
        let files = (0..9).map(|number| edited(&format!("{number}.rs")));
        agent_edits(&shell, &engine, files.collect(), cx);
        assert!(cx.debug_bounds("thread-file-5").is_some());
        assert!(cx.debug_bounds("thread-file-6").is_none());
        press("thread-more-files", cx);
        assert!(on_changes_tab(&shell, cx).0);
    }

    fn plan(limits: &[(&str, f32)]) -> Subscription {
        let limits = limits.iter().map(|(period, used)| Limit {
            period: (*period).to_owned(),
            used: *used,
            resets_at: None,
        });
        Subscription {
            provider: crate::provider::Model::default().subscription,
            plan: "Pro".into(),
            blocked: false,
            limits: limits.collect(),
        }
    }

    #[gpui::test]
    fn the_card_shows_limits_and_context_and_compacts(cx: &mut TestAppContext) {
        let folder = repo_on("side-work");
        let (shell, engine, cx) = in_dirty_repo(&folder, cx);
        assert!(cx.debug_bounds("card-session").is_none(), "not known");
        press("card-compact", cx);
        assert_eq!(engine.heard("POST", COMPACT), 0, "nothing to compact yet");

        shell.update(cx, |shell, cx| {
            let known = plan(&[("5-hour", 0.38), ("Weekly", 0.61)]);
            shell.show_usage(vec![known], cx);
            let size = ContextSize {
                tokens: 32_000,
                window: 200_000,
            };
            shell.thread_mut(0).expect("the chat").context = ContextLevel::Used(size);
        });
        settle(cx);
        agent_edits(&shell, &engine, vec![edited("one.rs")], cx);
        let frame = crate::perf::work_done_by(|| {
            shell.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        });
        assert!(frame.of(Counted::SessionCardRender) > 0);
        assert_eq!(frame.of(Counted::PaintedPath), 0);

        let rows = [
            "thread-file-0",
            "card-session",
            "card-weekly",
            "card-context",
        ]
        .map(|name| cx.debug_bounds(name).expect(name));
        assert!(rows.windows(2).all(|two| two[0].bottom() <= two[1].top()));
        let card = cx.debug_bounds("session-card").expect("the card");
        let bar = cx.debug_bounds("card-context-bar").expect("the bar");
        let compact = cx.debug_bounds("card-compact").expect("the button");
        assert!(bar.size.width > px(60.), "{bar:?}");
        assert!(bar.right() < compact.left() && compact.right() < card.right());

        press("card-compact", cx);
        assert_eq!(engine.heard("POST", COMPACT), 1);
        press("card-compact", cx);
        assert_eq!(engine.heard("POST", COMPACT), 1, "one is on its way");
    }

    #[gpui::test]
    fn the_row_under_the_message_box_says_where_the_agent_works(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let branch =
            "a-branch-name-that-is-much-too-long-to-fit-beside-the-model-in-a-small-window";
        let folder = repo_on(branch);
        let (shell, cx) = open_threads(cx, [2]);
        assert!(cx.debug_bounds("reply-folder").is_some(), "No project");
        assert!(cx.debug_bounds("reply-branch").is_none());
        shell.update_in(cx, |shell, window, cx| {
            shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
                name: "Kratos".into(),
                folder: folder.path().to_path_buf(),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sync_panes_folder(window, cx);
            shell.panes.git.clone().update(cx, |git, cx| {
                git.watch(crate::git_tab::Attention::OnChanges, cx)
            });
            cx.notify();
        });
        cx.run_until_parked();
        let picker = cx.debug_bounds("model-picker").expect("the model shows");
        assert!(cx.debug_bounds("card-project").is_some());
        assert!(cx.debug_bounds("reply-folder").is_none(), "the card has it");
        assert!(cx.debug_bounds("reply-branch").is_none());
        press("session-card-toggle", cx);
        let wide = cx.debug_bounds("reply-folder").expect("the project shows");
        let moved = cx.debug_bounds("model-picker").expect("the model shows");
        assert_eq!(moved.size, picker.size);
        cx.simulate_resize(size(px(640.), px(700.)));
        settle(cx);
        let tray = cx.debug_bounds("reply-tray").expect("the row");
        let folder = cx.debug_bounds("reply-folder").expect("the project shows");
        let branch = cx.debug_bounds("reply-branch").expect("the branch shows");
        let context = cx.debug_bounds("reply-context").expect("the ring shows");
        assert_eq!(
            folder.size.width, wide.size.width,
            "only the branch shortens"
        );
        assert!(folder.right() <= branch.left());
        assert!(context.right() <= tray.right(), "{context:?} {tray:?}");
        cx.simulate_click(branch.center(), Modifiers::none());
        shell.read_with(cx, |shell, _| {
            assert!(shell.panes.panel.shows(PanelTab::Changes));
        });
    }

    #[gpui::test]
    fn in_a_narrow_chat_nothing_lies_over_anything_else(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = repo_on("fix-the-average");
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            let model = crate::provider::Model {
                name: "Claude Sonnet 5.5",
                ..crate::provider::Provider::Claude.models()[1]
            };
            shell
                .settings
                .reviewer
                .show(crate::reviewer_settings::samples::overview(
                    kratos_protocol::ReviewWhen::FilesChanged,
                ));
            let thread = shell.thread_mut(0).expect("the thread");
            thread.defaults.set_model(model);
            thread.session_card = SessionCard::Hidden;
            thread.workspace = WorkspaceTarget::Project {
                name: "number-tools".into(),
                folder: folder.path().to_path_buf(),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sync_panes_folder(window, cx);
            shell.panes.git.clone().update(cx, |git, cx| {
                git.watch(crate::git_tab::Attention::OnChanges, cx)
            });
            cx.notify();
        });
        cx.run_until_parked();
        for width in (580..1100).step_by(20) {
            cx.simulate_resize(size(px(width as f32), px(700.)));
            settle(cx);
            let drawn = |name: &'static str, cx: &mut VisualTestContext| {
                cx.debug_bounds(name)
                    .unwrap_or_else(|| panic!("{name} at {width}"))
            };
            let tray = drawn("reply-tray", cx);
            let left = drawn("reply-works-on", cx);
            let model = drawn("model-picker", cx);
            let folder = drawn("reply-folder", cx);
            let branch = drawn("reply-branch", cx);
            let review = drawn("review-choice", cx);
            let field = drawn("reply-field", cx);
            let text = drawn("message-text", cx);
            let send = drawn("send-dimmed", cx);
            let first_action = if AVAILABLE {
                drawn("dictate", cx)
            } else {
                send
            };
            assert!(text.right() <= first_action.left(), "at {width}");
            assert!(first_action.left() <= send.left(), "at {width}");
            assert!(send.right() <= field.right(), "at {width}");
            assert!(left.right() <= model.left(), "at {width}");
            assert!(model.right() <= review.left(), "at {width}");
            assert!(model.size.width > px(100.), "at {width}: {model:?}");
            assert!(folder.right() <= left.right(), "at {width}");
            assert!(drawn("reply-context", cx).right() <= tray.right());
            let is_hidden = branch.top() >= left.bottom();
            assert!(
                is_hidden || (folder.right() <= branch.left() && branch.right() <= left.right()),
                "at {width}: {folder:?} {branch:?} {left:?}"
            );
        }
    }

    fn press(selector: &'static str, cx: &mut VisualTestContext) {
        let button = cx.debug_bounds(selector).expect("the button is drawn");
        cx.simulate_click(button.center(), Modifiers::none());
        std::thread::sleep(std::time::Duration::from_millis(250));
        cx.update(|window, _| window.refresh());
        settle(cx);
    }

    fn is_card_drawn(cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds("session-card").is_some()
    }

    #[gpui::test]
    fn hiding_the_card_hides_it_for_that_session_only(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        cx.simulate_resize(size(px(1360.), px(1000.)));
        settle(cx);
        let card = cx.debug_bounds("session-card").expect("it shows at first");
        let message = cx.debug_bounds("entry-1").expect("the reply is drawn");
        assert!(message.right() <= card.left(), "the chat keeps clear of it");

        press("session-card-toggle", cx);
        assert!(!is_card_drawn(cx));
        let go_to = |id, cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                shell.navigate_to(Place::Thread(id), window, cx);
            });
            std::thread::sleep(std::time::Duration::from_millis(250));
            cx.update(|window, _| window.refresh());
            settle(cx);
        };
        go_to(1, cx);
        assert!(is_card_drawn(cx), "the other session still shows its own");
        go_to(0, cx);
        assert!(!is_card_drawn(cx), "this one stays hidden");
        press("session-card-toggle", cx);
        assert!(is_card_drawn(cx));
    }

    #[gpui::test]
    fn the_hint_says_what_the_next_click_does(cx: &mut TestAppContext) {
        let (_shell, cx) = open_threads(cx, [2]);
        cx.simulate_resize(size(px(1360.), px(1000.)));
        settle(cx);
        let button = cx
            .debug_bounds("session-card-toggle")
            .expect("the button is drawn")
            .center();
        let rest_on_it = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(button, None, Modifiers::none());
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            settle(cx);
        };
        rest_on_it(cx);
        assert!(cx.debug_bounds("hint-Hide the session card").is_some());
        press("session-card-toggle", cx);
        rest_on_it(cx);
        assert!(cx.debug_bounds("hint-Hide the session card").is_none());
        assert!(cx.debug_bounds("hint-Show the session card").is_some());

        cx.simulate_mouse_move(gpui::point(px(400.), px(400.)), None, Modifiers::none());
        settle(cx);
        cx.simulate_mouse_move(button, None, Modifiers::none());
        press("session-card-toggle", cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
        assert!(
            cx.debug_bounds("hint-Show the session card").is_none(),
            "a click before the hint appears does not leave the old words waiting"
        );
    }

    #[gpui::test]
    fn a_hidden_card_is_remembered_once_the_session_has_started(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(0).expect("the thread");
            thread.session_card = SessionCard::Hidden;
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            shell.keep_early_look(0, "A thread", cx);
            assert_eq!(shell.looks["t"].session_card, SessionCard::Hidden);
        });
    }

    #[gpui::test]
    fn the_card_makes_way_for_the_side_panel_and_its_button_brings_it_back(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = open_threads(cx, [2]);
        cx.simulate_resize(size(px(1360.), px(1000.)));
        settle(cx);
        press("panel-toggle", cx);
        assert!(!is_card_drawn(cx));

        press("session-card-toggle", cx);
        let card = cx.debug_bounds("session-card").expect("it opens again");
        let panel = cx.debug_bounds("side-panel").expect("the panel stays");
        assert!(card.right() <= panel.left());
        press("session-card-toggle", cx);
        assert!(!is_card_drawn(cx));

        press("panel-toggle", cx);
        assert!(is_card_drawn(cx), "that did not hide it for the session");
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the thread");
            assert_eq!(thread.session_card, SessionCard::Shown);
        });
    }

    #[gpui::test]
    fn escape_closes_the_editor_menu_before_the_card(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        cx.simulate_resize(size(px(1360.), px(1000.)));
        shell.update(cx, |shell, cx| {
            shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
                name: "Kratos".into(),
                folder: "nowhere".into(),
                place: ProjectPlace::LocalCheckout,
            };
            shell.panes.open_folder_in.update(cx, |open_in, _| {
                open_in.offer(vec![Editor::Zed, Editor::Cursor]);
            });
        });
        settle(cx);
        press("panel-toggle", cx);
        press("session-card-toggle", cx);
        press("pick-editor", cx);
        let is_menu_open = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, cx| {
                shell.panes.open_folder_in.read(cx).is_menu_open()
            })
        };
        assert!(is_menu_open(cx));

        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!is_menu_open(cx));
        assert!(is_card_drawn(cx), "the card stays for the next Escape");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!is_card_drawn(cx));
    }

    #[test]
    fn a_worktree_shows_its_label_until_git_answers() {
        let place = ProjectPlace::ExistingWorktree {
            path: "/trees/side".into(),
            label: "side-work".into(),
        };
        let name = |head: Option<&Head>| branch_in(&place, head).expect("a branch");
        assert_eq!(name(None), "side-work");
        assert_eq!(name(Some(&Head::Detached)), "side-work");
        assert_eq!(name(Some(&Head::Branch("renamed".into()))), "renamed");
        assert_eq!(works_in(Path::new("/kratos"), &place).name, "Worktree");
        assert_eq!(branch_in(&ProjectPlace::NewWorktree, None), None);
    }
}
