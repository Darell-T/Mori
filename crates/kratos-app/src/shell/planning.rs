use gpui::{AnyElement, Context, IntoElement as _, ScrollHandle, Window};
use kratos_api_client::Followed;

use super::{Shell, panes::Following};
use crate::{
    answers::AnswerSheet,
    live,
    plan::{self, PlanWork},
    plan_tab::{self, PlanAct, plan_tab},
    threads::{DecisionChange, Place, ThreadId},
};

impl Shell {
    pub(super) fn follow_plan(&mut self, id: ThreadId, batch: &[Followed]) {
        let is_following = self.place() == Place::Thread(id) && self.panes.panel.follows_agent();
        if is_following && batch.iter().any(live::finishes_a_plan) {
            self.panes.following = Following::Plan;
        }
    }

    pub(super) fn plan_view(
        &self,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let thread = self.current()?;
        let on_action = Self::callback2(cx, |shell, entry, action, window, cx| {
            if let Some(thread) = shell.current() {
                shell.act_in_thread(thread.id, (entry, action), window, cx);
            }
        });
        let scope = self.scope_of(thread, &on_action);
        let contents = plan_tab::Contents {
            plan: thread.plan()?,
            work: thread.plan_work()?,
            decisions: &thread.decisions(),
            scroll,
            room_below: self.room_for_reply(),
        };
        let act = Self::callback(cx, Self::act_on_plan);
        Some(plan_tab(&contents, &scope, &act).into_any_element())
    }

    fn act_on_plan(&mut self, act: PlanAct, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            PlanAct::Approve => self.build_plan(cx),
            PlanAct::Revise => self.revise_plan(window, cx),
            PlanAct::ChangeDecision(index) => self.open_decision(index, window, cx),
        }
        cx.notify();
    }

    fn build_plan(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        if !matches!(
            thread.plan_work(),
            Some(PlanWork::WaitsForYou | PlanWork::BuildFailed)
        ) {
            return;
        }
        let id = thread.id;
        thread.defaults.plan = false;
        thread.decision_change = DecisionChange::Closed;
        self.send_to_thread(id, plan::BUILD.into(), Vec::new(), cx);
        self.show_newest();
    }

    fn revise_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_plan(true, cx);
        self.reply
            .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
    }

    fn open_decision(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        let Some(decision) = thread.decisions().into_iter().nth(index) else {
            return;
        };
        thread.decision_change = DecisionChange::Open {
            sheet: AnswerSheet::reopen(&decision),
            decision,
        };
        self.reply
            .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
    }

    pub(super) fn close_decision(&mut self) {
        if let Some(thread) = self.current_mut() {
            thread.decision_change = DecisionChange::Closed;
        }
    }

    pub(super) fn send_changed_decision(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        let DecisionChange::Open { decision, sheet } = std::mem::take(&mut thread.decision_change)
        else {
            return;
        };
        let Some(changed) = sheet.decisions().into_iter().next() else {
            return;
        };
        if changed.answer == decision.answer {
            return;
        }
        thread.defaults.plan = true;
        let id = thread.id;
        let message = plan::change_message(&decision.item.question, &changed.answer.label());
        self.send_to_thread(id, message.into(), Vec::new(), cx);
        self.show_newest();
    }
}

#[cfg(test)]
mod tests {
    use crate::side_panel::PanelTab;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::{
        AgentItem, MessageId, MessageInput, MessageOrigin, Question, QuestionId, RequiredText,
        ThreadEventBody, ThreadSettings, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    };

    use super::*;
    use crate::{
        access::Access,
        answers::sample_item,
        engine::fake::FakeEngine,
        live::sample_event,
        shell::long_thread::{open_threads, settle},
        threads::Thread,
    };

    const PLAN: &str = "# Smaller panes\n\n1. Split the pane\n2. Move the header";

    fn turn_id() -> TurnId {
        TurnId::new("turn".into())
    }

