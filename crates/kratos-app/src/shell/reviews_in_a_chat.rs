use gpui::{Entity, TestAppContext, VisualTestContext};
use kratos_protocol::{
    AfterFinding, AfterReview, CappedText, Helper, HelperId, HelperMessageDirection, MessageId,
    MessageInput, MessageOrigin, MostRounds, RequiredText, Review, ReviewDecision, ReviewId,
    ReviewSettings, ReviewStep, ReviewWhen, ThreadEventBody,
};
use serde_json::{Value, json};

use super::{
    Shell,
    keeping_focus::tests::{assert_keyboard_works, assert_shortcuts_work},
    long_thread::settle,
    own_helpers::{CHAT, begins_a_turn, click, has, hear, wait_until, with_engine},
};
use crate::{
    engine::fake::FakeEngine,
    helper_tiles::Waits,
    live::Part,
    review::samples::{found, review},
    reviewer_settings::samples::overview,
    settings_page::Section,
    threads::{Entry, Place},
};

const REVIEW: &str = "/api/threads/t/reviews/review-1";
const CHOICE: &str = "/api/threads/t/reviews";
const SETTINGS: &str = "/api/review-settings";
const PROJECT_FILE: &str = "/api/workspaces/w/review-file";

fn changed(review: Review) -> ThreadEventBody {
    ThreadEventBody::ReviewChanged { review }
}

fn missing() -> ThreadEventBody {
    let file = RequiredText::new("docs/REVIEW.md").expect("a path");
    changed(review(1, ReviewStep::FileMissing { file }))
}

fn latest(review: &Review) -> Value {
    json!({ "choice": "on", "latest": review })
}

fn bodies(engine: &FakeEngine, path: &str) -> Vec<String> {
    let sent = engine.sent_to(path).into_iter();
    sent.filter(|body| !body.is_empty()).collect()
}

fn reviewer() -> HelperId {
    HelperId::new("rev".into())
}

fn reviewer_starts() -> [ThreadEventBody; 2] {
    [
        ThreadEventBody::HelperStarted {
            helper: Helper {
                id: reviewer(),
                name: RequiredText::new("Reviewer").expect("a name"),
                launched_by: None,
            },
        },
        ThreadEventBody::HelperMessaged {
            helper_id: reviewer(),
            direction: HelperMessageDirection::ToHelper,
            text: CappedText::new("Check the change.", 4096),
        },
    ]
}

fn queued(origin: MessageOrigin, text: &str) -> ThreadEventBody {
    ThreadEventBody::MessageQueued {
        message_id: MessageId::new("m".into()),
        input: vec![MessageInput::Text {
            text: RequiredText::new(text).expect("words"),
        }],
        origin,
    }
}

fn reviews_with(when: ReviewWhen) -> kratos_protocol::ReviewOverview {
    let mut reviews = overview(when);
    reviews.settings.after = AfterReview::FixAutomatically;
    reviews
}

fn show_reviews(shell: &Entity<Shell>, when: ReviewWhen, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.show_reviews(Ok(reviews_with(when)));
        cx.notify();
    });
    settle(cx);
}

fn waits_for_fixes(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| {
        let thread = shell.thread(CHAT).expect("the chat");
        let tiles = shell.with_reviewer_waiting(thread, Vec::new());
        tiles
            .iter()
            .any(|tile| tile.waits == Waits::Fixes { round: 1, most: 2 })
    })
}

#[gpui::test]
fn only_the_ticked_problems_are_sent(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let sent = found(1, AfterFinding::SentToAgent { picked: vec![1] });
    engine.answer(REVIEW, 200, &latest(&sent));
    hear(
        &shell,
        CHAT,
        [changed(found(1, AfterFinding::UserDecides))],
        cx,
    );
    click("review-problem-0", cx);
    click("fix-problems", cx);
    wait_until(&shell, cx, |shell| {
        let (_, review) = shell
            .thread(CHAT)
            .and_then(|chat| chat.newest_review())
            .expect("one");
        !review.waits_for_decision()
    });
    let bodies = bodies(&engine, REVIEW);
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("[1]"), "{bodies:?}");
    assert!(!has("fix-problems", cx));
    assert_keyboard_works(&shell, "Ask agent to fix", cx);
    assert_shortcuts_work(&shell, "Ask agent to fix", cx);
}

