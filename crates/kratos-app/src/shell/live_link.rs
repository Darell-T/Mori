use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{AppContext as _, Context, SharedString};
use kratos_api_client::{ClientError, Followed};
use kratos_protocol::{
    ApprovalDecision, ApprovalId, GetReady, HelperId, LiveUpdate, Provider as EngineProvider,
    SetToolRule, ThreadDetails, ThreadEventBody, ThreadRelation, ThreadSummary,
};

use super::{RunMode, Shell, engine_connection::EngineState, navigation::row_activity};
use crate::{
    agent::{Answer, Status},
    engine::{self, Engine, Listed, Started},
    live::Trouble,
    motion,
    provider::Provider,
    threads::{CompactAsk, History, Start, Thread, ThreadId, ThreadKind},
};

const READ_AGAIN_AFTER: Duration = Duration::from_secs(3);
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

    pub(super) fn show_saved_threads(&mut self, saved: Vec<Listed>, cx: &mut Context<Self>) {
        if self.engine.connected().is_none() {
            return;
        }
        let (helpers, saved): (Vec<_>, Vec<_>) = saved
            .into_iter()
            .partition(|listed| helped_by(&listed.summary).is_some());
        for listed in saved {
            if self.chat_with(&listed.summary.thread.id).is_some() {
                continue;
            }
            let id = self.threads.new_id();
            let is_at_work = listed.is_at_work();
            let mut thread = engine::listed_thread(id, listed);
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
                if helped_by(&helper.summary) == thread.remote() {
                    let (helper, agent) = helper_and_agent(&helper.summary.thread);
                    thread.helper_runs_on(&helper, agent);
                }
            }
            self.threads.add_last(thread);
            self.bring_back_queue(id, cx);
            if is_at_work {
                self.engine.warm_up(id);
            }
        }
        let folders: Vec<_> = self
            .threads
            .iter()
            .map(|thread| thread.workspace.folder().to_path_buf())
            .collect();
        self.environment
            .update(cx, |environment, _| environment.remember_projects(folders));
        cx.notify();
    }

    fn chat_with(&self, remote: &kratos_protocol::ThreadId) -> Option<ThreadId> {
        let mut threads = self.threads.iter();
        let thread = threads.find(|thread| thread.remote() == Some(remote))?;
        Some(thread.id)
    }

    pub(super) fn look_for_work_elsewhere(&self, cx: &mut Context<Self>) {
        self.spawn_engine(
            cx,
            |engine| engine.saved_threads().unwrap_or_default(),
            |shell, listed, _| {
                for listed in listed.iter().filter(|listed| listed.is_at_work()) {
                    if let Some(id) = shell.chat_with(&listed.summary.thread.id) {
                        shell.engine.warm_up(id);
                    }
                }
            },
        );
    }

    pub(super) fn follow_active_chats(&mut self, cx: &mut Context<Self>) {
        let active = self.threads.iter().filter(|thread| self.is_active(thread));
        let active = active.map(|thread| thread.id).collect();
        let cold = self
            .engine
            .keep_warm(active, |id| self.threads.get(id).is_some());
        for thread in cold.into_iter().filter_map(|id| self.thread(id)) {
            thread.drop_drawings();
        }
        if self.engine.connected().is_none() {
            return;
        }
        for id in self.engine.unfollow_cold_chats() {
            match self.thread(id).map(|thread| thread.backend.history) {
                Some(History::Unread) => self.read_details(id, cx),
                Some(History::Shown | History::LoadingUpTo(_)) => self.follow_chat(id, cx),
                None => {}
            }
        }
    }

    fn is_active(&self, thread: &Thread) -> bool {
        let is_being_read =
            thread.backend.history != History::Shown && self.engine.is_warm(thread.id);
        is_being_read || self.shows_words_of(thread.id) || thread.expects_news()
    }

    fn follow_chat(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let engine = self.engine.connected().cloned();
        let Some((engine, remote)) = engine.zip(self.remote_of(id)) else {
            return;
        };
        let (listener, followed) = async_channel::unbounded();
        let heard = self.engine.heard(id);
        cx.background_spawn(async move { engine.follow(remote, heard, listener) })
            .detach();
        self.follow_live(id, followed, cx);
    }

    fn read_details(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if !self.engine.start_reading(id) {
            return;
        }
        self.spawn_for_chat(
            id,
            cx,
            |engine, remote| engine.details(remote),
            move |shell, details, cx| match details {
                Ok(details) => shell.show_details(id, &details, cx),
                Err(_) => shell.read_details_later(id, cx),
            },
        );
    }

    fn show_details(&mut self, id: ThreadId, details: &ThreadDetails, cx: &mut Context<Self>) {
        self.engine.stop_reading(id);
        if let Some(thread) = self.thread_mut(id) {
            engine::learn_details(thread, details);
        }
        self.drain_queued(id, cx);
    }

    fn read_details_later(&self, id: ThreadId, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(READ_AGAIN_AFTER).await;
            shell
                .update(cx, |shell, cx| {
                    shell.engine.stop_reading(id);
                    cx.notify();
                })
                .ok();
        })
        .detach();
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
        let (helper, agent) = helper_and_agent(&saved.details.thread);
        if self.helper_chat(&helper).is_some() {
            return;
        }
        let Some(parent) = self
            .threads
            .iter_mut()
            .find(|thread| is_helper_of(&saved.details, thread))
        else {
            return;
        };
        parent.helper_runs_on(&helper, agent);
        let main_agent = parent.in_charge().model.subscription;
        let id = self.threads.new_id();
        let mut thread = engine::saved_thread(id, saved);
        if let ThreadKind::HelperOf {
            main_agent: from, ..
        } = &mut thread.kind
        {
            *from = main_agent;
        }
        self.threads.add_last(thread);
        self.ask_about_advisor(id, cx);
        self.engine.warm_up(id);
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
                    shell.sent_live(id, sent, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn sent_live(
        &mut self,
        id: ThreadId,
        sent: Result<Option<Started>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        match sent {
            Ok(Some(started)) => {
                if let Some(thread) = self.thread_mut(id) {
                    thread.set_remote(started.thread.clone());
                    thread.workspace.settle_in(started.place);
                }
                self.engine.warm_up(id);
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
        self.engine.has_heard(id, &batch);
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
        let is_calm = self.reveals_calmly(id, cx);
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let writing = thread.writing_before(&batch, is_calm);
        let was_compacting = thread.backend.compacting != CompactAsk::NotAsked;
        let changed = batch.iter().fold(false, |changed, event| {
            thread.follow(event.clone()) | changed
        });
        thread.backend.history.heard(&batch);
        let compact_ended = was_compacting && thread.backend.compacting == CompactAsk::NotAsked;
        let sends_queued =
            thread.early_stop_is_done() || compact_ended || thread.status() == Status::Done;
        thread.write_on(writing);
        if changed && thread.transcript.is_at_end() {
            thread.keep_up_with_end(is_calm);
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

    fn reveals_calmly(&self, id: ThreadId, cx: &Context<Self>) -> bool {
        self.mode == RunMode::Live
            && !cx.reduce_motion()
            && !motion::is_out_of_sight(cx)
            && self.shows_words_of(id)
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

fn helped_by(summary: &ThreadSummary) -> Option<&kratos_protocol::ThreadId> {
    match &summary.relation {
        ThreadRelation::HelperOf(parent) => Some(parent),
        ThreadRelation::Standalone | ThreadRelation::SideChatOf(_) => None,
    }
}

fn is_helper_of(details: &ThreadDetails, parent: &Thread) -> bool {
    let role = details.helper_of.as_ref();
    role.is_some_and(|role| parent.remote() == Some(&role.parent))
}

fn helper_and_agent(thread: &kratos_protocol::Thread) -> (HelperId, Provider) {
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
    use gpui::{Entity, VisualTestContext};
    use kratos_protocol::{
        ClientMessage, Seq, ThreadEvent, ThreadStatus, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    };

    use super::super::long_thread::{open, open_threads, settle};
    use super::{super::conversation::append_message, *};
    use crate::{
        engine::fake::{FakeEngine, SUMMARIES, thread_details, thread_summary, workspace},
        provider::{Model, Provider},
    };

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

    fn wait_until(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        is_there: impl Fn(&Shell) -> bool,
    ) {
        for _ in 0..1000 {
            settle(cx);
            if shell.read_with(cx, |shell, _| is_there(shell)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the shell never got there");
    }

    fn row_of(shell: &Shell, remote: &str) -> ThreadId {
        let remote = kratos_protocol::ThreadId::new(remote.into());
        shell.chat_with(&remote).expect("a listed chat")
    }

    fn with_saved_chats<'a>(
        saved: &[(&str, ThreadStatus)],
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Shell>, FakeEngine, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let fake = FakeEngine::with_sockets();
        let listed: Vec<_> = saved
            .iter()
            .map(|(id, status)| thread_summary(id, *status))
            .collect();
        fake.answer("/api/workspaces", 200, &serde_json::json!([workspace()]));
        fake.answer(SUMMARIES, 200, &serde_json::json!(listed));
        for (id, _) in saved {
            let mut details = thread_details(id);
            details["settings"]["effort"] = "high".into();
            details["lastSeq"] = 2.into();
            fake.answer(&format!("/api/threads/{id}"), 200, &details);
            let said = [
                ThreadEventBody::TurnStarted {
                    turn_id: TurnId::new("turn".into()),
                    origin: TurnOrigin::Messages,
                },
                ThreadEventBody::TurnCompleted {
                    turn_id: TurnId::new("turn".into()),
                    outcome: TurnOutcome::Completed,
                    changes: TurnChanges::default(),
                    context: None,
                },
            ];
            let events = said.into_iter().zip(1..).map(|(event, seq)| ThreadEvent {
                thread_id: kratos_protocol::ThreadId::new((*id).into()),
                seq: Seq::new(seq),
                at: serde_json::from_value("2026-12-23T00:00:00.000Z".into()).expect("a time"),
                event,
            });
            let events: Vec<_> = events.collect();
            let path = format!("/api/threads/{id}/events?after=0");
            fake.answer(&path, 200, &serde_json::to_value(events).expect("JSON"));
            let path = format!("/api/threads/{id}/events?after=2");
            fake.answer(&path, 200, &serde_json::json!([]));
        }
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(fake.engine());
            let saved = fake.engine().saved_threads().expect("the list");
            shell.show_saved_threads(saved, cx);
        });
        settle(cx);
        (shell, fake, cx)
    }

    fn open_saved(shell: &Entity<Shell>, remote: &str, cx: &mut VisualTestContext) {
        let id = shell.read_with(cx, |shell, _| row_of(shell, remote));
        open(shell, id, cx);
        wait_until(shell, cx, |shell| {
            let thread = shell.thread(id).expect("the chat");
            thread.backend.history == History::Shown
        });
    }

    #[gpui::test]
    fn saved_chats_are_listed_without_being_read_until_you_open_one(cx: &mut gpui::TestAppContext) {
        let saved = [("a", ThreadStatus::Idle), ("b", ThreadStatus::Idle)];
        let (shell, fake, cx) = with_saved_chats(&saved, cx);
        shell.read_with(cx, |shell, _| assert_eq!(shell.threads.len(), 3));
        for id in ["a", "b"] {
            assert_eq!(fake.heard("GET", &format!("/api/threads/{id}")), 0);
        }
        assert_eq!(fake.sockets().opened(), 0, "nothing needs a connection yet");

        open_saved(&shell, "a", cx);
        shell.read_with(cx, |shell, _| {
            let chat = shell.current().expect("the chat");
            assert_eq!(chat.entries.len(), 1);
            assert_eq!(chat.defaults.effort(), crate::effort::Effort::High);
            assert!(!shell.engine.is_warm(row_of(shell, "b")));
        });
        fake.sockets().wait_to_hear(1);
        assert_eq!(fake.heard("GET", "/api/threads/b"), 0);
        assert_eq!(fake.heard("GET", "/api/threads/b/events?after=0"), 0);
    }

    #[gpui::test]
    fn a_chat_at_work_is_followed_from_the_start(cx: &mut gpui::TestAppContext) {
        let saved = [("a", ThreadStatus::Running), ("b", ThreadStatus::Idle)];
        let (shell, fake, cx) = with_saved_chats(&saved, cx);
        wait_until(&shell, cx, |shell| {
            let chat = shell.thread(row_of(shell, "a")).expect("the chat");
            chat.backend.history == History::Shown
        });
        assert_eq!(fake.heard("GET", "/api/threads/b"), 0);
    }

    #[gpui::test]
    fn work_started_elsewhere_is_noticed_when_you_come_back(cx: &mut gpui::TestAppContext) {
        let (shell, fake, cx) = with_saved_chats(&[("a", ThreadStatus::Idle)], cx);
        let now = serde_json::json!([thread_summary("a", ThreadStatus::Running)]);
        fake.answer(SUMMARIES, 200, &now);
        cx.deactivate_window();
        settle(cx);
        cx.update(|window, _| window.activate_window());
        wait_until(&shell, cx, |shell| {
            let chat = shell.thread(row_of(shell, "a")).expect("the chat");
            chat.backend.history == History::Shown
        });
        fake.sockets().wait_to_hear(1);
    }

    #[gpui::test]
    fn chats_left_long_ago_are_let_go_and_carry_on_when_you_return(cx: &mut gpui::TestAppContext) {
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        let (shell, fake, cx) = with_saved_chats(&names.map(|id| (id, ThreadStatus::Idle)), cx);
        for name in names {
            open_saved(&shell, name, cx);
        }
        let first = shell.read_with(cx, |shell, _| row_of(shell, "a"));
        wait_until(&shell, cx, |shell| !shell.engine.is_warm(first));
        let let_go = ClientMessage::Unsubscribe {
            thread_id: kratos_protocol::ThreadId::new("a".into()),
        };
        fake.sockets().wait_to_hear(names.len() + 1);
        assert!(fake.sockets().heard().contains(&let_go));

        open(&shell, first, cx);
        wait_until(&shell, cx, |_| {
            fake.heard("GET", "/api/threads/a/events?after=2") == 2
        });
        assert_eq!(fake.heard("GET", "/api/threads/a/events?after=0"), 1);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.current().expect("the chat").entries.len(), 1);
        });
        assert_eq!(fake.sockets().opened(), 1, "one connection for them all");
    }

    #[gpui::test]
    fn a_message_sent_before_the_chat_is_read_goes_out_once_it_is(cx: &mut gpui::TestAppContext) {
        let (shell, fake, cx) = with_saved_chats(&[("a", ThreadStatus::Idle)], cx);
        shell.update(cx, |shell, cx| {
            let id = row_of(shell, "a");
            shell.send_to_thread(id, "carry on".into(), Vec::new(), cx);
            let chat = shell.thread(id).expect("the chat");
            assert_eq!(chat.reply_mode.queued().len(), 1);
            cx.notify();
        });
        let messages = "/api/threads/a/messages";
        wait_until(&shell, cx, |_| !fake.sent_to(messages).is_empty());
        let sent = fake.sent_to(messages);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("carry on"));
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
