use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, SharedString};
use kratos_api_client::{ClientError, Followed};
use kratos_protocol::{
    ApprovalDecision, ApprovalId, GetReady, HelperId, LiveUpdate, Provider as EngineProvider,
    SetToolRule, ThreadEventBody,
};

use super::{Shell, engine_connection::EngineState, navigation::row_activity};
use crate::{
    agent::{Answer, Status},
    engine::{self, Engine, Started},
    live::Trouble,
    provider::Provider,
    threads::{CompactAsk, Start, Thread, ThreadId, ThreadKind},
};

const SENT_WHILE_RESTARTING: &str = "The engine is restarting. Send it again in a moment.";

impl Shell {
    pub(super) fn save_tool_rule(&mut self, request: SetToolRule, cx: &mut Context<Self>) {
        self.spawn_engine(
            cx,
            move |engine| engine.set_tool_rule(&request),
            |shell, rules, cx| {
                shell.show_tool_rules(rules);
                cx.notify();
            },
        );
    }

    pub(super) fn show_saved_threads(&mut self, saved: Vec<engine::Saved>, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let (helpers, saved): (Vec<_>, Vec<_>) = saved
            .into_iter()
            .partition(|saved| saved.details.helper_of.is_some());
        for saved in saved {
            if self
                .threads
                .iter()
                .any(|existing| existing.remote() == Some(&saved.details.thread.id))
            {
                continue;
            }
            let id = self.threads.new_id();
            let mut thread = engine::saved_thread(id, saved);
            if let Some(look) = thread
                .remote()
                .and_then(|remote| self.looks.get(remote.as_str()))
            {
                thread.pinned = look.pinned;
                thread.session_card = look.session_card;
                if let Some(title) = &look.title {
                    thread.title = title.clone().into();
                }
            }
            for helper in &helpers {
                if is_helper_of(helper, &thread) {
                    let (helper, agent) = helper_and_agent(helper);
                    thread.helper_runs_on(&helper, agent);
                }
            }
            let followed = thread.remote().cloned().map(|remote| engine.follow(remote));
            self.threads.add_last(thread);
            if let Some(followed) = followed {
                self.follow_live(id, followed, cx);
            }
            self.bring_back_queue(id, cx);
        }
        let folders: Vec<_> = self
            .threads
            .iter()
            .map(|thread| thread.workspace.folder().to_path_buf())
            .collect();
        self.environment
            .update(cx, |environment, _| environment.remember_projects(folders));
    }

    pub(super) fn load_helper_chat(&mut self, helper: &HelperId, cx: &mut Context<Self>) {
        if self.helper_chat(helper).is_some() {
            return;
        }
        let remote = kratos_protocol::ThreadId::new(helper.as_str().to_owned());
        self.spawn_engine(
            cx,
            move |engine| engine.helper_chat(&remote),
            |shell, found, cx| {
                if let Some(saved) = found {
                    shell.show_helper_chat(saved, cx);
                }
            },
        );
    }

    fn show_helper_chat(&mut self, saved: engine::Saved, cx: &mut Context<Self>) {
        let (helper, agent) = helper_and_agent(&saved);
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        if self.helper_chat(&helper).is_some() {
            return;
        }
        let Some(parent) = self
            .threads
            .iter_mut()
            .find(|thread| is_helper_of(&saved, thread))
        else {
            return;
        };
        parent.helper_runs_on(&helper, agent);
        let main_agent = parent.in_charge().model.subscription;
        let (id, remote) = (self.threads.new_id(), saved.details.thread.id.clone());
        let mut thread = engine::saved_thread(id, saved);
        if let ThreadKind::HelperOf {
            main_agent: from, ..
        } = &mut thread.kind
        {
            *from = main_agent;
        }
        self.threads.add_last(thread);
        self.ask_about_advisor(id, cx);
        self.follow_live(id, engine.follow(remote), cx);
        self.bring_back_queue(id, cx);
        cx.notify();
    }

    fn follow_helpers_move(&mut self, id: ThreadId, batch: &[Followed]) {
        let last_move = batch.iter().rev().find_map(|followed| match followed {
            Followed::Event(event) => match &event.event {
                ThreadEventBody::HandedOff { to, to_model, .. } => Some((*to, to_model.clone())),
                _ => None,
            },
            _ => None,
        });
        let (Some((to, model)), Some(helper)) = (last_move, self.helper_id_of(id)) else {
            return;
        };
        let parent = self.threads.parent_of(id).map(|parent| parent.id);
        if let Some(parent) = parent.and_then(|parent| self.thread_mut(parent)) {
            let agent = engine::subscription_of(to);
            parent.helpers.moved_to(&helper, agent, model);
        }
    }