#[gpui::test]
fn the_keyboard_works_after_a_review_is_left_as_it_is(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let left = found(1, AfterFinding::LeftAsIs);
    engine.answer(REVIEW, 200, &latest(&left));
    let asks = found(1, AfterFinding::UserDecides);
    hear(&shell, CHAT, [changed(asks)], cx);
    click("leave-as-is", cx);
    wait_until(&shell, cx, |shell| {
        let newest = shell.thread(CHAT).and_then(|chat| chat.newest_review());
        newest.is_some_and(|(_, review)| !review.waits_for_decision())
    });
    assert!(!has("leave-as-is", cx));
    assert_keyboard_works(&shell, "Leave it as it is", cx);
    assert_shortcuts_work(&shell, "Leave it as it is", cx);
}

#[gpui::test]
fn no_ticked_problem_sends_nothing(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    hear(
        &shell,
        CHAT,
        [changed(found(1, AfterFinding::UserDecides))],
        cx,
    );
    click("review-problem-0", cx);
    click("review-problem-1", cx);
    click("fix-problems", cx);
    assert!(engine.sent_to(REVIEW).is_empty());
}

#[gpui::test]
fn a_decision_that_did_not_arrive_can_be_made_again(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(REVIEW, 500, &json!({ "error": "no" }));
    hear(
        &shell,
        CHAT,
        [changed(found(1, AfterFinding::UserDecides))],
        cx,
    );
    click("leave-as-is", cx);
    wait_until(&shell, cx, |shell| {
        let newest = shell.thread(CHAT).and_then(|chat| chat.newest_review());
        newest.is_some_and(|(_, review)| review.why_not_submitted().is_some())
    });
    assert!(has("review-not-sent", cx) && has("leave-as-is", cx));
}

#[gpui::test]
fn an_older_review_can_no_longer_be_decided(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    hear(
        &shell,
        CHAT,
        [changed(found(1, AfterFinding::UserDecides))],
        cx,
    );
    assert!(has("fix-problems", cx));
    begins_a_turn(&shell, CHAT, cx);
    hear(
        &shell,
        CHAT,
        [changed(found(2, AfterFinding::AgentFixes))],
        cx,
    );
    assert!(!has("fix-problems", cx));
}

#[gpui::test]
fn a_missing_file_waits_for_the_user(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let started = review(1, ReviewStep::StartsAfterTurn);
    engine.answer(REVIEW, 200, &latest(&started));
    hear(&shell, CHAT, [missing()], cx);
    assert!(has("choose-review-file", cx));
    click("review-without-file", cx);
    wait_until(&shell, cx, |shell| {
        let newest = shell.thread(CHAT).and_then(|chat| chat.newest_review());
        newest.is_some_and(|(_, review)| review.missing_file().is_none())
    });
    assert!(bodies(&engine, REVIEW)[0].contains("reviewWithoutFile"));
    assert!(!has("review-without-file", cx));
}

#[gpui::test]
fn a_file_picked_for_a_review_shows_in_settings(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    show_reviews(&shell, ReviewWhen::Asked, cx);
    hear(&shell, CHAT, [missing()], cx);
    let mut own = json!(overview(ReviewWhen::Asked));
    own["projectFiles"] = json!([{ "workspaceId": "w", "file": "docs/NEW.md" }]);
    engine.answer(SETTINGS, 200, &own);
    let goes_on = found(1, AfterFinding::UserDecides);
    engine.answer(REVIEW, 200, &latest(&goes_on));
    shell.update(cx, |shell, cx| {
        let entry = shell.thread(CHAT).and_then(|chat| chat.newest_review());
        let entry = entry.expect("a review").0;
        let file = RequiredText::new("docs/NEW.md").expect("a path");
        shell.decide_missing_file(CHAT, entry, ReviewDecision::UseFile { file }, cx);
    });
    let project = kratos_protocol::WorkspaceId::new("w".into());
    wait_until(&shell, cx, |shell| {
        shell.settings.reviewer.file_of(&project) == Some("docs/NEW.md")
    });
}

