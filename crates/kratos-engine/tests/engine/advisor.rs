use std::time::{Duration, Instant};

use fake_agents::codex_control;
use kratos_protocol::{
    AdviceWeight, AdvisorLooks, AdvisorSettings, AdvisorStatus, AdvisorWatches, ChatAdvisor,
    MessageOrigin, MessageStatus, Permission, Provider, Thread, ThreadDetails, ThreadEventBody,
    ThreadId, TurnOutcome, routes,
};
use serde_json::{Value, json};

use super::running_engine::{WAIT, thread_details, wait_for_turn};
use super::test_runs::{Chat, chat};

const LONG_ENOUGH_TO_SPEAK: Duration = Duration::from_secs(2);

fn on() -> AdvisorSettings {
    AdvisorSettings {
        is_on: true,
        ..AdvisorSettings::default()
    }
}

fn chat_with_advisor(settings: AdvisorSettings) -> Chat {
    let chat = chat(Permission::AskMe);
    let model =
        json!({ "kind": "advisor", "model": { "use": "chosen", "provider": "antigravity" } });
    let saved = chat.client.put(routes::HELPER_MODELS, &model).unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = chat
        .client
        .put(routes::ADVISOR_SETTINGS, &settings)
        .unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);
    chat
}

impl Chat {
    fn advisor(&self) -> ChatAdvisor {
        self.client
            .get(&routes::thread_advisor(&self.thread.id))
            .unwrap()
            .parse()
            .unwrap()
    }

    fn turn_advisor(&self, is_on: bool) -> ChatAdvisor {
        self.client
            .put(
                &routes::thread_advisor(&self.thread.id),
                &json!({ "isOn": is_on }),
            )
            .unwrap()
            .parse()
            .unwrap()
    }

    fn advice(&self) -> Vec<(AdviceWeight, Value)> {
        self.events_of(&self.thread.id)
            .into_iter()
            .filter_map(|event| match event {
                ThreadEventBody::MessageQueued {
                    input,
                    origin: MessageOrigin::Advisor { weight, .. },
                    ..
                } => Some((weight, json!(input)[0]["text"].clone())),
                _ => None,
            })
            .collect()
    }

    fn until<T>(&self, look: impl Fn(&Chat) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(found) = look(self) {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "{:?}",
                self.events_of(&self.thread.id)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn start_builder(&self, task: &str) -> ThreadId {
        let model =
            json!({ "kind": "builder", "model": { "use": "chosen", "provider": "antigravity" } });
        self.client.put(routes::HELPER_MODELS, &model).unwrap();
        let started = self
            .engine
            .agent(&self.thread.id)
            .post(
                routes::HELPERS,
                &json!({ "kind": "builder", "name": "Build", "task": task }),
            )
            .unwrap();
        assert_eq!(started.status, 200, "{}", started.body);
        started.parse::<ThreadDetails>().unwrap().thread.id
    }

    fn first_advice(&self) -> (AdviceWeight, Value) {
        self.until(|chat| chat.advice().into_iter().next())
    }
}

#[test]
fn a_concern_reaches_the_agent_while_it_works() {
    let chat = chat_with_advisor(on());
    chat.ask("make two\nADVISOR SAYS: CONCERN | The user asked for two");
    chat.ran("step-1", "echo one", 0, "one");

    let (weight, text) = chat.first_advice();

    assert_eq!(weight, AdviceWeight::Concern);
    assert_eq!(text, "The user asked for two");
    chat.engine.fake_codex_request(codex_control::settle(
        "turn/steer",
        json!({ "turnId": "turn-1" }),
        None,
    ));
    chat.until(|chat| {
        let taken = chat
            .events_of(&chat.thread.id)
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    ThreadEventBody::MessageStatusChanged {
                        status: MessageStatus::Accepted { .. },
                        ..
                    }
                )
            })
            .count();
        (taken == 2).then_some(())
    });
    assert!(matches!(
        chat.advisor().status,
        AdvisorStatus::Watching {
            provider: Provider::Antigravity,
            ..
        }
    ));
}

#[test]
fn a_stop_ends_the_turn_and_tells_the_agent_why() {
    let chat = chat_with_advisor(on());
    chat.ask("tidy up\nADVISOR SAYS: STOP | This deletes the user's files");
    chat.ran("step-1", "rm -r notes", 0, "");

    let (weight, text) = chat.first_advice();

    assert_eq!(weight, AdviceWeight::Stop);
    assert_eq!(text, "This deletes the user's files");
    std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
    chat.begin_waiting_turn();
    let told: Vec<&str> = chat
        .events_of(&chat.thread.id)
        .iter()
        .filter_map(|event| match event {
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            } => Some("stopped"),
            ThreadEventBody::MessageQueued {
                origin: MessageOrigin::Advisor { .. },
                ..
            } => Some("queued"),
            ThreadEventBody::MessageStatusChanged {
                status: MessageStatus::Accepted { .. },
                ..
            } => Some("taken"),
            _ => None,
        })
        .collect();
    assert_eq!(told, ["taken", "stopped", "queued", "taken"]);
}

