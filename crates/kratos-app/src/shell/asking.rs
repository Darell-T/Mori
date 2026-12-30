use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, IntoElement as _,
    SharedString, Task, Window,
};
use gpui_base::input::{InputEvent, InputState};
use kratos_protocol::{ApprovalDecision, QuestionId};

use super::{Shell, conversation::note_line};
use crate::{
    answers::{Advance, AnswerSheet, SheetPlace},
    attached, composer,
    live::{QuestionStage, Trouble},
    question_box::{BoxAct, question_box, waiting_line},
    threads::{Asked, Entry, Thread, ThreadId},
};

const UNDO_TIME: Duration = Duration::from_secs(3);

pub(super) struct QuestionBox {
    secret: Entity<InputState>,
    focus: FocusHandle,
    showing: Option<(ThreadId, Asked, usize)>,
    set_aside: HashMap<ThreadId, SharedString>,
    sending: HashMap<QuestionId, Task<()>>,
}

impl QuestionBox {
    pub(super) fn is_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let secret = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .masked(true)
                .placeholder("Type it here, it stays hidden");
            state.set_editor_style(composer::editor_style());
            state
        });
        cx.subscribe_in(
            &secret,
            window,
            |shell, secret, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        let text = secret.read(cx).unmask_value();
                        if let Some(sheet) = shell.asker_mut().and_then(Thread::asked_sheet_mut) {
                            sheet.write(&text);
                        }
                    }
                    InputEvent::PressEnter { .. } => {
                        shell.act_on_question(BoxAct::Continue, window, cx);
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                }
                cx.notify();
            },
        )
        .detach();
        Self {
            secret,
            focus: cx.focus_handle(),
            showing: None,
            set_aside: HashMap::new(),
            sending: HashMap::new(),
        }
    }
}

impl Shell {
    fn asker(&self) -> Option<&Thread> {
        [self.current(), self.chat_on_panel_screen()]
            .into_iter()
            .flatten()
            .find(|thread| {
                thread.waiting_approvals().is_none()
                    && thread
                        .asked()
                        .is_some_and(|(_, sheet)| sheet.place == SheetPlace::AtComposer)
            })
    }

    fn asker_mut(&mut self) -> Option<&mut Thread> {
        let id = self.asker()?.id;
        self.thread_mut(id)
    }

    pub(super) fn asks_at_composer(&self, thread: &Thread) -> bool {
        thread.waiting_approvals().is_some()
            || self
                .sheet_at_composer()
                .is_some_and(|(asker, ..)| asker == thread.id)
    }

    fn sheet_at_composer(&self) -> Option<(ThreadId, Asked, &AnswerSheet)> {
        let thread = self.asker()?;
        let (asked, sheet) = thread.asked()?;
        Some((thread.id, asked, sheet))
    }

    fn question_on_show(&self) -> Option<(ThreadId, Asked, usize)> {
        self.sheet_at_composer()
            .map(|(id, asked, sheet)| (id, asked, sheet.at()))
    }

    pub(super) fn settle_question_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.question_on_show();
        if wanted == self.question_box.showing {
            return;
        }
        let is_new = match (&wanted, &self.question_box.showing) {
            (Some((id, asked, _)), Some((shown_id, shown, _))) => (id, asked) != (shown_id, shown),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if is_new {
            self.set_message_aside(cx);
        }
        self.show_in_question_box(wanted, window, cx);
    }