#[gpui::test]
fn a_long_missing_file_leaves_room_for_the_buttons(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let long = "docs/WHAT-WE-ALWAYS-CARE-ABOUT.md";
    let file = RequiredText::new(long).expect("a path");
    cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(900.)));
    hear(
        &shell,
        CHAT,
        [changed(review(1, ReviewStep::FileMissing { file }))],
        cx,
    );
    let title = cx.debug_bounds("alert-title").expect("the title");
    let choose = cx.debug_bounds("choose-review-file").expect("a button");
    let without = cx.debug_bounds("review-without-file").expect("a button");
    let alert = cx.debug_bounds("alert").expect("the alert");
    assert!(title.right() <= choose.left(), "{title:?} {choose:?}");
    assert!(without.right() <= alert.right(), "{without:?} {alert:?}");
}

#[gpui::test]
fn the_reviewers_own_messages_are_not_repeated_in_the_chat(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let reviewing = ReviewStep::Reviewing {
        reviewer: kratos_protocol::ThreadId::new("rev".into()),
    };
    hear(&shell, CHAT, [changed(review(1, reviewing))], cx);
    hear(&shell, CHAT, reviewer_starts(), cx);
    let origin = MessageOrigin::Review {
        review_id: ReviewId::new("review-1".into()),
    };
    let request = queued(origin, "[Kratos's reviewer checked the change]");
    hear(&shell, CHAT, [request], cx);
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(CHAT).expect("the chat");
        let last = chat.entries.last();
        let Some(Entry::Agent(turn)) = last else {
            panic!("the request was shown as the user's words");
        };
        let is_talk = |part: &Part| matches!(part, Part::Talk(_));
        assert!(!turn.live.parts.iter().any(is_talk));
        assert!(chat.helpers.get(&reviewer()).is_some(), "its tile stays");
    });
}

#[gpui::test]
fn the_reviewer_looks_again_until_the_user_speaks(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    show_reviews(&shell, ReviewWhen::FilesChanged, cx);
    hear(&shell, CHAT, reviewer_starts(), cx);
    hear(
        &shell,
        CHAT,
        [changed(found(1, AfterFinding::AgentFixes))],
        cx,
    );
    begins_a_turn(&shell, CHAT, cx);
    assert!(waits_for_fixes(&shell, cx));
    let new_task = queued(MessageOrigin::User, "Do something else.");
    hear(&shell, CHAT, [new_task], cx);
    assert!(!waits_for_fixes(&shell, cx));
}

#[gpui::test]
fn the_chat_offers_a_choice_only_when_reviews_start_by_themselves(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(
        CHOICE,
        200,
        &json!({ "choice": "skipNext", "latest": null }),
    );
    show_reviews(&shell, ReviewWhen::Asked, cx);
    assert!(!has("review-choice", cx));
    show_reviews(&shell, ReviewWhen::FilesChanged, cx);
    click("review-choice", cx);
    click("review-choice-skipNext", cx);
    wait_until(&shell, cx, |shell| {
        !bodies(&engine, CHOICE).is_empty()
            && shell.thread(CHAT).is_some_and(|chat| {
                chat.review_choice == kratos_protocol::ChatReviewChoice::SkipNext
            })
    });
    assert_eq!(bodies(&engine, CHOICE), [r#"{"choice":"skipNext"}"#]);
    let used_up = ThreadEventBody::ReviewChoiceChanged {
        choice: kratos_protocol::ChatReviewChoice::On,
    };
    hear(&shell, CHAT, [used_up], cx);
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(CHAT).expect("the chat");
        assert_eq!(chat.review_choice, kratos_protocol::ChatReviewChoice::On);
    });
}