#[test]
fn the_advisor_is_off_until_the_user_turns_it_on() {
    let chat = chat_with_advisor(AdvisorSettings::default());
    chat.ask("work\nADVISOR SAYS: CONCERN | Never sent");
    chat.ran("step-1", "echo one", 0, "one");
    std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
    assert!(chat.advice().is_empty());
    assert_eq!(chat.advisor().status, AdvisorStatus::Away);

    let turned_on = chat.turn_advisor(true);
    assert!(turned_on.is_on);
    assert!(matches!(turned_on.status, AdvisorStatus::Watching { .. }));

    let only_builders = AdvisorSettings {
        watches: AdvisorWatches::Builders,
        ..on()
    };
    chat.client
        .put(routes::ADVISOR_SETTINGS, &only_builders)
        .unwrap();
    assert!(chat.advisor().is_on);

    let turned_off = chat.turn_advisor(false);
    assert!(!turned_off.is_on);
    assert_eq!(turned_off.status, AdvisorStatus::Away);
    chat.ran("step-2", "echo two", 0, "two");
    std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
    assert!(chat.advice().is_empty());
}

#[test]
fn turning_the_advisor_off_in_settings_ends_watching_everywhere() {
    let chat = chat_with_advisor(AdvisorSettings {
        watches: AdvisorWatches::ChatAndBuilders,
        ..on()
    });
    chat.ask("work");
    chat.ran("step-1", "echo one", 0, "one");
    let builder = chat.start_builder("1");
    std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
    let is_shown_as = |thread: &ThreadId, wanted: fn(&AdvisorStatus) -> bool| {
        chat.until(|chat| {
            let latest = chat
                .events_of(thread)
                .into_iter()
                .rev()
                .find_map(|event| match event {
                    ThreadEventBody::AdvisorChanged { status } => Some(status),
                    _ => None,
                });
            latest.filter(wanted)
        });
    };
    for thread in [&chat.thread.id, &builder] {
        is_shown_as(thread, |status| {
            matches!(status, AdvisorStatus::Watching { .. })
        });
    }

    chat.client
        .put(routes::ADVISOR_SETTINGS, &AdvisorSettings::default())
        .unwrap();

    for thread in [&chat.thread.id, &builder] {
        is_shown_as(thread, |status| *status == AdvisorStatus::Away);
    }
    let path = format!("/api/threads?workspaceId={}", chat.thread.workspace_id);
    let threads: Vec<Thread> = chat.client.get(&path).unwrap().parse().unwrap();
    let advisors = threads.iter().filter(|thread| thread.title == "Advisor");
    let retired: Vec<bool> = advisors
        .map(|advisor| thread_details(&chat.client, advisor).archived_at.is_some())
        .collect();
    assert_eq!(retired, [true, true]);
}

#[test]
fn at_the_end_of_a_task_only_a_concern_starts_another_turn() {
    let settings = AdvisorSettings {
        looks: AdvisorLooks::WhenTaskEnds,
        ..on()
    };
    for (said, is_sent) in [
        ("NOTE | Shorter name", false),
        ("CONCERN | Half done", true),
    ] {
        let chat = chat_with_advisor(settings);
        chat.ask(&format!("work\nADVISOR SAYS: {said}"));
        chat.ran("step-1", "echo one", 0, "one");
        std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
        assert!(chat.advice().is_empty());
        chat.finish_turn();
        std::thread::sleep(LONG_ENOUGH_TO_SPEAK);
        if is_sent {
            chat.begin_waiting_turn();
            chat.ran("step-2", "check", 0, "\nADVISOR SAYS: CONCERN | Not tried");
            chat.finish_turn();
            let looks = |chat: &Chat| {
                let shown = chat.events_of(&chat.thread.id);
                let ends = shown.iter().filter(|event| {
                    let away = AdvisorStatus::Away;
                    matches!(event, ThreadEventBody::AdvisorChanged { status } if *status == away)
                });
                ends.count()
            };
            chat.until(|chat| (looks(chat) == 2).then_some(()));
        }
        assert_eq!(chat.advice().len(), usize::from(is_sent), "{said}");
        assert_eq!(chat.advisor().status, AdvisorStatus::Away);
    }
}

#[test]
fn the_advisor_is_told_when_the_agent_only_waits_for_its_helpers() {
    let chat = chat_with_advisor(AdvisorSettings {
        looks: AdvisorLooks::WhenTaskEnds,
        ..on()
    });
    chat.ask("work");
    chat.ran("step-1", "echo one", 0, "one");
    chat.start_builder("wait");
    chat.finish_turn();

    let question = chat.until(|chat| {
        let path = format!("/api/threads?workspaceId={}", chat.thread.workspace_id);
        let threads: Vec<Thread> = chat.client.get(&path).unwrap().parse().unwrap();
        let advisor = threads.iter().find(|thread| thread.title == "Advisor")?;
        chat.events_of(&advisor.id)
            .into_iter()
            .find_map(|event| match event {
                ThreadEventBody::MessageQueued { input, .. } => Some(json!(input).to_string()),
                _ => None,
            })
    });

    assert!(question.contains("waits for them"), "{question}");
    assert!(
        !question.contains("The agent ended its turn."),
        "{question}"
    );
}

#[test]
fn an_advisor_that_fails_says_so_and_leaves_the_agent_alone() {
    let chat = chat_with_advisor(on());
    chat.ask("work\nADVISOR FAILS");
    chat.ran("step-1", "echo one", 0, "one");

    let why = chat.until(|chat| match chat.advisor().status {
        AdvisorStatus::CannotWatch { why, .. } => Some(why),
        _ => None,
    });

    assert!(!why.is_empty());
    chat.finish_turn();
    wait_for_turn(&chat.client, &chat.thread, false);
    assert!(chat.advice().is_empty());
}
