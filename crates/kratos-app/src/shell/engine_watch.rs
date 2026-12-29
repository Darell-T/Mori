use std::{path::PathBuf, time::Duration};

use gpui::{AppContext as _, AsyncApp, Context, SharedString, WeakEntity};
use kratos_api_client::{ClientError, EventSocket};
use kratos_protocol::{AdvisorSettings, HelperModels, ReviewOverview, SavedToolRule, UsageReport};

use super::{Shell, live_link::engine_is_off};
use crate::{
    engine::{self, Engine, Listed, starting::Starts},
    kept::Kept,
    live::Trouble,
    usage::{self, Subscription},
};

const USAGE_EVERY: Duration = Duration::from_secs(60);
const ENGINE_STOP_CHECK: Duration = Duration::from_millis(500);

enum Watch {
    EngineStopped,
    AppClosed,
}

struct Reached {
    engine: Engine,
    saved: Result<Vec<Listed>, ClientError>,
    rules: Result<Vec<SavedToolRule>, ClientError>,
    helpers: Result<HelperModels, ClientError>,
    reviews: Result<ReviewOverview, ClientError>,
    advisor: Result<AdvisorSettings, ClientError>,
}

impl Shell {
    pub(super) fn find_engine(&mut self, cx: &mut Context<Self>) {
        if self.mode == super::RunMode::Test {
            return;
        }
        let cache = self
            .persistence
            .as_ref()
            .map(|persistence| usage::cache_path(&persistence.path));
        cx.spawn(async move |shell, cx| {
            let mut starts = Starts::default();
            loop {
                let (tried, reached) = cx.background_spawn(async move { reach(starts) }).await;
                starts = tried;
                let engine = match reached {
                    Ok(reached) => {
                        let engine = reached.engine.clone();
                        shell
                            .update(cx, |shell, cx| shell.engine_reached(reached, cx))
                            .ok();
                        engine
                    }
                    Err(problem) => {
                        shell
                            .update(cx, |shell, cx| shell.engine_gave_up(problem.into(), cx))
                            .ok();
                        return;
                    }
                };
                match watch(&shell, &engine, cache.as_ref(), cx).await {
                    Watch::EngineStopped => {
                        shell.update(cx, Self::engine_stopped).ok();
                    }
                    Watch::AppClosed => return,
                }
            }
        })
        .detach();
    }

    fn engine_reached(&mut self, reached: Reached, cx: &mut Context<Self>) {
        self.show_tool_rules(reached.rules);
        self.show_helper_models(reached.helpers);
        self.show_reviews(reached.reviews);
        self.show_advisor_settings(reached.advisor);
        self.engine.connect(reached.engine);
        match reached.saved {
            Ok(saved) => self.show_saved_threads(saved, cx),
            Err(error) => eprintln!("kratos: the engine's threads were not loaded: {error}"),
        }
        self.ask_about_tests(cx);
        cx.notify();
    }

    pub(super) fn show_usage(&mut self, found: Vec<Subscription>, cx: &mut Context<Self>) {
        let unchanged = cx
            .try_global::<usage::Subscriptions>()
            .is_some_and(|existing| {
                existing.0 == found || (found.is_empty() && !existing.0.is_empty())
            });
        if !unchanged {
            self.closed_alerts.forget_recovered(&found);
            cx.set_global(usage::Subscriptions(found));
            cx.refresh_windows();
            cx.notify();
        }
    }

    fn engine_stopped(&mut self, cx: &mut Context<Self>) {
        self.engine.restart();
        for thread in self.threads.iter_mut() {
            thread.tests.engine_stopped();
        }
        for live in self.threads.iter_mut().filter_map(|thread| {
            thread.remote()?;
            thread.running_live()
        }) {
            live.report(Trouble::new(
                "The engine stopped",
                "Send a message to carry on.",
            ));
        }
        cx.notify();
    }

    fn engine_gave_up(&mut self, problem: SharedString, cx: &mut Context<Self>) {
        for live in self
            .threads
            .iter_mut()
            .filter_map(crate::threads::Thread::running_live)
        {
            live.fail(engine_is_off(problem.clone()));
        }
        self.engine.give_up(problem);
        cx.notify();
    }

    pub(super) fn show_tool_rules(&mut self, rules: Result<Vec<SavedToolRule>, ClientError>) {
        match rules {
            Ok(saved) => self.settings.tool_rules = Kept::Read(saved),
            Err(error) => self.settings.tool_rules.fail(error.to_string().into()),
        }
    }
}

fn reach(mut starts: Starts) -> (Starts, Result<Reached, String>) {
    let reached = starts.reach_engine().map(|engine| Reached {
        saved: engine.saved_threads(),
        rules: engine.tool_rules(),
        helpers: engine.helper_models(),
        reviews: engine.reviews(),
        advisor: engine.advisor_settings(),
        engine,
    });
    (starts, reached)
}