#[gpui::test]
fn the_reviewers_settings_are_saved(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let saved = |settings: &ReviewSettings| {
        let mut saved = overview(ReviewWhen::Never);
        saved.settings = settings.clone();
        json!(saved)
    };
    let asked = ReviewSettings {
        when: ReviewWhen::Asked,
        after: AfterReview::ShowFirst,
        ..ReviewSettings::default()
    };
    let fixes = ReviewSettings {
        after: AfterReview::FixAutomatically,
        ..asked.clone()
    };
    let more = ReviewSettings {
        most_rounds: MostRounds::try_from(3).expect("three"),
        ..fixes.clone()
    };
    engine.answer(SETTINGS, 200, &saved(&asked));
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helper_models(Ok(kratos_protocol::HelperModels::default()));
        shell.show_reviews(Ok(overview(ReviewWhen::Never)));
        shell.settings.section = Section::Agents;
        shell.navigate_to(Place::Settings, window, cx);
    });
    settle(cx);
    click("reviewer", cx);
    assert!(has("review-off", cx) && !has("reviewer-told", cx));
    click("review-asked", cx);
    wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == 1);
    click("reviewer-told", cx);
    assert!(has("reviewer-instructions", cx));
    assert!(!has("more-rounds", cx), "rounds only matter when it fixes");
    engine.answer(SETTINGS, 200, &saved(&fixes));
    click("review-fix", cx);
    wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == 2);
    settle(cx);
    engine.answer(SETTINGS, 200, &saved(&more));
    click("more-rounds", cx);
    wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == 3);
    let sent = bodies(&engine, SETTINGS).into_iter();
    let sent: Vec<ReviewSettings> = sent
        .map(|body| serde_json::from_str(&body).expect("settings"))
        .collect();
    assert_eq!(sent, [asked, fixes, more]);
}

#[gpui::test]
fn a_long_review_file_name_never_pushes_remove_away(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let mut long = overview(ReviewWhen::Asked);
    let name = format!("docs/{}.md", "what-we-care-about-".repeat(12));
    long.settings.file = RequiredText::new(&name);
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helper_models(Ok(kratos_protocol::HelperModels::default()));
        shell.show_reviews(Ok(long));
        shell.settings.section = Section::Agents;
        shell.navigate_to(Place::Settings, window, cx);
    });
    cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(900.)));
    settle(cx);
    click("reviewer", cx);
    let name = cx.debug_bounds("review-file").expect("the name");
    let remove = cx.debug_bounds("remove-review-file").expect("Remove");
    assert!(name.right() <= remove.left(), "{name:?} {remove:?}");
    assert!(remove.right() <= gpui::px(760.), "{remove:?}");
}

#[gpui::test]
fn a_project_can_go_back_to_the_shared_review_file(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let project = json!({
        "workspaceId": "w", "testCommand": { "from": "unknown" }, "runWhen": "asked",
    });
    engine.answer("/api/project-tests", 200, &json!([project]));
    engine.answer(PROJECT_FILE, 200, &json!(overview(ReviewWhen::Asked)));
    let mut own = json!(overview(ReviewWhen::Asked));
    own["projectFiles"] = json!([{ "workspaceId": "w", "file": "docs/REVIEW.md" }]);
    let own = serde_json::from_value(own).expect("an overview");
    shell.update_in(cx, |shell, window, cx| {
        shell.show_reviews(Ok(own));
        shell.show_projects(window, cx);
    });
    for _ in 0..200 {
        settle(cx);
        if has("project-0", cx) {
            break;
        }
    }
    click("project-0", cx);
    click("review-file-same", cx);
    wait_until(&shell, cx, |_| !bodies(&engine, PROJECT_FILE).is_empty());
    assert_eq!(bodies(&engine, PROJECT_FILE), ["{}"]);
}
