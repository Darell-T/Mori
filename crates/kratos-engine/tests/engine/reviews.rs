use std::time::{Duration, Instant};

use kratos_protocol::{
    AfterFinding, AfterReview, ChatReviewChoice, ChatReviews, HelperOf, MessageOrigin, MostRounds,
    Permission, RequiredText, Review, ReviewDecision, ReviewResult, ReviewSettings, ReviewStep,
    ReviewWhen, ThreadEvent, ThreadEventBody, ThreadId, routes,
};
use serde_json::json;

use super::running_engine::{WAIT, post, wait_for_turn};
use super::test_runs::{Chat, chat};

const TWO_PROBLEMS: &str =
    "REVIEWER SAYS: PROBLEM a.rs:1 | It crashes\nREVIEWER SAYS: PROBLEM b.rs | It hangs";
const ONE_PROBLEM: &str = "REVIEWER SAYS: PROBLEM a.rs:1 | It crashes";
const THEN_NOTHING: &str = "THEN REVIEWER SAYS: NOTHING TO FIX";
const THEN_AGAIN: &str = "THEN REVIEWER SAYS: PROBLEM a.rs:1 | It still crashes";
const NOTHING: &str = "REVIEWER SAYS: NOTHING TO FIX";
const LONG_ENOUGH_TO_START: Duration = Duration::from_secs(2);

fn automatic() -> ReviewSettings {
    ReviewSettings {
        when: ReviewWhen::FilesChanged,
        ..ReviewSettings::default()
    }
}

fn reviewed_chat(settings: &ReviewSettings) -> Chat {
    let chat = chat(Permission::AskMe);
    let model = json!({ "kind": "reviewer", "model": {
        "use": "chosen", "provider": "antigravity", "model": "claude-sonnet-5-5", "effort": "low",
    } });
    let saved = chat.client.put(routes::HELPER_MODELS, &model).unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = chat.client.put(routes::REVIEW_SETTINGS, settings).unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);
    chat
}

impl Chat {
    fn work(&self, request: &str) {
        self.ask(request);
        self.write("a.rs", "fn a() {}\n");
        self.finish_turn();
    }

    fn reviews(&self) -> ChatReviews {
        self.client
            .get(&routes::thread_reviews(&self.thread.id))
            .unwrap()
            .parse()
            .unwrap()
    }