async fn watch(
    shell: &WeakEntity<Shell>,
    engine: &Engine,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> Watch {
    loop {
        if !fetch_usage_once(shell, engine, cache, cx).await {
            return Watch::AppClosed;
        }
        let ws_engine = engine.clone();
        if let Some(socket) = cx
            .background_spawn(async move { ws_engine.open_usage_watch() })
            .await
            && !drain_usage_socket(shell, socket, cache, cx).await
        {
            return Watch::AppClosed;
        }
        cx.background_executor().timer(ENGINE_STOP_CHECK).await;
        let asked = engine.clone();
        if !cx.background_spawn(async move { asked.answers() }).await {
            return Watch::EngineStopped;
        }
        cx.background_executor().timer(USAGE_EVERY).await;
    }
}

async fn fetch_usage_once(
    shell: &WeakEntity<Shell>,
    engine: &Engine,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    let engine = engine.clone();
    match cx.background_spawn(async move { engine.usage() }).await {
        Ok(report) => apply_usage_report(shell, report, cache, cx),
        Err(error) => {
            eprintln!("kratos: the engine's usage was not read: {error}");
            shell.upgrade().is_some()
        }
    }
}

async fn drain_usage_socket(
    shell: &WeakEntity<Shell>,
    mut socket: EventSocket,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    loop {
        let (next_socket, next) = cx
            .background_spawn(async move {
                let next = Engine::next_usage(&mut socket);
                (socket, next)
            })
            .await;
        socket = next_socket;
        match next {
            engine::UsageStep::Report(report) => {
                if !apply_usage_report(shell, report, cache, cx) {
                    return false;
                }
            }
            engine::UsageStep::Quiet => {
                if shell.upgrade().is_none() {
                    return false;
                }
            }
            engine::UsageStep::Closed => return true,
        }
    }
}

fn apply_usage_report(
    shell: &WeakEntity<Shell>,
    report: UsageReport,
    cache: Option<&PathBuf>,
    cx: &mut AsyncApp,
) -> bool {
    let found = usage::subscriptions(&report);
    if !found.is_empty()
        && let Some(path) = cache.cloned()
    {
        cx.background_spawn(async move { usage::save_cached(&path, &report) })
            .detach();
    }
    shell
        .update(cx, |shell, cx| shell.show_usage(found, cx))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use kratos_protocol::{
        ReviewWhen, ThreadEventBody, ThreadId, TurnChanges, TurnId, TurnOutcome,
    };

    use super::super::long_thread::{open_threads, settle};
    use super::*;
    use crate::{
        agent::{Status, Turn},
        engine::fake::FakeEngine,
        live::sample_event,
        reviewer_settings::samples::overview,
        threads::{Entry, Thread},
    };

    const MESSAGES: &str = "/api/threads/t/messages";

    fn working_chat(
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, _| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(ThreadId::new("t".into()));
            thread.entries.push(Entry::Agent(Turn::live()));
            thread.reply_mode.enqueue(("next".into(), Vec::new()));
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn turn_ends(shell: &Entity<Shell>, outcome: TurnOutcome, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let ended = sample_event(ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("turn".into()),
                outcome,
                changes: TurnChanges::default(),
                context: None,
                thought_ms: 0,
            });
            shell.apply_live_events(0, vec![ended], cx);
        });
        settle(cx);
    }

    fn come_back(shell: &Entity<Shell>, engine: &FakeEngine, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let reached = Reached {
                engine: engine.engine(),
                saved: Ok(Vec::new()),
                rules: Ok(Vec::new()),
                helpers: Ok(HelperModels::default()),
                reviews: Ok(overview(ReviewWhen::Never)),
                advisor: Ok(AdvisorSettings::default()),
            };
            shell.engine_reached(reached, cx);
        });
        settle(cx);
    }

    fn chat<T>(
        shell: &Entity<Shell>,
        cx: &VisualTestContext,
        read: impl FnOnce(&Thread) -> T,
    ) -> T {
        shell.read_with(cx, |shell, _| read(shell.thread(0).expect("the chat")))
    }

    fn trouble(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
        chat(shell, cx, |thread| match thread.entries.last() {
            Some(Entry::Agent(turn)) => turn.text(),
            _ => String::new(),
        })
    }

    #[gpui::test]
    fn a_turn_the_engine_dropped_says_so_and_nothing_is_sent_by_itself(cx: &mut TestAppContext) {
        let (shell, engine, cx) = working_chat(cx);
        shell.update(cx, Shell::engine_stopped);
        assert!(trouble(&shell, cx).contains("Send a message to carry on"));

        come_back(&shell, &engine, cx);
        turn_ends(&shell, TurnOutcome::Interrupted, cx);

        assert_eq!(chat(&shell, cx, Thread::status), Status::Stopped);
        assert_eq!(
            chat(&shell, cx, |thread| thread.reply_mode.queued().len()),
            1
        );
        assert!(engine.sent_to(MESSAGES).is_empty());
    }

    #[gpui::test]
    fn a_waiting_message_is_kept_when_a_turn_ends_without_an_engine(cx: &mut TestAppContext) {
        let (shell, engine, cx) = working_chat(cx);
        shell.update(cx, |shell, _| shell.engine.restart());
        turn_ends(&shell, TurnOutcome::Completed, cx);
        assert_eq!(
            chat(&shell, cx, |thread| thread.reply_mode.queued().len()),
            1
        );
        assert!(engine.sent_to(MESSAGES).is_empty());
    }

    #[gpui::test]
    fn an_engine_that_will_not_start_ends_the_turn_and_says_why(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = working_chat(cx);
        shell.update(cx, |shell, cx| {
            shell.engine_stopped(cx);
            shell.engine_gave_up("It said: the port is taken.".into(), cx);
        });
        assert_eq!(chat(&shell, cx, Thread::status), Status::Done);
        let said = trouble(&shell, cx);
        assert!(said.contains("the port is taken"), "{said}");
        assert!(said.contains("Reopen Kratos"), "{said}");
    }
}
