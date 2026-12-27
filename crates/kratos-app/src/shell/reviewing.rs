use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, SharedString,
    StatefulInteractiveElement as _,
};
use kratos_api_client::ClientError;
use kratos_protocol::{
    ChatReviewChoice, RequiredText, ReviewDecision, ReviewOverview, ReviewSettings,
    SetProjectReviewFile, WorkspaceId,
};

use super::{Shell, settings::PathPick};
use crate::{
    alert::{AlertWords, alert_row},
    assets::Icon,
    composer::ReviewSlot,
    engine::Engine,
    helper_tiles::{Tile, Waits},
    review::ReviewAct,
    review_menu::{ChoseReview, ReviewMenu},
    reviewer_settings::{ReviewerChange, is_missing_words},
    theme,
    threads::{Thread, ThreadId, ThreadKind},
    ui,
};

pub(super) fn review_menu(cx: &mut Context<Shell>) -> Entity<ReviewMenu> {
    let menu = cx.new(ReviewMenu::new);
    cx.subscribe(&menu, |shell, _, ChoseReview(choice), cx| {
        shell.choose_review(*choice, cx);
    })
    .detach();
    menu
}

impl Shell {
    pub(super) fn act_on_review(
        &mut self,
        chat: ThreadId,
        entry: usize,
        act: ReviewAct,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread_mut(chat) else {
            return;
        };
        let was_at_end = thread.transcript.is_at_end();
        let Some(review) = thread.review_at(entry) else {
            return;
        };
        match act {
            ReviewAct::OpenOrClose => {
                review.open_or_close();
                if was_at_end {
                    thread.transcript.scroll_to_bottom();
                }
            }
            ReviewAct::Tick(problem) => review.tick(problem),
            ReviewAct::FixTicked | ReviewAct::LeaveAsIs => {
                if let Some(decision) = review.decide(act) {
                    self.send_decision(chat, entry, decision, cx);
                }
            }
        }
    }