    fn review_when(&self, wanted: impl Fn(&Review) -> bool) -> Review {
        let deadline = Instant::now() + WAIT;
        loop {
            let latest = self.reviews().latest;
            if let Some(review) = latest.clone().filter(&wanted) {
                return review;
            }
            assert!(Instant::now() < deadline, "{latest:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn choice_when(&self, wanted: ChatReviewChoice) {
        let deadline = Instant::now() + WAIT;
        while self.reviews().choice != wanted {
            assert!(
                Instant::now() < deadline,
                "the choice never became {wanted:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn reviewed(&self, round: u8) -> (Review, ThreadId, ReviewResult) {
        let review = self.review_when(|review| {
            review.round == round && matches!(review.step, ReviewStep::Reviewed { .. })
        });
        let ReviewStep::Reviewed { reviewer, result } = review.step.clone() else {
            unreachable!("only a finished review was accepted");
        };
        (review, reviewer, result)
    }

    fn decide(&self, review: &Review, decision: &ReviewDecision) -> u16 {
        self.client
            .post(&routes::review(&self.thread.id, &review.id), decision)
            .unwrap()
            .status
    }

    pub(crate) fn events_of(&self, thread: &ThreadId) -> Vec<ThreadEventBody> {
        self.client
            .get(&format!("/api/threads/{thread}/events"))
            .unwrap()
            .parse::<Vec<ThreadEvent>>()
            .unwrap()
            .into_iter()
            .map(|event| event.event)
            .collect()
    }

    fn told_reviewer(&self, reviewer: &ThreadId) -> Vec<String> {
        self.events_of(reviewer)
            .into_iter()
            .filter_map(|event| match event {
                ThreadEventBody::MessageQueued { input, .. } => {
                    Some(serde_json::to_string(&input).unwrap())
                }
                _ => None,
            })
            .collect()
    }

    fn sent_by_reviewer(&self) -> Vec<String> {
        self.events_of(&self.thread.id)
            .into_iter()
            .filter_map(|event| match event {
                ThreadEventBody::MessageQueued {
                    input,
                    origin: MessageOrigin::Review { .. },
                    ..
                } => Some(serde_json::to_string(&input).unwrap()),
                _ => None,
            })
            .collect()
    }
}

fn next_of(result: &ReviewResult) -> &AfterFinding {
    match result {
        ReviewResult::Found { next, .. } => next,
        other => panic!("{other:?}"),
    }
}

#[test]
fn finished_work_is_reviewed_and_the_user_picks_what_gets_fixed() {
    let chat = reviewed_chat(&automatic());
    chat.work(&format!("add a width\n{TWO_PROBLEMS}"));

    let (review, reviewer, result) = chat.reviewed(1);

    let ReviewResult::Found { problems, next } = &result else {
        panic!("{result:?}");
    };
    assert_eq!(problems[0].what, "It crashes");
    assert_eq!(problems[0].place.as_ref().unwrap().line, Some(1));
    assert_eq!(*next, AfterFinding::UserDecides);
    let told = chat.told_reviewer(&reviewer).remove(0);
    for part in [
        "add a width",
        "+fn a() {}",
        "no test command",
        "never report that a step, a check or a test run was skipped",
    ] {
        assert!(told.contains(part), "{told}");
    }
    assert!(chat.sent_by_reviewer().is_empty());

    let nothing = ReviewDecision::FixProblems { picked: vec![] };
    assert_eq!(chat.decide(&review, &nothing), 400);
    let first = ReviewDecision::FixProblems { picked: vec![1] };
    assert_eq!(chat.decide(&review, &first), 200);
    assert_eq!(chat.decide(&review, &first), 409);
    let sent = chat.sent_by_reviewer().remove(0);
    assert!(sent.contains("1. It hangs (b.rs)"), "{sent}");
    assert!(!sent.contains("It crashes"), "{sent}");

    chat.begin_waiting_turn();
    chat.write("a.rs", "fn a() -> u8 { 1 }\n");
    chat.finish_turn();
    wait_for_turn(&chat.client, &chat.thread, false);
    std::thread::sleep(LONG_ENOUGH_TO_START);
    assert_eq!(chat.reviews().latest.unwrap().id, review.id);
}

#[test]
fn problems_are_fixed_automatically_until_the_rounds_run_out() {
    let settings = ReviewSettings {
        after: AfterReview::FixAutomatically,
        most_rounds: MostRounds::try_from(2).unwrap(),
        ..automatic()
    };
    for (second_answer, is_solved) in [(THEN_NOTHING, true), (THEN_AGAIN, false)] {
        let chat = reviewed_chat(&settings);
        chat.work(&format!("add a width\n{ONE_PROBLEM}\n{second_answer}"));
        let (_, first_reviewer, first) = chat.reviewed(1);
        assert_eq!(*next_of(&first), AfterFinding::AgentFixes);

        chat.begin_waiting_turn();
        chat.write("a.rs", "fn a() -> u8 { 1 }\n");
        chat.finish_turn();

        let (_, second_reviewer, second) = chat.reviewed(2);
        assert_eq!(first_reviewer, second_reviewer);
        if is_solved {
            assert_eq!(second, ReviewResult::NothingFound);
        } else {
            assert_eq!(*next_of(&second), AfterFinding::RoundsRanOut);
        }
        assert_eq!(chat.sent_by_reviewer().len(), 1);
    }
}

#[test]
fn a_review_starts_by_itself_only_where_the_user_wants_it() {
    let chat = reviewed_chat(&automatic());
    let choose = |choice: ChatReviewChoice| {
        let path = routes::thread_reviews(&chat.thread.id);
        let saved = chat
            .client
            .put(&path, &json!({ "choice": choice }))
            .unwrap();
        assert_eq!(saved.status, 200, "{}", saved.body);
    };
    choose(ChatReviewChoice::SkipNext);
    chat.work(NOTHING);
    let deadline = Instant::now() + WAIT;
    while chat.reviews().choice != ChatReviewChoice::On {
        assert!(
            Instant::now() < deadline,
            "the skipped review was not used up"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(chat.reviews().latest, None);
    let choices: Vec<ChatReviewChoice> = chat
        .events_of(&chat.thread.id)
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::ReviewChoiceChanged { choice } => Some(choice),
            _ => None,
        })
        .collect();
    assert_eq!(choices, [ChatReviewChoice::SkipNext, ChatReviewChoice::On]);

    chat.ask("what does it do?");
    chat.finish_turn();
    wait_for_turn(&chat.client, &chat.thread, false);
    std::thread::sleep(LONG_ENOUGH_TO_START);
    assert_eq!(chat.reviews().latest, None);

    chat.ask(NOTHING);
    chat.write("b.rs", "fn b() {}\n");
    chat.finish_turn();
    assert_eq!(chat.reviewed(1).2, ReviewResult::NothingFound);
}

#[test]
fn a_missing_review_file_stops_the_review_until_the_user_decides() {
    let chat = reviewed_chat(&ReviewSettings {
        file: RequiredText::new("REVIEW.md"),
        ..automatic()
    });
    chat.work(NOTHING);
    let waiting = chat.review_when(|review| matches!(review.step, ReviewStep::FileMissing { .. }));
    chat.write("RULES.md", "no unclear names\n");
    let file = RequiredText::new("RULES.md").unwrap();

    assert_eq!(
        chat.decide(&waiting, &ReviewDecision::UseFile { file }),
        200
    );

    let (_, reviewer, result) = chat.reviewed(1);
    assert_eq!(result, ReviewResult::NothingFound);
    assert!(chat.told_reviewer(&reviewer)[0].contains("no unclear names"));
}

#[test]
fn an_agent_can_ask_for_a_review_when_the_user_has_the_reviewer_on() {
    let chat = reviewed_chat(&ReviewSettings::default());
    let agent = chat.engine.agent(&chat.thread.id);
    let ask = || {
        agent
            .post(routes::REVIEWS, &json!({ "note": "only the names" }))
            .unwrap()
            .status
    };
    assert_eq!(ask(), 409);
    let asked = ReviewSettings {
        when: ReviewWhen::Asked,
        ..ReviewSettings::default()
    };
    chat.client.put(routes::REVIEW_SETTINGS, &asked).unwrap();
    chat.ask(NOTHING);
    chat.write("a.rs", "fn a() {}\n");
    assert_eq!(ask(), 201);
    assert_eq!(ask(), 409);
    chat.finish_turn();

    let (_, reviewer, result) = chat.reviewed(1);

    assert_eq!(result, ReviewResult::NothingFound);
    assert!(chat.told_reviewer(&reviewer)[0].contains("only the names"));
    let details = chat.client.get(&routes::thread(&reviewer)).unwrap();
    assert_eq!(details.body["settings"]["planMode"], true);
    let role: HelperOf = serde_json::from_value(details.body["helperOf"].clone()).unwrap();
    assert_eq!(role.parent, chat.thread.id);
}

#[test]
fn a_new_message_from_the_user_stops_the_automatic_fixing() {
    let chat = reviewed_chat(&ReviewSettings {
        after: AfterReview::FixAutomatically,
        ..automatic()
    });
    chat.work(ONE_PROBLEM);
    let (review, _, first) = chat.reviewed(1);
    assert_eq!(*next_of(&first), AfterFinding::AgentFixes);
    chat.begin_waiting_turn();
    post(&chat.client, &chat.thread, "stop, do this instead");
    chat.write("a.rs", "fn a() -> u8 { 1 }\n");
    chat.finish_turn();
    chat.begin_waiting_turn();
    chat.finish_turn();
    std::thread::sleep(LONG_ENOUGH_TO_START);

    assert_eq!(chat.reviews().latest.unwrap().id, review.id);
    assert_eq!(chat.sent_by_reviewer().len(), 1);
}

#[test]
fn a_question_queued_during_the_work_only_delays_its_review() {
    let chat = reviewed_chat(&automatic());
    chat.ask(&format!("add a width\n{NOTHING}"));
    post(&chat.client, &chat.thread, "what does it do?");
    chat.write("a.rs", "fn a() {}\n");
    chat.finish_turn();
    chat.begin_waiting_turn();
    chat.finish_turn();

    let (_, reviewer, result) = chat.reviewed(1);

    assert_eq!(result, ReviewResult::NothingFound);
    let told = chat.told_reviewer(&reviewer).remove(0);
    assert!(told.contains("+fn a() {}"), "{told}");
}

#[test]
fn turning_the_reviewer_on_does_not_review_earlier_work() {
    let chat = reviewed_chat(&ReviewSettings::default());
    chat.work("add a width");
    std::thread::sleep(LONG_ENOUGH_TO_START);
    let saved = chat
        .client
        .put(routes::REVIEW_SETTINGS, &automatic())
        .unwrap();
    assert_eq!(saved.status, 200, "{}", saved.body);

    chat.ask("what does it do?");
    chat.finish_turn();
    std::thread::sleep(LONG_ENOUGH_TO_START);

    assert_eq!(chat.reviews().latest, None);
}

#[test]
fn each_task_is_reviewed_with_its_own_request_and_test_result() {
    let chat = reviewed_chat(&ReviewSettings {
        when: ReviewWhen::Asked,
        ..ReviewSettings::default()
    });
    let agent = chat.engine.agent(&chat.thread.id);
    let ask = || agent.post(routes::REVIEWS, &json!({})).unwrap().status;
    chat.work("the first task");
    chat.ask(&format!("the second task\n{NOTHING}"));
    chat.finish_turn();
    chat.ask("go on");
    chat.write("b.rs", "fn b() {}\n");
    chat.ran(
        "run-1",
        "cargo test",
        0,
        "test result: ok. 3 passed; 0 failed; 0 ignored;",
    );
    chat.finish_turn();
    chat.ask(&format!("review it\n{NOTHING}"));
    assert_eq!(ask(), 201);
    chat.finish_turn();

    let (_, reviewer, _) = chat.reviewed(1);

    let told = chat.told_reviewer(&reviewer).remove(0);
    assert!(told.contains("the second task"), "{told}");
    assert!(told.contains("fn b()"), "{told}");
    assert!(told.contains("`cargo test` passed"), "{told}");
    assert!(!told.contains("the first task"), "{told}");
    assert!(!told.contains("fn a()"), "{told}");
}

#[test]
fn a_review_asked_for_in_a_stopped_turn_never_starts_later() {
    let chat = reviewed_chat(&ReviewSettings {
        when: ReviewWhen::Asked,
        ..ReviewSettings::default()
    });
    let agent = chat.engine.agent(&chat.thread.id);
    let ask = || agent.post(routes::REVIEWS, &json!({})).unwrap().status;
    let choose = |choice: ChatReviewChoice| {
        let path = routes::thread_reviews(&chat.thread.id);
        chat.client
            .put(&path, &json!({ "choice": choice }))
            .unwrap();
    };
    chat.ask(NOTHING);
    choose(ChatReviewChoice::Off);
    assert_eq!(ask(), 409);
    choose(ChatReviewChoice::On);
    assert_eq!(ask(), 201);
    chat.client
        .post(&routes::thread_stop(&chat.thread.id), &json!({}))
        .unwrap();

    let ended = chat.review_when(|review| matches!(review.step, ReviewStep::CouldNotStart { .. }));
    chat.client
        .post(&routes::thread_resume(&chat.thread.id), &json!({}))
        .unwrap();
    chat.work(NOTHING);
    std::thread::sleep(LONG_ENOUGH_TO_START);
    assert_eq!(chat.reviews().latest.unwrap(), ended);

    choose(ChatReviewChoice::SkipNext);
    assert_eq!(ask(), 409);
    assert_eq!(ask(), 201);
}

#[test]
fn a_skipped_task_stays_skipped_even_when_its_agent_asks_for_a_review() {
    let chat = reviewed_chat(&automatic());
    let skip = json!({ "choice": ChatReviewChoice::SkipNext });
    chat.client
        .put(&routes::thread_reviews(&chat.thread.id), &skip)
        .unwrap();
    chat.ask(NOTHING);
    chat.write("a.rs", "fn a() {}\n");
    let agent = chat.engine.agent(&chat.thread.id);
    let asked = agent.post(routes::REVIEWS, &json!({})).unwrap();
    assert_eq!(asked.status, 409, "{}", asked.body);
    chat.finish_turn();
    chat.choice_when(ChatReviewChoice::On);
    std::thread::sleep(LONG_ENOUGH_TO_START);

    assert_eq!(chat.reviews().latest, None);

    chat.ask(NOTHING);
    chat.write("b.rs", "fn b() {}\n");
    chat.finish_turn();
    chat.reviewed(1);
}

#[test]
fn turning_reviews_off_stops_the_automatic_rounds() {
    let chat = reviewed_chat(&ReviewSettings {
        after: AfterReview::FixAutomatically,
        ..automatic()
    });
    chat.work(ONE_PROBLEM);
    let (review, _, _) = chat.reviewed(1);
    chat.begin_waiting_turn();
    let off = json!({ "choice": ChatReviewChoice::Off });
    chat.client
        .put(&routes::thread_reviews(&chat.thread.id), &off)
        .unwrap();
    chat.write("a.rs", "fn a() -> u8 { 1 }\n");
    chat.finish_turn();
    std::thread::sleep(LONG_ENOUGH_TO_START);

    assert_eq!(chat.reviews().latest.unwrap().id, review.id);
}

#[test]
fn a_review_file_that_is_too_large_says_why_the_review_did_not_start() {
    let chat = reviewed_chat(&ReviewSettings {
        file: RequiredText::new("REVIEW.md"),
        ..automatic()
    });
    chat.write("REVIEW.md", &"long ".repeat(20_000));
    chat.work(NOTHING);

    let review = chat.review_when(|review| matches!(review.step, ReviewStep::CouldNotStart { .. }));

    assert!(format!("{:?}", review.step).contains("64 KB"));
}