    fn show_in_question_box(
        &mut self,
        wanted: Option<(ThreadId, Asked, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asker = wanted
            .as_ref()
            .or(self.question_box.showing.as_ref())
            .map(|(id, ..)| *id);
        let input = asker.map_or(&self.reply, |id| self.input_of(id)).clone();
        let was_typing = input.focus_handle(cx).is_focused(window)
            || self.question_box.focus.contains_focused(window, cx);
        self.question_box.showing = wanted;
        self.fill_in_own_answer(window, cx);
        self.give_back_drafts(window, cx);
        if was_typing {
            self.question_focus(cx)
                .unwrap_or_else(|| input.focus_handle(cx))
                .focus(window, cx);
        }
        if let Some(thread) = asker.and_then(|id| self.thread(id))
            && thread.transcript.is_at_end()
        {
            thread.transcript.scroll_to_bottom();
        }
    }

    fn set_message_aside(&mut self, cx: &Context<Self>) {
        let Some((id, _, sheet)) = self.sheet_at_composer() else {
            return;
        };
        let draft = self.input_of(id).read(cx).value();
        if sheet.is_answered_in_the_message_box()
            && draft != sheet.own_answer()
            && !draft.trim().is_empty()
        {
            self.question_box.set_aside.insert(id, draft);
        }
    }

    fn fill_in_own_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _, sheet)) = self.sheet_at_composer() else {
            return;
        };
        let own_answer = sheet.own_answer();
        if sheet.asks_for_a_secret() {
            self.question_box
                .secret
                .update(cx, |secret, cx| secret.set_value(own_answer, window, cx));
            return;
        }
        if sheet.is_answered_in_the_message_box()
            && self.input_of(id).read(cx).value() != own_answer
        {
            self.write_in_box(id, own_answer, window, cx);
        }
    }

    fn give_back_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_screen = [self.current(), self.chat_in_panel()]
            .into_iter()
            .flatten()
            .map(|thread| thread.id);
        let asking = self.asker().map(|thread| thread.id);
        let waiting: Vec<ThreadId> = on_screen.filter(|id| Some(*id) != asking).collect();
        for id in waiting {
            if !self.input_of(id).read(cx).value().trim().is_empty() {
                continue;
            }
            if let Some(draft) = self.question_box.set_aside.remove(&id) {
                self.write_in_box(id, draft, window, cx);
            }
        }
    }

    pub(super) fn write_own_answer(&mut self, id: ThreadId, cx: &Context<Self>) {
        let text = self.input_of(id).read(cx).value();
        let is_settled = self.question_on_show() == self.question_box.showing;
        if is_settled
            && self.takes_answer_from_message_box(id)
            && let Some(sheet) = self.asker_mut().and_then(Thread::asked_sheet_mut)
        {
            sheet.write(&text);
        }
    }

    fn takes_answer_from_message_box(&self, id: ThreadId) -> bool {
        self.sheet_at_composer()
            .is_some_and(|(asker, _, sheet)| asker == id && sheet.is_answered_in_the_message_box())
    }

    fn question_focus(&self, cx: &Context<Self>) -> Option<FocusHandle> {
        let (id, _, sheet) = self.sheet_at_composer()?;
        let has_choices = sheet.item().is_some_and(|item| !item.options.is_empty());
        Some(if has_choices {
            self.question_box.focus.clone()
        } else if sheet.asks_for_a_secret() {
            self.question_box.secret.focus_handle(cx)
        } else {
            self.input_of(id).focus_handle(cx)
        })
    }

    pub(super) fn typing_focus(&self, cx: &Context<Self>) -> FocusHandle {
        self.question_focus(cx)
            .unwrap_or_else(|| self.active_input().focus_handle(cx))
    }

    pub(super) fn answer_hint(&self, id: ThreadId) -> Option<&'static str> {
        let (_, _, sheet) = self
            .sheet_at_composer()
            .filter(|(asker, ..)| *asker == id)?;
        let has_choices = sheet.item().is_some_and(|item| !item.options.is_empty());
        sheet
            .is_answered_in_the_message_box()
            .then_some(if has_choices {
                "Or write your own answer"
            } else {
                "Write your answer"
            })
    }

    pub(super) fn question_at_composer(
        &self,
        id: ThreadId,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (_, _, sheet) = self
            .sheet_at_composer()
            .filter(|(asker, ..)| *asker == id)?;
        let act = Self::callback(cx, Self::act_on_question);
        Some(question_box(
            sheet,
            &self.question_box.secret,
            &self.question_box.focus,
            window,
            &act,
        ))
    }

    pub(super) fn hidden_question_line(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (_, sheet) = thread.open_question()?;
        let id = thread.id;
        let is_on_show = self.asker().is_some_and(|asker| asker.id == id);
        if is_on_show || thread.waiting_approvals().is_some() {
            return None;
        }
        let show = Self::action(cx, move |shell, _, cx| shell.show_question(id, cx));
        Some(
            note_line(
                waiting_line(sheet),
                "show-question",
                "Answer now",
                move |window, cx| show(window, cx),
            )
            .into_any_element(),
        )
    }

    pub(super) fn act_on_question(
        &mut self,
        act: BoxAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let BoxAct::Type(letter) = act {
            self.type_own_answer(letter, window, cx);
        } else if self.is_changing_a_decision() && matches!(act, BoxAct::Hide | BoxAct::Skip) {
            self.empty_own_answer(window, cx);
            self.close_decision();
        } else if self.answer_step(act) == Advance::Finished {
            self.empty_own_answer(window, cx);
            self.finish_question(cx);
        } else if matches!(act, BoxAct::Pick(_)) {
            let picked_in = self.question_on_show();
            self.show_in_question_box(picked_in, window, cx);
        }
        cx.notify();
    }

    fn empty_own_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.asker().map(|thread| thread.id)
            && self.takes_answer_from_message_box(id)
        {
            self.write_in_box(id, SharedString::default(), window, cx);
        }
    }

    fn type_own_answer(&mut self, letter: char, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _, sheet)) = self.sheet_at_composer() else {
            return;
        };
        if sheet.asks_for_a_secret() {
            self.question_box.secret.update(cx, |secret, cx| {
                crate::text_box::type_in(secret, window, cx);
                secret.insert(letter.to_string(), window, cx);
            });
        } else if sheet.is_answered_in_the_message_box() {
            self.input_of(id).clone().update(cx, |input, cx| {
                crate::text_box::type_in(input, window, cx);
                input.insert(letter.to_string(), window, cx);
            });
        }
    }

    fn finish_question(&mut self, cx: &mut Context<Self>) {
        if self.is_changing_a_decision() {
            self.send_changed_decision(cx);
        } else if let Some(id) = self.asker().map(|thread| thread.id) {
            self.send_answers_soon(id, cx);
        }
    }

    fn answer_step(&mut self, act: BoxAct) -> Advance {
        let Some(sheet) = self.asker_mut().and_then(Thread::asked_sheet_mut) else {
            return Advance::NeedsAnswer;
        };
        match act {
            BoxAct::Pick(option) => {
                sheet.pick(option);
                Advance::NextQuestion
            }
            BoxAct::Continue => sheet.advance(),
            BoxAct::Skip => sheet.skip(),
            BoxAct::Back => {
                sheet.back();
                Advance::NextQuestion
            }
            BoxAct::Hide => {
                sheet.place = SheetPlace::Hidden;
                Advance::NextQuestion
            }
            BoxAct::Type(_) => Advance::NeedsAnswer,
        }
    }

    fn show_question(&mut self, id: ThreadId, cx: &Context<Self>) {
        let draft = self.input_of(id).read(cx).value();
        if let Some(asker) = self.asker_mut().and_then(Thread::asked_sheet_mut) {
            asker.place = SheetPlace::Hidden;
        }
        if let Some(sheet) = self.thread_mut(id).and_then(Thread::open_sheet_mut) {
            sheet.place = SheetPlace::AtComposer;
            if sheet.is_answered_in_the_message_box() && !draft.trim().is_empty() {
                sheet.write(&draft);
            }
        }
    }

    fn is_changing_a_decision(&self) -> bool {
        self.asker()
            .and_then(Thread::asked)
            .is_some_and(|(asked, _)| matches!(asked, Asked::AboutDecision(_)))
    }

    pub(super) fn send_answers_soon(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_mut(thread_id) else {
            return;
        };
        let Some(question) = thread.open_question().map(|(id, _)| id.clone()) else {
            return;
        };
        thread.put_answer_last(&question);
        if let Some(stage) = thread.question_stage_mut(&question)
            && let QuestionStage::Asking(sheet) = stage
        {
            *stage = QuestionStage::SendingSoon(sheet.clone());
        }
        let task = cx.spawn({
            let question = question.clone();
            async move |shell, cx| {
                cx.background_executor().timer(UNDO_TIME).await;
                shell
                    .update(cx, |shell, cx| shell.send_answers(thread_id, question, cx))
                    .ok();
            }
        });
        self.question_box.sending.insert(question, task);
    }

    pub(super) fn take_back_answer(
        &mut self,
        id: ThreadId,
        question: &QuestionId,
        cx: &mut Context<Self>,
    ) {
        self.question_box.sending.remove(question);
        if let Some(stage) = self
            .thread_mut(id)
            .and_then(|thread| thread.question_stage_mut(question))
            && let QuestionStage::SendingSoon(sheet) = stage
        {
            *stage = QuestionStage::Asking(sheet.clone());
        }
        cx.notify();
    }

    fn send_answers(&mut self, id: ThreadId, question: QuestionId, cx: &mut Context<Self>) {
        self.question_box.sending.remove(&question);
        let engine = self.engine.connected().cloned();
        let Some(stage) = self
            .thread_mut(id)
            .and_then(|thread| thread.question_stage_mut(&question))
        else {
            return;
        };
        let QuestionStage::SendingSoon(sheet) = stage else {
            return;
        };
        let sheet = sheet.clone();
        *stage = if !sheet.is_answered_by_message() {
            QuestionStage::Answered(sheet.decisions())
        } else if sheet.is_all_skipped() {
            QuestionStage::Withdrawn
        } else {
            QuestionStage::AnsweredInMessage(sheet.decisions())
        };
        cx.notify();
        let Some(engine) = engine else {
            return;
        };
        cx.spawn(async move |shell, cx| {
            let answers = sheet.answers();
            let sent = cx
                .background_spawn({
                    let question = question.clone();
                    async move { engine.answer(&question, answers) }
                })
                .await;
            if let Err(error) = sent {
                shell
                    .update(cx, |shell, cx| {
                        let trouble =
                            Trouble::new("Your answer did not reach the agent", "Try again.")
                                .because(error.to_string());
                        shell.ask_again(id, &question, sheet, trouble);
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    fn ask_again(
        &mut self,
        id: ThreadId,
        question: &QuestionId,
        sheet: AnswerSheet,
        trouble: Trouble,
    ) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        if let Some(stage) = thread.question_stage_mut(question) {
            *stage = QuestionStage::Asking(sheet);
        }
        if let Some(live) = thread.running_live() {
            live.parts.push(crate::live::Part::Trouble(trouble));
        }
    }

    pub(super) fn answer_with_message(
        &mut self,
        id: ThreadId,
        text: &SharedString,
        files: &[SharedString],
        cx: &mut Context<Self>,
    ) -> bool {
        if self.answer_question_on_show(id, &attached::prompt(text, files), cx) {
            return true;
        }
        let asks_for_a_secret = self
            .sheet_at_composer()
            .is_some_and(|(asker, _, sheet)| asker == id && sheet.asks_for_a_secret());
        if asks_for_a_secret {
            return false;
        }
        let Some(sheet) = self.thread_mut(id).and_then(Thread::open_sheet_mut) else {
            return false;
        };
        if sheet.is_answered_by_message() {
            self.close_unanswered(id, cx);
            return false;
        }
        sheet.answer_all_with(&attached::prompt(text, files));
        self.send_answers_soon(id, cx);
        true
    }

    fn answer_question_on_show(
        &mut self,
        id: ThreadId,
        answer: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.takes_answer_from_message_box(id) {
            return false;
        }
        let Some(sheet) = self.asker_mut().and_then(Thread::asked_sheet_mut) else {
            return false;
        };
        sheet.write(answer);
        if sheet.advance() == Advance::Finished {
            self.finish_question(cx);
        }
        cx.notify();
        true
    }

    pub(super) fn close_replaced_questions(&self, id: ThreadId, cx: &mut Context<Self>) {
        let (Some(engine), Some(thread)) = (self.engine.connected().cloned(), self.thread(id))
        else {
            return;
        };
        let replaced: Vec<QuestionId> = thread.replaced_questions().cloned().collect();
        cx.background_spawn(async move {
            for question in replaced {
                if let Err(error) = engine.answer(&question, BTreeMap::new()) {
                    eprintln!("kratos: an older question stays open: {error}");
                }
            }
        })
        .detach();
    }

    fn close_unanswered(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let Some(question) = thread.open_question().map(|(id, _)| id.clone()) else {
            return;
        };
        if let Some(stage) = thread.question_stage_mut(&question)
            && let QuestionStage::Asking(sheet) = stage
        {
            sheet.skip_all();
            *stage = QuestionStage::SendingSoon(sheet.clone());
        }
        self.send_answers(id, question, cx);
    }

    pub(super) fn deny_with_note(
        &mut self,
        id: ThreadId,
        entry_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let request = match thread.entries.get(entry_index) {
            Some(Entry::Agent(turn)) => turn.live_request(),
            Some(Entry::You { .. } | Entry::TookOver(_)) | None => None,
        };
        let (Some(engine), Some(approval), Some(remote)) = (
            self.engine.connected().cloned(),
            request,
            thread.remote().cloned(),
        ) else {
            return;
        };
        let note = if self.current().is_some_and(|thread| thread.id == id) {
            self.take_message(window, cx)
        } else {
            self.take_side_chat_text(window, cx)
        };
        cx.background_spawn(async move {
            if let Err(error) = engine.decide(&approval, ApprovalDecision::Decline) {
                eprintln!("kratos: the answer did not reach the engine: {error}");
                return;
            }
            if let Some((text, files)) = note
                && let Err(error) = engine.steer(&remote, &attached::prompt(&text, &files))
            {
                eprintln!("kratos: the message waits for the next turn: {error}");
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use kratos_api_client::Followed;
    use kratos_protocol::{Question, ThreadEventBody, TurnId};

    use super::*;
    use crate::threads::Place;
    use crate::{
        agent::Turn,
        answers::sample_item,
        approval_box::sample_command,
        engine::fake::FakeEngine,
        live::{Part, sample_event},
        shell::long_thread::{open_threads, scroll_at, settle},
        side_panel::PanelTab,
        title_bar::Waiting,
    };

    fn two_questions() -> Followed {
        crate::live::sample_event(ThreadEventBody::QuestionAsked {
            question: Question {
                id: QuestionId::new("q-1".into()),
                turn_id: TurnId::new("turn".into()),
                items: vec![
                    sample_item("pair", "Which pair?", &["Files", "Plan"]),
                    sample_item("close", "When you close?", &["Ask first", "Save"]),
                ],
                blocking: true,
                asked_in: kratos_protocol::AskedIn::Request,
            },
        })
    }

    fn start_turn(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(0).expect("the first thread");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.entries.push(Entry::Agent(Turn::live()));
            cx.notify();
        });
    }

    fn ask(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        start_turn(shell, cx);
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![two_questions()], cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn connect(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> FakeEngine {
        cx.executor().allow_parking();
        let fake = FakeEngine::start();
        shell.update(cx, |shell, _| {
            shell.engine.connect(fake.engine());
        });
        fake
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let button = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn is_waiting(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| {
            shell.thread(0).is_some_and(Thread::needs_you)
        })
    }

    #[gpui::test]
    fn a_question_shows_its_choices_above_the_composer(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        assert!(cx.debug_bounds("question-box").is_none());
        ask(&shell, cx);
        for part in ["question-box", "choice-0", "choice-1", "question-skip"] {
            assert!(cx.debug_bounds(part).is_some(), "{part} is drawn");
        }
        assert!(is_waiting(&shell, cx));
        click("question-hide", cx);
        assert!(cx.debug_bounds("question-box").is_none());
        click("show-question", cx);
        assert!(cx.debug_bounds("question-box").is_some());
    }

    #[gpui::test]
    fn an_open_checklist_stays_closed_after_a_question_covers_it(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        start_turn(&shell, cx);
        shell.update(cx, |shell, cx| {
            let turn = shell.threads[0].last_turn().expect("the agent works");
            turn.live
                .apply(Followed::Live(kratos_protocol::LiveUpdate::Todos {
                    turn_id: TurnId::new("turn".into()),
                    todos: vec![kratos_protocol::Todo {
                        text: "Run the tests".into(),
                        status: kratos_protocol::TodoStatus::InProgress,
                    }],
                }));
            cx.notify();
        });
        cx.run_until_parked();
        click("live-todo-count", cx);
        assert!(cx.debug_bounds("checklist").is_some());
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![two_questions()], cx);
            cx.notify();
        });
        cx.run_until_parked();
        click("question-hide", cx);
        assert!(cx.debug_bounds("live-todo-count").is_some());
        assert!(cx.debug_bounds("checklist").is_none());
    }

    #[gpui::test]
    fn a_working_agent_can_be_stopped_while_its_question_is_open(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        start_turn(&shell, cx);
        hear(&shell, question_in_a_reply("q-1"), cx);
        assert!(cx.debug_bounds("question-box").is_some());
        click("stop", cx);
        assert_eq!(fake.sent_to("/api/threads/t/stop").len(), 1);
        assert!(
            !shell.read_with(cx, |shell, _| shell.thread(0).is_some_and(Thread::is_busy)),
            "the turn stopped"
        );
    }

    #[gpui::test]
    fn there_is_no_stop_beside_a_question_once_the_agent_is_done(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        asked_in_a_reply(&shell, cx);
        assert!(cx.debug_bounds("question-box").is_some());
        assert!(cx.debug_bounds("stop").is_none());
    }

    #[gpui::test]
    fn the_waiting_count_counts_threads_that_need_you(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2, 2]);
        assert!(cx.debug_bounds("waiting").is_none(), "nothing waits yet");
        shell.update(cx, |shell, cx| {
            for id in [0, 2] {
                let thread = shell.thread_mut(id).expect("the thread");
                thread.entries.push(Entry::Agent(Turn::live()));
                shell.apply_live_events(id, vec![two_questions()], cx);
            }
            cx.notify();
        });
        cx.run_until_parked();
        let waiting = |cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                match shell.title_bar_props(window, cx).waiting {
                    Waiting::Nothing => 0,
                    Waiting::Threads { count, .. } => count,
                }
            })
        };
        assert_eq!(waiting(cx), 0, "the open sidebar already says it");
        shell.update(cx, Shell::toggle_sidebar);
        assert_eq!(waiting(cx), 1, "thread 0 asks right in front of you");
        shell.update(cx, |shell, _| {
            shell.show_tab(PanelTab::Files);
            shell.panes.dock.toggle_panel_full();
        });
        assert_eq!(waiting(cx), 2, "the panel covers the chat");
        shell.update(cx, |shell, _| shell.toggle_panel());
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Home, window, cx);
        });
        assert_eq!(waiting(cx), 2, "both wait where you cannot see them");
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(0), window, cx);
        });
        cx.run_until_parked();
        for next in [2, 0, 2] {
            click("waiting", cx);
            assert_eq!(
                shell.read_with(cx, |shell, _| shell.place()),
                Place::Thread(next)
            );
        }
    }

    #[gpui::test]
    fn number_keys_pick_and_enter_sends(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.reply.focus_handle(cx).focus(window, cx);
        });
        ask(&shell, cx);
        cx.simulate_keystrokes("2 enter");
        assert!(is_waiting(&shell, cx), "the second question is next");
        cx.simulate_keystrokes("1 enter");
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(
            fake.sent_to("/api/questions/q-1"),
            [r#"{"answers":{"close":["Ask first"],"pair":["Plan"]}}"#]
        );
    }

    #[gpui::test]
    fn an_answer_can_be_undone_for_3_seconds(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        ask(&shell, cx);
        for name in [
            "choice-0",
            "question-continue",
            "choice-1",
            "question-continue",
        ] {
            click(name, cx);
        }
        assert!(cx.debug_bounds("question-box").is_none());
        cx.executor().advance_clock(UNDO_TIME / 2);
        click("undo-answer", cx);
        assert!(cx.debug_bounds("question-box").is_some());
        cx.executor().advance_clock(UNDO_TIME * 2);
        cx.run_until_parked();
        assert!(fake.sent_to("/api/questions/q-1").is_empty());
        assert!(is_waiting(&shell, cx));

        click("question-continue", cx);
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(fake.sent_to("/api/questions/q-1").len(), 1);
        assert!(cx.debug_bounds("undo-answer").is_none());
    }

    #[gpui::test]
    fn a_sent_answer_folds_into_one_line_in_the_chat(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        ask(&shell, cx);
        click("choice-0", cx);
        click("question-continue", cx);
        click("question-skip", cx);
        let line = cx.debug_bounds("decided").expect("one line is left");
        assert!(line.size.height <= gpui::px(30.));
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the thread");
            assert!(!thread.needs_you());
            let Some(Entry::Agent(turn)) = thread.entries.last() else {
                panic!("the turn is last");
            };
            let [
                Part::Questions {
                    stage: QuestionStage::SendingSoon(sheet),
                    ..
                },
            ] = turn.live.parts.as_slice()
            else {
                panic!("{:?}", turn.live.parts);
            };
            let labels: Vec<_> = sheet
                .decisions()
                .iter()
                .map(|decision| decision.answer.label())
                .collect();
            assert_eq!(labels, ["Files", "Skipped"]);
        });
    }

    #[gpui::test]
    fn a_decision_sits_after_the_message_that_says_it_was_asked(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        start_turn(&shell, cx);
        hear(&shell, question_in_a_reply("q-1"), cx);
        let said = sample_event(ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new("turn".into()),
            item: kratos_protocol::AgentItem::Message {
                id: "m".into(),
                text: "I asked two questions.".into(),
            },
            reason: None,
        });
        hear(&shell, said, cx);
        for name in [
            "choice-0",
            "question-continue",
            "choice-1",
            "question-continue",
        ] {
            click(name, cx);
        }
        assert!(cx.debug_bounds("decided").is_some());
        let parts = parts(&shell, cx);
        assert!(
            matches!(
                parts.as_slice(),
                [Part::Reply { .. }, Part::Questions { .. }]
            ),
            "{parts:?}"
        );
    }

    #[gpui::test]
    fn skip_stays_in_place_from_one_question_to_the_next(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        ask(&shell, cx);
        let first = cx.debug_bounds("question-skip").expect("Skip");
        click("question-skip", cx);
        assert_eq!(cx.debug_bounds("question-skip"), Some(first));
    }

    #[gpui::test]
    fn a_question_that_arrives_while_you_type_waits_behind_your_message(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            shell.reply.update(cx, |reply, cx| {
                crate::text_box::type_in(reply, window, cx);
                reply.insert("Use the plan", window, cx);
            });
        });
        cx.run_until_parked();
        ask(&shell, cx);
        assert!(cx.debug_bounds("question-box").is_none());
        assert!(cx.debug_bounds("show-question").is_some());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("decided").is_some(), "the message answers");
        assert!(!is_waiting(&shell, cx));
    }

    #[gpui::test]
    fn a_long_change_scrolls_inside_its_box_and_the_chat_stays(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [6]);
        start_turn(&shell, cx);
        let mut approval = sample_command("");
        approval.request = kratos_protocol::ApprovalRequest::FileChanges {
            changes: vec![kratos_protocol::FileChange {
                path: "long.rs".into(),
                kind: kratos_protocol::FileChangeKind::Add,
                diff: kratos_protocol::CappedText::new(&"line\n".repeat(80), 10_000),
            }],
            reason: None,
        };
        shell.update(cx, |shell, cx| {
            let turn = shell.thread_mut(0).and_then(Thread::last_turn);
            turn.expect("the running turn").live.parts.push(Part::Ask {
                approval,
                decided: None,
            });
            shell.show_newest();
            cx.notify();
        });
        settle(cx);
        let tops = |cx: &mut VisualTestContext| {
            ["approval-file-0", "approval-body"].map(|name| {
                cx.debug_bounds(name)
                    .unwrap_or_else(|| panic!("{name} is drawn"))
                    .top()
            })
        };
        let [file, body] = tops(cx);
        let over_body = cx
            .debug_bounds("approval-body")
            .expect("the change")
            .center();
        scroll_at(over_body, -120., cx);
        settle(cx);
        let [file_after, body_after] = tops(cx);
        assert_eq!(body_after, body, "the chat stays");
        assert!(
            file_after < file - gpui::px(60.),
            "{file:?} to {file_after:?}"
        );
    }

    #[gpui::test]
    fn deny_with_a_note_sends_the_note_to_the_agent(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        start_turn(&shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            let turn = shell.thread_mut(0).and_then(Thread::last_turn);
            turn.expect("the running turn").live.parts.push(Part::Ask {
                approval: sample_command("rm -rf target"),
                decided: None,
            });
            shell.reply.update(cx, |reply, cx| {
                reply.insert("Keep the build", window, cx);
            });
            shell.show_newest();
            cx.notify();
        });
        cx.run_until_parked();
        click("approval-deny", cx);
        assert_eq!(
            fake.sent_to("/api/approvals/a1"),
            [r#"{"decision":"decline"}"#]
        );
        assert_eq!(
            fake.sent_to("/api/threads/t/messages"),
            [r#"{"input":[{"type":"text","text":"Keep the build"}]}"#]
        );
        assert_eq!(fake.sent_to("/api/threads/t/messages/m-1/steer").len(), 1);
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.reply.read(cx).value(), "");
        });
    }

    fn ask_to_run(shell: &Entity<Shell>, commands: &[&str], cx: &mut VisualTestContext) {
        start_turn(shell, cx);
        for (index, command) in commands.iter().enumerate() {
            let mut approval = sample_command(command);
            approval.id = kratos_protocol::ApprovalId::new(format!("a{}", index + 1));
            hear(
                shell,
                sample_event(ThreadEventBody::ApprovalRequested { approval }),
                cx,
            );
        }
        settle(cx);
    }

    fn type_message(shell: &Entity<Shell>, text: &str, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| {
            shell.reply.update(cx, |reply, cx| {
                crate::text_box::type_in(reply, window, cx);
                reply.insert(text.to_owned(), window, cx);
            });
        });
        cx.run_until_parked();
    }

    fn message(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        shell.read_with(cx, |shell, cx| shell.reply.read(cx).value().to_string())
    }

    fn asks_for(items: Vec<kratos_protocol::QuestionItem>) -> Followed {
        let Followed::Event(mut asked) = two_questions() else {
            panic!("the question is an event");
        };
        if let ThreadEventBody::QuestionAsked { question } = &mut asked.event {
            question.items = items;
        }
        Followed::Event(asked)
    }

    #[gpui::test]
    fn an_approval_waits_between_the_chat_and_the_message_box(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [6]);
        ask_to_run(&shell, &["cargo test"], cx);
        let waiting = cx.debug_bounds("approval-box").expect("the approval");
        let field = cx.debug_bounds("message-text").expect("the message box");
        let last = cx.debug_bounds("entry-5").expect("the end of the chat");
        assert!(last.bottom() <= waiting.top(), "{last:?} {waiting:?}");
        assert!(
            cx.debug_bounds("live-line").is_none(),
            "the approval takes the live line's place"
        );
        assert!(waiting.bottom() <= field.top(), "{waiting:?} {field:?}");
        scroll_at(gpui::point(field.center().x, last.top()), 400., cx);
        settle(cx);
        assert_eq!(
            cx.debug_bounds("approval-box"),
            Some(waiting),
            "reading back does not move it"
        );
    }

    #[gpui::test]
    fn the_live_line_floats_above_the_message_box_until_the_turn_ends(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.threads[0].entries.push(Entry::Agent(Turn::live()));
            cx.notify();
        });
        settle(cx);
        crate::motion::let_a_beat_pass(cx);
        let line = cx.debug_bounds("live-line").expect("the agent works");
        let entry = cx.debug_bounds("entry-1").expect("the previous message");
        let reply = cx.debug_bounds("reply-box").expect("the reply box");
        assert!(
            line.top() >= entry.bottom() && line.bottom() <= reply.top(),
            "{line:?} {entry:?} {reply:?}"
        );
        shell.update(cx, |shell, cx| {
            let turn = shell.threads[0].last_turn().expect("a turn");
            turn.live.end = Some(crate::live::End::Done);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("live-line").is_none());
    }

    #[gpui::test]
    fn an_approval_folds_to_one_line_and_opens_again(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [6]);
        ask_to_run(&shell, &["cargo test"], cx);
        click("approval-fold", cx);
        assert!(cx.debug_bounds("approval-allow").is_none());
        let folded = cx.debug_bounds("approval-box").expect("one line is left");
        assert!(folded.size.height < gpui::px(40.), "{folded:?}");
        click("approval-fold", cx);
        assert!(cx.debug_bounds("approval-allow").is_some());
    }

    #[gpui::test]
    fn approvals_are_answered_one_after_the_other(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        ask_to_run(&shell, &["cargo test", "cargo doc"], cx);
        click("approval-allow", cx);
        hear(
            &shell,
            sample_event(ThreadEventBody::ApprovalDecided {
                approval_id: kratos_protocol::ApprovalId::new("a1".into()),
                decision: ApprovalDecision::Accept,
            }),
            cx,
        );
        click("approval-deny", cx);
        assert_eq!(
            fake.sent_to("/api/approvals/a1"),
            [r#"{"decision":"accept"}"#]
        );
        assert_eq!(
            fake.sent_to("/api/approvals/a2"),
            [r#"{"decision":"decline"}"#]
        );
    }

    #[gpui::test]
    fn a_message_denies_what_waits_and_redirects_the_agent(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        ask_to_run(&shell, &["rm -rf target"], cx);
        type_message(&shell, "", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            fake.sent_to("/api/approvals/a1").is_empty(),
            "an empty message decides nothing"
        );
        type_message(&shell, "Keep the build", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            fake.sent_to("/api/approvals/a1"),
            [r#"{"decision":"decline"}"#]
        );
        assert_eq!(
            fake.sent_to("/api/threads/t/messages"),
            [r#"{"input":[{"type":"text","text":"Keep the build"}]}"#]
        );
        assert_eq!(message(&shell, cx), "");
    }

    #[gpui::test]
    fn a_question_waits_until_the_approval_before_it_is_answered(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        type_message(&shell, "", cx);
        ask(&shell, cx);
        let approval = sample_command("cargo test");
        hear(
            &shell,
            sample_event(ThreadEventBody::ApprovalRequested { approval }),
            cx,
        );
        assert!(cx.debug_bounds("approval-box").is_some());
        assert!(cx.debug_bounds("question-box").is_none());
        assert!(cx.debug_bounds("show-question").is_none());
        cx.simulate_keystrokes("n o");
        assert_eq!(message(&shell, cx), "no", "typing is about the approval");
        hear(
            &shell,
            sample_event(ThreadEventBody::ApprovalDecided {
                approval_id: kratos_protocol::ApprovalId::new("a1".into()),
                decision: ApprovalDecision::Accept,
            }),
            cx,
        );
        assert!(cx.debug_bounds("question-box").is_some());
    }

    #[gpui::test]
    fn your_own_answer_is_typed_in_the_message_box(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        type_message(&shell, "", cx);
        ask(&shell, cx);
        let question = cx.debug_bounds("question-box").expect("the question");
        let field = cx.debug_bounds("message-text").expect("the message box");
        assert!(question.bottom() <= field.top());
        cx.simulate_keystrokes("b o t h");
        assert_eq!(
            message(&shell, cx),
            "both",
            "typing goes to the message box"
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(is_waiting(&shell, cx), "the second question is next");
        assert_eq!(message(&shell, cx), "");
        cx.simulate_keystrokes("2 enter");
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(
            fake.sent_to("/api/questions/q-1"),
            [r#"{"answers":{"close":["Save"],"pair":["both"]}}"#]
        );
    }

    #[gpui::test]
    fn going_back_shows_the_answer_you_wrote(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        ask(&shell, cx);
        type_message(&shell, "both", cx);
        click("question-continue", cx);
        assert_eq!(message(&shell, cx), "");
        click("question-back", cx);
        assert_eq!(message(&shell, cx), "both");
        click("choice-0", cx);
        assert_eq!(message(&shell, cx), "", "a choice takes its place");
        for name in ["question-continue", "choice-0", "question-continue"] {
            click(name, cx);
        }
        assert!(!is_waiting(&shell, cx));
        assert_eq!(message(&shell, cx), "", "the dropped answer stays gone");
    }

    #[gpui::test]
    fn a_message_you_started_comes_back_after_the_question(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        ask(&shell, cx);
        for name in ["choice-0", "question-continue"] {
            click(name, cx);
        }
        type_message(&shell, "neither", cx);
        click("question-continue", cx);
        assert_eq!(message(&shell, cx), "");
        type_message(&shell, "Also fix the docs", cx);
        click("undo-answer", cx);
        assert_eq!(message(&shell, cx), "neither");
        click("question-continue", cx);
        assert_eq!(message(&shell, cx), "Also fix the docs");
    }

    #[gpui::test]
    fn picking_a_choice_keeps_the_message_you_started(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        ask(&shell, cx);
        for name in ["choice-0", "question-continue"] {
            click(name, cx);
        }
        type_message(&shell, "neither", cx);
        click("question-continue", cx);
        type_message(&shell, "Also fix the docs", cx);
        click("undo-answer", cx);
        assert_eq!(message(&shell, cx), "neither");
        click("choice-0", cx);
        assert_eq!(message(&shell, cx), "");
        click("question-continue", cx);
        assert_eq!(message(&shell, cx), "Also fix the docs");
    }

    #[gpui::test]
    fn a_secret_has_its_own_hidden_field(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        type_message(&shell, "", cx);
        start_turn(&shell, cx);
        let mut secret = sample_item("key", "Which key?", &[]);
        secret.secret = true;
        hear(&shell, asks_for(vec![secret]), cx);
        assert!(cx.debug_bounds("question-secret").is_some());
        cx.simulate_keystrokes("h u s h");
        assert_eq!(message(&shell, cx), "", "it never shows in the message box");
        type_message(&shell, "Why do you need it?", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(is_waiting(&shell, cx), "a message is not the secret");
        click("question-continue", cx);
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(
            fake.sent_to("/api/questions/q-1"),
            [r#"{"answers":{"key":["hush"]}}"#]
        );
    }

    #[gpui::test]
    fn an_error_is_one_pill_and_its_button_shows_what_the_agent_said(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        start_turn(&shell, cx);
        hear(
            &shell,
            sample_event(ThreadEventBody::ProviderError {
                turn_id: TurnId::new("turn".into()),
                message: "The model is overloaded".into(),
                will_retry: false,
            }),
            cx,
        );
        settle(cx);
        let pill = cx.debug_bounds("trouble").expect("the pill");
        let title = cx.debug_bounds("trouble-title").expect("the title");
        let advice = cx.debug_bounds("trouble-line").expect("the advice");
        assert_eq!(title.top(), advice.top());
        assert!(title.left() >= pill.left() && advice.right() <= pill.right());
        assert!(cx.debug_bounds("trouble-said").is_none());
        click("trouble-details", cx);
        let said = cx.debug_bounds("trouble-said").expect("the agent's words");
        assert!(said.top() >= pill.bottom());
        click("trouble-details", cx);
        assert!(cx.debug_bounds("trouble-said").is_none());
    }

    #[gpui::test]
    fn the_message_box_and_its_controls_are_one_shape(cx: &mut TestAppContext) {
        let (_, cx) = open_threads(cx, [2]);
        settle(cx);
        let field = cx.debug_bounds("reply-field").expect("the message box");
        let tray = cx.debug_bounds("reply-tray").expect("its controls");
        let gap = tray.top() - field.bottom();
        assert!(gap.abs() <= gpui::px(1.), "{field:?} {tray:?}");
    }

    fn asked_in_a_reply(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        start_turn(shell, cx);
        let Followed::Event(mut asked) = two_questions() else {
            panic!("the question is an event");
        };
        if let ThreadEventBody::QuestionAsked { question } = &mut asked.event {
            question.asked_in = kratos_protocol::AskedIn::Reply {
                item_id: "reply".into(),
            };
        }
        let copy = Followed::Live(kratos_protocol::LiveUpdate::ReplyDelta {
            turn_id: TurnId::new("turn".into()),
            item_id: "reply".into(),
            delta: "Which pair?".into(),
        });
        let ended = crate::live::sample_event(ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome: kratos_protocol::TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
            thought_ms: 0,
        });
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![copy, Followed::Event(asked), ended], cx);
            shell.show_newest();
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn question_in_a_reply(id: &str) -> Followed {
        let Followed::Event(mut asked) = two_questions() else {
            panic!("the question is an event");
        };
        if let ThreadEventBody::QuestionAsked { question } = &mut asked.event {
            question.id = QuestionId::new(id.into());
            question.blocking = false;
            question.asked_in = kratos_protocol::AskedIn::Reply {
                item_id: format!("reply-{id}"),
            };
        }
        Followed::Event(asked)
    }

    fn hear(shell: &Entity<Shell>, happens: Followed, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(0, vec![happens], cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn open_question(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |shell, _| {
            let (id, _) = shell.thread(0)?.open_question()?;
            Some(id.as_str().to_owned())
        })
    }

    #[gpui::test]
    fn newer_questions_in_the_same_turn_replace_the_ones_you_did_not_touch(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        start_turn(&shell, cx);
        hear(&shell, question_in_a_reply("q-1"), cx);
        hear(&shell, question_in_a_reply("q-2"), cx);
        assert_eq!(open_question(&shell, cx).as_deref(), Some("q-2"));
        assert_eq!(fake.sent_to("/api/questions/q-1"), [r#"{"answers":{}}"#]);
        hear(
            &shell,
            sample_event(ThreadEventBody::QuestionClosed {
                question_id: QuestionId::new("q-1".into()),
                reason: "The question was skipped".into(),
            }),
            cx,
        );
        assert!(
            matches!(parts(&shell, cx).as_slice(), [Part::Questions { id, .. }] if id.as_str() == "q-2"),
            "the older questions leave the chat"
        );
    }

    #[gpui::test]
    fn questions_you_started_to_answer_stay_when_newer_ones_arrive(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        start_turn(&shell, cx);
        hear(&shell, question_in_a_reply("q-1"), cx);
        click("choice-1", cx);
        hear(&shell, question_in_a_reply("q-2"), cx);
        assert_eq!(open_question(&shell, cx).as_deref(), Some("q-1"));
        assert!(fake.sent_to("/api/questions/q-1").is_empty());
    }

    fn parts(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Part> {
        shell.update(cx, |shell, _| {
            let turn = shell.thread_mut(0).and_then(Thread::last_turn);
            turn.expect("the turn").live.parts.clone()
        })
    }

    #[gpui::test]
    fn a_question_in_a_reply_stays_open_after_the_turn_ends(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        asked_in_a_reply(&shell, cx);
        assert!(cx.debug_bounds("question-box").is_some());
        assert!(is_waiting(&shell, cx));
        assert!(
            !shell.read_with(cx, |shell, _| shell.thread(0).is_some_and(Thread::is_busy)),
            "the agent is not working"
        );
        assert!(
            matches!(parts(&shell, cx).as_slice(), [Part::Questions { .. }]),
            "the plain copy is hidden"
        );
        for name in [
            "choice-0",
            "question-continue",
            "choice-1",
            "question-continue",
        ] {
            click(name, cx);
        }
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(
            fake.sent_to("/api/questions/q-1"),
            [r#"{"answers":{"close":["Save"],"pair":["Files"]}}"#]
        );
        assert!(cx.debug_bounds("question-box").is_none());
        assert!(
            cx.debug_bounds("decided").is_none(),
            "the sent message says it"
        );
    }

    #[gpui::test]
    fn skipping_a_question_in_a_reply_answers_nothing(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        asked_in_a_reply(&shell, cx);
        click("question-skip", cx);
        click("question-skip", cx);
        cx.executor().advance_clock(UNDO_TIME);
        cx.run_until_parked();
        assert_eq!(fake.sent_to("/api/questions/q-1"), [r#"{"answers":{}}"#]);
        assert!(!is_waiting(&shell, cx));
    }

    #[gpui::test]
    fn your_own_message_is_sent_as_a_message_and_closes_the_question(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let fake = connect(&shell, cx);
        asked_in_a_reply(&shell, cx);
        click("question-hide", cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.reply.update(cx, |reply, cx| {
                crate::text_box::type_in(reply, window, cx);
                reply.insert("Use a file", window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!is_waiting(&shell, cx));
        assert_eq!(fake.sent_to("/api/questions/q-1"), [r#"{"answers":{}}"#]);
        assert!(shell.read_with(cx, |shell, _| {
            shell.thread(0).is_some_and(|thread| {
                thread.entries.iter().any(
                    |entry| matches!(entry, Entry::You { text, .. } if text.as_ref() == "Use a file"),
                )
            })
        }));
    }

    fn frames_asked_for(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| window.simulate_next_frame(cx))
    }

    fn comes_to_rest(cx: &mut VisualTestContext) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(3) {
            let is_moving = cx.update(|_, cx| crate::motion::is_beating(cx));
            if frames_asked_for(cx) == 0 && !is_moving {
                return true;
            }
            crate::motion::advance(crate::motion::EACH_BEAT);
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    #[gpui::test]
    fn the_app_draws_nothing_new_while_it_waits_for_you(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        settle(cx);
        assert!(comes_to_rest(cx), "nothing happens in either chat");

        start_turn(&shell, cx);
        cx.run_until_parked();
        assert!(!comes_to_rest(cx), "an agent at work keeps its icon moving");

        shell.update(cx, |shell, cx| {
            let approval = ThreadEventBody::ApprovalRequested {
                approval: sample_command("cargo test"),
            };
            shell.apply_live_events(0, vec![sample_event(approval)], cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(is_waiting(&shell, cx));
        assert!(comes_to_rest(cx), "only you can do the next thing");
    }
}