    fn send_decision(
        &mut self,
        chat: ThreadId,
        entry: usize,
        decision: ReviewDecision,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.connected().cloned();
        let remote = self.remote_of(chat);
        let Some(review) = self
            .thread_mut(chat)
            .and_then(|thread| thread.review_at(entry))
        else {
            return;
        };
        let (Some(engine), Some(remote)) = (engine, remote) else {
            review.submission_failed("Kratos's engine isn't connected.".into());
            return;
        };
        let id = review.id().clone();
        let picks_a_file = matches!(decision, ReviewDecision::UseFile { .. });
        let sent = cx.background_spawn({
            let id = id.clone();
            async move { engine.decide_review(&remote, &id, &decision) }
        });
        cx.spawn(async move |shell, cx| {
            let answer = sent.await;
            shell
                .update(cx, |shell, cx| {
                    if picks_a_file && answer.is_ok() {
                        shell.update_reviews(cx, Engine::reviews);
                    }
                    if let Some(thread) = shell.thread_mut(chat) {
                        match answer {
                            Ok(reviews) => {
                                thread.review_submission_finished(&id);
                                if let Some(latest) = reviews.latest {
                                    thread.review_changed(latest);
                                }
                            }
                            Err(error) => thread.review_submission_failed(&id, why(&error)),
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn missing_review_file(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (entry, review) = thread.newest_review()?;
        let path = review.missing_file()?;
        let chat = thread.id;
        let reason = review
            .why_not_submitted()
            .cloned()
            .unwrap_or_else(|| "The review has not started".into());
        let words = AlertWords {
            title: is_missing_words(path),
            in_full: format!("{path} is missing. {reason}").into(),
            reason,
        };
        let choose = ui::quiet_button("choose-review-file", "Choose a file")
            .debug_selector(|| "choose-review-file".to_owned())
            .tab_index(0)
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.choose_missing_file(chat, entry, cx);
            }));
        let without = ui::primary_button("review-without-file", "Review without it")
            .debug_selector(|| "review-without-file".to_owned())
            .tab_index(0)
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.decide_missing_file(chat, entry, ReviewDecision::ReviewWithoutFile, cx);
            }));
        let buttons = [choose, without].map(gpui::IntoElement::into_any_element);
        let buttons = (!review.is_sending()).then_some(buttons);
        let icon = Icon::ALERT.render(14., theme::orange());
        Some(alert_row(icon, words, buttons.into_iter().flatten()))
    }

    fn choose_missing_file(&self, chat: ThreadId, entry: usize, cx: &mut Context<Self>) {
        self.choose_review_file(cx, move |shell, file, cx| {
            shell.decide_missing_file(chat, entry, ReviewDecision::UseFile { file }, cx);
        });
    }

    pub(super) fn decide_missing_file(
        &mut self,
        chat: ThreadId,
        entry: usize,
        decision: ReviewDecision,
        cx: &mut Context<Self>,
    ) {
        let review = self
            .thread_mut(chat)
            .and_then(|thread| thread.review_at(entry));
        if review.is_some_and(|review| review.start_after_all()) {
            self.send_decision(chat, entry, decision, cx);
        }
        cx.notify();
    }

    fn choose_review_file(
        &self,
        cx: &mut Context<Self>,
        chosen: impl FnOnce(&mut Self, RequiredText, &mut Context<Self>) + 'static,
    ) {
        self.pick_paths(
            "Choose review file",
            PathPick::File,
            cx,
            move |shell, mut paths, cx| {
                let path = paths.pop().map(|path| path.to_string_lossy().into_owned());
                if let Some(file) = path.and_then(|path| RequiredText::new(&path)) {
                    chosen(shell, file, cx);
                }
            },
        );
    }

    pub(super) fn with_reviewer_waiting(&self, thread: &Thread, mut tiles: Vec<Tile>) -> Vec<Tile> {
        let Some(((reviewer, round), most)) = thread
            .review_after_fixes()
            .zip(self.settings.reviewer.most_rounds())
        else {
            return tiles;
        };
        let at = tiles.iter().position(|tile| tile.id == reviewer);
        let at = at.or_else(|| {
            let helper = thread.helpers.get(&reviewer)?;
            tiles.push(helper.tile(&self.panes.folder));
            Some(tiles.len() - 1)
        });
        if let Some(at) = at {
            tiles[at].waits = Waits::Fixes {
                round,
                most: most.get(),
            };
        }
        tiles
    }

    pub(super) fn review_slot(&self) -> ReviewSlot {
        let is_main = self
            .current()
            .is_some_and(|thread| thread.kind == ThreadKind::OnItsOwn);
        if is_main && self.settings.reviewer.reviews_by_itself() {
            ReviewSlot::Shown(self.review_menu.clone())
        } else {
            ReviewSlot::Hidden
        }
    }

    pub(super) fn sync_review_menu(&self, cx: &mut Context<Self>) {
        if let Some(choice) = self.current().map(|thread| thread.review_choice) {
            self.review_menu.update(cx, |menu, _| menu.show(choice));
        }
    }

    fn choose_review(&mut self, choice: ChatReviewChoice, cx: &mut Context<Self>) {
        let Some(chat) = self.current().map(|thread| thread.id) else {
            return;
        };
        let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), self.remote_of(chat))
        else {
            return;
        };
        let before = self
            .thread_mut(chat)
            .map(|thread| std::mem::replace(&mut thread.review_choice, choice));
        let saved = cx.background_spawn(async move { engine.set_review_choice(&remote, choice) });
        cx.spawn(async move |shell, cx| {
            let saved = saved.await.ok().map(|reviews| reviews.choice);
            shell
                .update(cx, |shell, cx| {
                    if let (Some(thread), Some(choice)) = (shell.thread_mut(chat), saved.or(before))
                    {
                        thread.review_choice = choice;
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn ask_about_reviews(&self, chat: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), self.remote_of(chat))
        else {
            return;
        };
        let read = cx.background_spawn(async move { engine.chat_reviews(&remote) });
        cx.spawn(async move |shell, cx| {
            let Ok(reviews) = read.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    if let Some(thread) = shell.thread_mut(chat) {
                        thread.review_choice = reviews.choice;
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn show_reviews(&mut self, reviews: Result<ReviewOverview, ClientError>) {
        match reviews {
            Ok(overview) => self.settings.reviewer.show(overview),
            Err(error) => {
                let problem = format!("The reviewer's settings weren't saved or read: {error}");
                self.settings.reviewer.fail(problem.into());
            }
        }
    }

    pub(super) fn handle_reviewer_change(
        &mut self,
        change: ReviewerChange,
        cx: &mut Context<Self>,
    ) {
        match change {
            ReviewerChange::OpenOrClose => self.settings.reviewer.open_or_close(),
            ReviewerChange::ShowOrHideTold => self.settings.reviewer.show_or_hide_told(),
            ReviewerChange::ChooseFile => self.choose_review_file(cx, |shell, file, cx| {
                if let Some(settings) = shell.settings.reviewer.with_file(file) {
                    shell.save_review_settings(settings, cx);
                }
            }),
            ReviewerChange::When(_)
            | ReviewerChange::After(_)
            | ReviewerChange::Rounds(_)
            | ReviewerChange::RemoveFile => {
                if let Some(settings) = self.settings.reviewer.wanted(change) {
                    self.save_review_settings(settings, cx);
                }
            }
        }
    }

    fn save_review_settings(&mut self, settings: ReviewSettings, cx: &mut Context<Self>) {
        self.update_reviews(cx, move |engine| engine.set_review_settings(&settings));
    }

    pub(super) fn choose_projects_review_file(&self, project: WorkspaceId, cx: &mut Context<Self>) {
        self.choose_review_file(cx, move |shell, file, cx| {
            shell.save_projects_review_file(project, Some(file), cx);
        });
    }

    pub(super) fn save_projects_review_file(
        &mut self,
        project: WorkspaceId,
        file: Option<RequiredText>,
        cx: &mut Context<Self>,
    ) {
        let request = SetProjectReviewFile { file };
        self.update_reviews(cx, move |engine| {
            engine.set_project_review_file(&project, &request)
        });
    }

    fn update_reviews(
        &mut self,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine) -> Result<ReviewOverview, ClientError> + Send + 'static,
    ) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let saved = cx.background_spawn(async move { ask(&engine) });
        cx.spawn(async move |shell, cx| {
            let saved = saved.await;
            shell
                .update(cx, |shell, cx| {
                    shell.show_reviews(saved);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}

fn why(error: &ClientError) -> SharedString {
    format!("Not sent: {error}").into()
}