    fn helpers_at_work(&self, id: ThreadId, batch: &[Followed]) -> Vec<HelperId> {
        let Some(thread) = self.thread(id) else {
            return Vec::new();
        };
        batch
            .iter()
            .filter_map(|followed| match followed {
                Followed::Event(event) => match &event.event {
                    ThreadEventBody::HelperStarted { helper } => Some(&helper.id),
                    _ => None,
                },
                _ => None,
            })
            .filter(|helper| thread.helpers.is_at_work(helper))
            .cloned()
            .collect()
    }

    pub(super) fn runner(&self, thread: &Thread) -> Runner {
        runner(self.engine.state(), thread)
    }

    pub(super) fn get_agent_ready(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let is_empty = self.active_input().read(cx).value().trim().is_empty();
        let ready = (!is_empty).then(|| self.agent_to_get_ready()).flatten();
        if let Some(ready) = self.engine.agent_to_wake(ready) {
            cx.background_spawn(async move { engine.get_ready(&ready) })
                .detach();
        }
    }

    fn agent_to_get_ready(&self) -> Option<GetReady> {
        match self.current() {
            Some(thread) => thread
                .remote()
                .cloned()
                .map(|thread_id| GetReady::Chat { thread_id }),
            None => EngineProvider::try_from(self.defaults.model.subscription)
                .ok()
                .map(|provider| GetReady::NewChat { provider }),
        }
    }