    fn hear(shell: &Entity<Shell>, bodies: Vec<ThreadEventBody>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let batch = bodies.into_iter().map(sample_event).collect();
            shell.apply_live_events(0, batch, cx);
            cx.notify();
        });
        settle(cx);
    }

    fn started() -> ThreadEventBody {
        ThreadEventBody::TurnStarted {
            turn_id: turn_id(),
            origin: TurnOrigin::Messages,
        }
    }

    fn planned() -> Vec<ThreadEventBody> {
        vec![
            ThreadEventBody::ItemCompleted {
                turn_id: turn_id(),
                item: AgentItem::Plan {
                    id: "plan-1".into(),
                    text: PLAN.into(),
                },
                reason: None,
            },
            ThreadEventBody::TurnCompleted {
                turn_id: turn_id(),
                outcome: TurnOutcome::Completed,
                changes: TurnChanges::default(),
                context: None,
                thought_ms: 0,
            },
        ]
    }

    fn asked_and_answered() -> Vec<ThreadEventBody> {
        let question_id = QuestionId::new("q-1".into());
        vec![
            ThreadEventBody::QuestionAsked {
                question: Question {
                    id: question_id.clone(),
                    turn_id: turn_id(),
                    items: vec![sample_item("pair", "Which pair?", &["Files", "Changes"])],
                    blocking: true,
                    asked_in: kratos_protocol::AskedIn::Request,
                },
            },
            ThreadEventBody::QuestionAnswered { question_id },
        ]
    }

    fn planning(
        before_the_plan: Vec<ThreadEventBody>,
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let (shell, cx) = open_threads(cx, [2]);
        let fake = FakeEngine::start();
        shell.update(cx, |shell, _| {
            shell.engine.connect(fake.engine());
            let thread = shell.thread_mut(0).expect("the thread");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.defaults.access = Access::Ask;
            thread.defaults.plan = true;
        });
        let mut history = vec![started()];
        history.extend(before_the_plan);
        history.extend(planned());
        hear(&shell, history, cx);
        (shell, fake, cx)
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let button = cx.debug_bounds(name).expect(name);
        cx.simulate_click(button.center(), Modifiers::none());
        settle(cx);
    }

    fn sent(fake: &FakeEngine) -> String {
        for _ in 0..200 {
            if let Some(body) = fake.sent_to("/api/threads/t/messages").first() {
                return body.clone();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no message reached the engine");
    }

    fn work(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<PlanWork> {
        shell.read_with(cx, |shell, _| {
            shell.thread(0).and_then(|thread| thread.plan_work())
        })
    }

    #[gpui::test]
    fn an_on_demand_tab_appears_only_once_used(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            shell.show_tab(PanelTab::Follow);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-plan").is_none(), "no plan yet");
        let mut history = vec![started()];
        history.extend(planned());
        hear(&shell, history, cx);
        assert!(
            cx.debug_bounds("panel-plan").is_none(),
            "Follow leaves Plan closed"
        );
        assert!(
            cx.debug_bounds("plan-tab").is_some(),
            "Follow shows the new plan"
        );
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Plan);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-plan").is_some());
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-plan").is_none());
        assert!(cx.debug_bounds("plan-tab").is_none());
    }

    #[gpui::test]
    fn approve_and_build_turns_plan_mode_off_and_starts_the_work(cx: &mut TestAppContext) {
        let (shell, fake, cx) = planning(Vec::new(), cx);
        assert!(shell.read_with(cx, |shell, _| {
            shell.thread(0).is_some_and(Thread::needs_you)
        }));
        click("plan-link", cx);
        click("approve-plan", cx);

        assert!(sent(&fake).contains(plan::BUILD));
        let settings = fake.sent_to("/api/threads/t/settings").concat();
        assert!(settings.contains("\"planMode\":false"), "{settings}");
        assert!(!shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the thread").defaults.plan
        }));
        assert_eq!(work(&shell, cx), Some(PlanWork::Building));
        assert!(cx.debug_bounds("approve-plan").is_none());
    }

    fn built(turn: &str, outcome: TurnOutcome) -> Vec<ThreadEventBody> {
        let turn_id = TurnId::new(turn.into());
        vec![
            ThreadEventBody::TurnStarted {
                turn_id: turn_id.clone(),
                origin: TurnOrigin::Messages,
            },
            ThreadEventBody::TurnCompleted {
                turn_id,
                outcome,
                changes: TurnChanges::default(),
                context: None,
                thought_ms: 0,
            },
        ]
    }

    #[gpui::test]
    fn a_build_that_failed_can_be_started_again(cx: &mut TestAppContext) {
        let (shell, fake, cx) = planning(Vec::new(), cx);
        click("plan-link", cx);
        click("approve-plan", cx);
        let first = fake.sent_to("/api/threads/t/messages").len();
        let failed = TurnOutcome::Failed {
            error: "windows sandbox failed".into(),
        };
        hear(&shell, built("first-build", failed), cx);
        assert_eq!(work(&shell, cx), Some(PlanWork::BuildFailed));

        click("build-again", cx);
        assert_eq!(work(&shell, cx), Some(PlanWork::Building));
        let sent = fake.sent_to("/api/threads/t/messages");
        assert_eq!(sent.len(), first + 1);
        assert!(sent.concat().contains(plan::BUILD));

        hear(&shell, built("second-build", TurnOutcome::Completed), cx);
        assert_eq!(work(&shell, cx), Some(PlanWork::Started));
    }

    #[gpui::test]
    fn revise_sends_your_note_and_stays_in_plan_mode(cx: &mut TestAppContext) {
        let (shell, fake, cx) = planning(Vec::new(), cx);
        click("plan-link", cx);
        click("revise-plan", cx);
        cx.simulate_input("Keep the header");
        cx.simulate_keystrokes("enter");
        settle(cx);

        assert!(sent(&fake).contains("Keep the header"));
        assert!(shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the thread").defaults.plan
        }));
        assert_eq!(work(&shell, cx), Some(PlanWork::BeingWritten));
    }

    #[gpui::test]
    fn changing_a_decision_before_approval_tells_the_agent(cx: &mut TestAppContext) {
        let (shell, fake, cx) = planning(asked_and_answered(), cx);
        click("plan-link", cx);
        click("decision-0", cx);
        assert!(cx.debug_bounds("question-box").is_some());
        shell.update_in(cx, |shell, window, cx| {
            shell.act_on_question(crate::question_box::BoxAct::Pick(1), window, cx);
            shell.act_on_question(crate::question_box::BoxAct::Continue, window, cx);
        });
        settle(cx);

        let message = sent(&fake);
        assert!(message.contains("Which pair?"), "{message}");
        assert!(message.contains("New answer: Changes"), "{message}");
        assert!(cx.debug_bounds("question-box").is_none());
        let answer = shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the thread").decisions()[0]
                .answer
                .label()
        });
        assert_eq!(answer, "Changes");
    }

    #[gpui::test]
    fn questions_nobody_answered_are_not_decisions(cx: &mut TestAppContext) {
        let mut history = asked_and_answered();
        history.pop();
        let Some(ThreadEventBody::QuestionAsked { question }) = history.last_mut() else {
            panic!("the question is first");
        };
        question.asked_in = kratos_protocol::AskedIn::Reply {
            item_id: "reply".into(),
        };
        let question_id = question.id.clone();
        history.push(ThreadEventBody::QuestionClosed {
            question_id,
            reason: "A new turn started before an answer".into(),
        });
        let (shell, _fake, cx) = planning(history, cx);
        let decisions = shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the thread").decisions()
        });
        assert!(decisions.is_empty(), "{decisions:?}");
    }

    #[gpui::test]
    fn a_plan_the_engine_starts_says_why_and_leaves_plan_mode(cx: &mut TestAppContext) {
        let (shell, _fake, cx) = planning(Vec::new(), cx);
        hear(
            &shell,
            vec![
                ThreadEventBody::SettingsChanged {
                    settings: ThreadSettings::default(),
                },
                ThreadEventBody::MessageQueued {
                    message_id: MessageId::new("m-build".into()),
                    input: vec![MessageInput::Text {
                        text: RequiredText::new("Build it").expect("not blank"),
                    }],
                    origin: MessageOrigin::FinishedPlan,
                },
                started(),
            ],
            cx,
        );
        assert_eq!(work(&shell, cx), Some(PlanWork::Building));
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the thread");
            assert!(!thread.defaults.plan);
            assert_ne!(
                thread.last_prompt().as_deref(),
                Some("Build it"),
                "the user did not write that message"
            );
        });
    }
}