    pub(super) fn send_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let (Some(text), Some(order)) = (thread.last_prompt(), engine::order(thread)) else {
            return;
        };
        if thread.remote().is_none() {
            thread.backend.start = Start::OnItsWay;
        }
        thread.sent_to_engine();
        let sent_before = thread.send_with_picked_model();
        let existing = thread.remote().cloned();
        let title = thread.title.to_string();
        let folder = target_folder(thread.workspace.folder(), &engine);
        let parent = thread.kind.parent().cloned();
        cx.spawn(async move |shell, cx| {
            let sent = cx
                .background_spawn({
                    let engine = engine.clone();
                    async move {
                        match (existing, parent) {
                            (Some(thread), _) => {
                                engine.send_with(&thread, &order, &text).map(|()| None)
                            }
                            (None, Some(parent)) => {
                                engine.start_side_chat(&parent, &title, &text).map(Some)
                            }
                            (None, None) => engine.start(&folder, &title, order, &text).map(Some),
                        }
                    }
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    if sent.is_err() {
                        shell.keep_agent(id, sent_before);
                    }
                    shell.sent_live(id, &engine, sent, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn sent_live(
        &mut self,
        id: ThreadId,
        engine: &Engine,
        sent: Result<Option<Started>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        match sent {
            Ok(Some(started)) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.set_remote(started.thread.clone());
                    thread.workspace.settle_in(started.place);
                }
                let followed = engine.follow(started.thread.clone());
                self.follow_live(id, followed, cx);
                self.ask_about_advisor(id, cx);
                self.keep_early_look(id, &started.title, cx);
                self.keep_queue(id, cx);
                self.stop_if_asked_early(id, cx);
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.backend.start = Start::Over;
                    thread.message_not_sent(why_not_sent(&error));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn follow_live(
        &mut self,
        id: ThreadId,
        followed: async_channel::Receiver<Followed>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |shell, cx| {
            while let Ok(first) = followed.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = followed.try_recv() {
                    batch.push(more);
                }
                let updated = shell.update(cx, |shell, cx| {
                    if shell.hear(id, batch, cx) == Heard::SomethingShown {
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.engine.follow(id, task);
    }

    fn hear(&mut self, id: ThreadId, batch: Vec<Followed>, cx: &mut Context<Self>) -> Heard {
        let is_only_text = batch.iter().all(is_streamed_text);
        let row = |shell: &Self| {
            let thread = shell.thread(id)?;
            Some(row_activity(thread, Self::agent_color(thread)))
        };
        let before = row(self);
        self.apply_live_events(id, batch, cx);
        if is_only_text && !self.shows_words_of(id) && row(self) == before {
            Heard::WordsOffScreen
        } else {
            Heard::SomethingShown
        }
    }

    fn shows_words_of(&self, id: ThreadId) -> bool {
        let is_it = |thread: &Thread| thread.id == id;
        self.current().is_some_and(is_it)
            || self.chat_in_panel().is_some_and(is_it)
            || self.is_helper_of_open_chat(id)
            || self.has_hover_card_of(id)
    }

    pub(super) fn apply_live_events(
        &mut self,
        id: ThreadId,
        batch: Vec<Followed>,
        cx: &mut Context<Self>,
    ) {
        self.follow_edits(id, &batch, cx);
        self.follow_plan(id, &batch);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let was_compacting = thread.backend.compacting != CompactAsk::NotAsked;
        let changed = batch.iter().fold(false, |changed, event| {
            thread.follow(event.clone()) | changed
        });
        thread.backend.history.heard(&batch);
        let compact_ended = was_compacting && thread.backend.compacting == CompactAsk::NotAsked;
        let sends_queued =
            thread.early_stop_is_done() || compact_ended || thread.status() == Status::Done;
        if changed && thread.transcript.is_at_end() {
            thread.transcript.scroll_to_bottom();
        }
        self.follow_open_helper();
        self.follow_helpers_move(id, &batch);
        self.follow_questions(id, &batch, cx);
        if sends_queued {
            self.drain_queued(id, cx);
        }
        self.find_in_new_words(id, cx);
        self.tell_news(id, cx);
        self.say_once_that_tests_are_missing(id, cx);
        for helper in self.helpers_at_work(id, &batch) {
            self.load_helper_chat(&helper, cx);
        }
    }

    fn follow_questions(&mut self, id: ThreadId, batch: &[Followed], cx: &mut Context<Self>) {
        let is_question = |followed: &Followed| match followed {
            Followed::Event(event) => {
                matches!(event.event, ThreadEventBody::QuestionAsked { .. })
            }
            _ => false,
        };
        if batch.iter().any(is_question) {
            self.close_replaced_questions(id, cx);
        }
    }

    pub(super) fn answer_live(
        &self,
        request: Option<ApprovalId>,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(approval)) = (self.engine.connected().cloned(), request) else {
            return;
        };
        let decision = match answer {
            Answer::Allow => ApprovalDecision::Accept,
            Answer::AlwaysAllow => ApprovalDecision::AcceptForSession,
            Answer::Deny => ApprovalDecision::Decline,
        };
        cx.background_spawn(async move {
            engine.decide(&approval, decision).ok();
        })
        .detach();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Heard {
    WordsOffScreen,
    SomethingShown,
}

fn is_streamed_text(followed: &Followed) -> bool {
    matches!(
        followed,
        Followed::Live(
            LiveUpdate::ReplyDelta { .. }
                | LiveUpdate::OutputDelta { .. }
                | LiveUpdate::TestOutput { .. }
        )
    )
}

pub(super) enum Runner {
    Engine,
    Missing(Trouble),
}

fn is_helper_of(saved: &engine::Saved, parent: &Thread) -> bool {
    let role = saved.details.helper_of.as_ref();
    role.is_some_and(|role| parent.remote() == Some(&role.parent))
}

fn helper_and_agent(saved: &engine::Saved) -> (HelperId, Provider) {
    let thread = &saved.details.thread;
    (
        HelperId::new(thread.id.as_str().to_owned()),
        engine::subscription_of(thread.provider),
    )
}

fn target_folder(thread_folder: &Path, engine: &Engine) -> PathBuf {
    if thread_folder.as_os_str().is_empty() {
        engine.no_project_folder()
    } else {
        thread_folder.to_path_buf()
    }
}

pub(super) fn runner(engine: &EngineState, thread: &Thread) -> Runner {
    if engine::order(thread).is_none() {
        let provider = thread.defaults.model.subscription.name();
        return Runner::Missing(Trouble::not_sent(format!(
            "Kratos cannot run {provider} threads yet. Pick a Claude, OpenAI or Antigravity model."
        )));
    }
    match engine {
        EngineState::Connected(_) => Runner::Engine,
        EngineState::Checking => Runner::Missing(Trouble::not_sent(
            "Kratos is still starting. Send it again in a moment.",
        )),
        EngineState::Restarting => Runner::Missing(Trouble::not_sent(SENT_WHILE_RESTARTING)),
        EngineState::Unavailable { problem } => Runner::Missing(
            Trouble::not_sent("The engine won't start. Reopen Kratos to try again.")
                .because(problem.clone()),
        ),
    }
}

pub(super) fn engine_is_off(problem: SharedString) -> Trouble {
    Trouble::new("The engine won't start", "Reopen Kratos to try again.").because(problem)
}

pub(super) fn why_not_sent(error: &ClientError) -> Trouble {
    match error {
        ClientError::Connect { .. } => Trouble::not_sent(SENT_WHILE_RESTARTING),
        ClientError::Io(_) | ClientError::Reply(_) => Trouble::new(
            "Message may not have arrived",
            "If no reply shows up, send it again.",
        ),
        _ => Trouble::not_sent("").because(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::long_thread::{open_threads, settle};
    use super::{super::conversation::append_message, *};
    use crate::provider::{Model, Provider};

    fn missing(engine: &EngineState, model: Model) -> Option<String> {
        let thread = Thread::new(0, "t".into(), model);
        match runner(engine, &thread) {
            Runner::Missing(trouble) => Some(trouble.in_full().to_string()),
            Runner::Engine => None,
        }
    }

    #[gpui::test]
    fn typing_gets_the_agent_ready_once(cx: &mut gpui::TestAppContext) {
        const GET_READY: &str = "/api/agents/get-ready";
        cx.executor().allow_parking();
        let fake = engine::fake::FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, _| {
            shell.engine.connect(fake.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
        });

        cx.simulate_input("fix");
        settle(cx);

        assert_eq!(
            fake.sent_to(GET_READY),
            [r#"{"for":"chat","threadId":"t"}"#]
        );

        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(super::super::Place::Home, window, cx);
        });
        settle(cx);
        cx.simulate_input("add");
        settle(cx);

        let provider = shell.read_with(cx, |shell, _| {
            EngineProvider::try_from(shell.defaults.model.subscription).expect("it runs")
        });
        let new_chat = serde_json::to_string(&GetReady::NewChat { provider }).expect("JSON");
        assert_eq!(fake.sent_to(GET_READY)[1..], [new_chat]);
    }

    #[test]
    fn queued_message_drains_when_live_turn_finishes() {
        let mut thread = Thread::new(0, "t".into(), Provider::Claude.default_model());
        thread
            .entries
            .push(crate::threads::Entry::Agent(crate::agent::Turn::live()));
        thread.reply_mode.enqueue(("follow-up".into(), Vec::new()));
        let finished = Followed::Event(kratos_protocol::ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("r1".into()),
            seq: kratos_protocol::Seq::new(1),
            at: kratos_protocol::Timestamp::now().unwrap(),
            event: kratos_protocol::ThreadEventBody::TurnCompleted {
                turn_id: kratos_protocol::TurnId::new("u1".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
            },
        });
        thread.follow(finished);
        assert_eq!(thread.status(), Status::Done);
        let (text, files) = thread
            .reply_mode
            .pop_queued(0)
            .expect("queued item present");
        assert!(append_message(&mut thread, text, files, Runner::Engine));
        assert!(thread.reply_mode.queued().is_empty());
        assert_eq!(thread.entries.len(), 3);
    }

    fn off() -> EngineState {
        EngineState::Unavailable {
            problem: "The port is taken.".into(),
        }
    }

    #[test]
    fn a_message_that_cannot_run_says_why_instead_of_playing_a_sample() {
        let claude = Provider::Claude.default_model();
        let said = missing(&off(), claude).expect("nothing runs");
        assert!(said.contains("engine won't start"), "{said}");
        assert!(said.contains("The port is taken."), "{said}");
        let grok = missing(&off(), Provider::GrokBuild.default_model()).expect("nothing runs");
        assert!(grok.contains("cannot run Grok"), "{grok}");
        assert!(missing(&EngineState::Checking, claude).is_some());
        let restarting = missing(&EngineState::Restarting, claude).expect("nothing runs");
        assert!(restarting.contains("restarting"), "{restarting}");
    }

    #[test]
    fn a_message_that_may_have_got_through_is_never_called_unsent() {
        let cut_off = || std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        let unsent = why_not_sent(&ClientError::Connect {
            authority: "127.0.0.1:1".into(),
            source: cut_off(),
        });
        assert_eq!(unsent.title, "Message not sent");
        for unsure in [
            ClientError::Io(cut_off()),
            ClientError::Reply(String::new()),
        ] {
            let trouble = why_not_sent(&unsure);
            assert_eq!(trouble.title, "Message may not have arrived");
            assert!(!trouble.advice.is_empty());
        }
    }

    #[test]
    fn unsupported_provider_message_mentions_antigravity() {
        let grok = missing(&off(), Provider::GrokBuild.default_model()).expect("nothing runs");
        assert!(
            grok.contains("Antigravity"),
            "unsupported-provider guidance omits Antigravity: {grok}"
        );
    }
}
