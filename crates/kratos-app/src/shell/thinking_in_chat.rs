use std::time::{Duration, SystemTime};

use gpui::{Entity, TestAppContext, VisualTestContext, point, px};
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, ItemStatus, LiveUpdate, Seq, ThreadEvent,
    ThreadEventBody, ThreadId as Remote, Timestamp, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
};

use super::{
    RunMode, Shell,
    long_thread::{open_threads, scroll_at, settle, start_turn, word},
};
use crate::{
    lift::in_tests::keep_pictures,
    motion,
    perf::{Counted, Counts, work_done_by},
    threads::Thread,
};

fn turn() -> TurnId {
    TurnId::new("turn".into())
}

fn event(ago: Duration, event: ThreadEventBody) -> Followed {
    Followed::Event(ThreadEvent {
        thread_id: Remote::new("t".into()),
        seq: Seq::new(1),
        at: Timestamp::at(SystemTime::now() - ago).expect("a time"),
        event,
    })
}

fn began(ago: Duration) -> Followed {
    let origin = TurnOrigin::Messages;
    let turn_id = turn();
    event(ago, ThreadEventBody::TurnStarted { turn_id, origin })
}

fn thinks(heading: Option<&str>) -> Followed {
    Followed::Live(LiveUpdate::Thinking {
        turn_id: turn(),
        heading: heading.map(str::to_owned),
    })
}

fn command(status: ItemStatus) -> AgentItem {
    AgentItem::Command {
        id: "c1".into(),
        command: "cargo build".into(),
        purpose: CommandPurpose::Run,
        cwd: None,
        status,
        exit_code: None,
        output: CappedText::new("", 0),
        tests: None,
    }
}

fn runs_a_command() -> [Followed; 2] {
    [
        Followed::Live(LiveUpdate::ItemStarted {
            turn_id: turn(),
            item: command(ItemStatus::InProgress),
            reason: None,
        }),
        completed(command(ItemStatus::Completed)),
    ]
}

fn completed(item: AgentItem) -> Followed {
    let body = ThreadEventBody::ItemCompleted {
        turn_id: turn(),
        item,
        reason: None,
    };
    event(Duration::ZERO, body)
}

fn ended(thought_ms: u64) -> Followed {
    let body = ThreadEventBody::TurnCompleted {
        turn_id: turn(),
        outcome: TurnOutcome::Completed,
        changes: TurnChanges::default(),
        context: None,
        thought_ms,
    };
    event(Duration::ZERO, body)
}

fn hear(
    shell: &Entity<Shell>,
    batch: impl IntoIterator<Item = Followed>,
    cx: &mut VisualTestContext,
) {
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(0, batch.into_iter().collect(), cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn has(name: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(name).is_some()
}

fn sent(messages: usize, cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [messages]);
    start_turn(&shell, 0, cx);
    shell.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    (shell, cx)
}

fn thought_for(ago: Duration, cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    hear(&shell, [began(ago), thinks(None)], cx);
    (shell, cx)
}

#[gpui::test]
fn thinking_shows_in_the_chat_at_once_and_only_there(cx: &mut TestAppContext) {
    let (shell, cx) = sent(30, cx);
    let note = cx.debug_bounds("thinking").expect("it shows at once");
    let line = cx.debug_bounds("live-line").expect("the line it is on");
    assert!(line.contains(&note.center()), "{note:?} {line:?}");
    let answer = cx.debug_bounds("entry-30").expect("the answer");
    assert!(answer.contains(&line.center()), "{answer:?} {line:?}");
    assert!(has("live-dot", cx) && !has("live-count", cx));
    hear(
        &shell,
        [began(Duration::ZERO), thinks(Some("Planning edits"))],
        cx,
    );
    assert!(has("thinking", cx) && has("live-clock", cx));
    shell.read_with(cx, |shell, _| {
        let turn = shell
            .thread(0)
            .and_then(|thread| thread.turns().next_back());
        assert_eq!(turn.expect("a turn").live.thinking.words, "Planning edits");
    });
}

#[gpui::test]
fn the_line_scrolls_away_with_the_chat_and_is_never_pinned(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = sent(30, cx);
    settle(cx);
    assert!(has("live-line", cx));
    scroll_at(point(px(800.), px(300.)), 6_000., cx);
    settle(cx);
    assert!(!has("live-line", cx) && !has("live-words", cx));
    shell.update(cx, |shell, cx| {
        shell.jump_to_newest(0);
        cx.notify();
    });
    settle(cx);
    motion::let_a_beat_pass(cx);
    assert!(has("thinking", cx));
}

#[gpui::test]
fn a_step_takes_the_place_of_thinking_on_the_same_line(cx: &mut TestAppContext) {
    let (shell, cx) = thought_for(Duration::ZERO, cx);
    settle(cx);
    let line = cx.debug_bounds("live-line").expect("the line");
    let [starts, ends] = runs_a_command();
    hear(&shell, [starts], cx);
    assert!(!has("thinking", cx) && has("live-words", cx));
    assert_eq!(cx.debug_bounds("live-line"), Some(line), "nothing jumps");
    hear(&shell, [ends], cx);
    assert!(has("thinking", cx), "it thinks about what came out");
    assert_eq!(cx.debug_bounds("live-line"), Some(line));
}

#[gpui::test]
fn opened_named_thoughts_and_steps_are_one_flat_list(cx: &mut TestAppContext) {
    let (shell, cx) = thought_for(Duration::ZERO, cx);
    hear(&shell, [thinks(Some("Planning edits"))], cx);
    hear(&shell, runs_a_command(), cx);
    hear(&shell, [thinks(Some("Reading the result"))], cx);
    assert!(!has("past-thought-2-0", cx) && !has("call-2-1", cx));
    let line = cx.debug_bounds("live-line").expect("the line");
    cx.simulate_click(line.center(), gpui::Modifiers::none());
    settle(cx);
    let [thought, call, now] = ["past-thought-2-0", "call-2-1", "thinking-now"]
        .map(|name| cx.debug_bounds(name).unwrap_or_else(|| panic!("{name}")));
    assert!(thought.bottom() <= call.top() && call.bottom() <= now.top());
    assert!(thought.left() > line.left(), "only the indent shows it");
    assert_eq!(thought.left(), call.left());
    let line = cx.debug_bounds("live-line").expect("the line");
    cx.simulate_click(line.center(), gpui::Modifiers::none());
    settle(cx);
    assert!(!has("past-thought-2-0", cx) && !has("thinking-now", cx));
}

#[gpui::test]
fn a_short_think_leaves_nothing_behind(cx: &mut TestAppContext) {
    let (shell, cx) = thought_for(Duration::from_millis(900), cx);
    hear(&shell, [word("m1", "Yes, it does.")], cx);
    assert!(!has("thinking", cx) && !has("thought", cx));
    hear(&shell, [ended(900)], cx);
    settle(cx);
    assert!(!has("thinking", cx) && !has("thought", cx));
}

#[gpui::test]
fn a_long_think_stays_as_a_line_above_the_reply(cx: &mut TestAppContext) {
    let (shell, cx) = thought_for(Duration::from_secs(4), cx);
    assert!(has("thinking", cx));
    let line = cx.debug_bounds("live-line").expect("it thinks");
    hear(&shell, [word("m1", "Both panes load it too late.")], cx);
    assert!(!has("thinking", cx));
    let settled = cx.debug_bounds("thought").expect("the line it leaves");
    assert_eq!(settled.size.height, line.size.height);
    hear(&shell, [ended(4_000)], cx);
    settle(cx);
    let thought = cx.debug_bounds("thought").expect("it stays");
    let copy = cx.debug_bounds("action-2-0").expect("the copy button");
    assert!(thought.bottom() < copy.top(), "{thought:?} {copy:?}");
}

fn read_back(thought_ms: u64, cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let reply = completed(AgentItem::Message {
        id: "m1".into(),
        text: "Both panes load it too late.".into(),
    });
    let hour = Duration::from_secs(3_600);
    hear(&shell, [began(hour), reply, ended(thought_ms)], cx);
    settle(cx);
    (shell, cx)
}

#[gpui::test]
fn a_think_that_was_written_down_is_still_there_after_a_restart(cx: &mut TestAppContext) {
    let (shell, cx) = read_back(65_400, cx);
    assert!(has("thought", cx));
    shell.read_with(cx, |shell, _| {
        let turn = shell
            .thread(0)
            .and_then(|thread| thread.turns().next_back());
        let thought = turn.expect("a turn").live.thinking.thought;
        assert_eq!(thought.worth_a_line(), Some(Duration::from_millis(65_400)));
    });
}

#[gpui::test]
fn a_short_or_unknown_think_read_back_shows_nothing(cx: &mut TestAppContext) {
    for thought_ms in [0, 1_999] {
        let (_, cx) = read_back(thought_ms, cx);
        assert!(!has("thought", cx), "{thought_ms} ms");
    }
}

#[gpui::test]
fn a_turn_with_steps_folds_its_think_into_worked_for(cx: &mut TestAppContext) {
    let (shell, cx) = thought_for(Duration::from_secs(5), cx);
    hear(&shell, runs_a_command(), cx);
    assert!(!has("thought", cx), "it is with the steps");
    hear(&shell, [word("m1", "It builds."), ended(5_000)], cx);
    settle(cx);
    assert!(!has("thought", cx) && !has("thinking", cx));
    let fold = cx.debug_bounds("steps").expect("worked for");
    cx.simulate_click(fold.center(), gpui::Modifiers::none());
    settle(cx);
    let fold = cx.debug_bounds("steps").expect("worked for");
    let thought = cx.debug_bounds("thought").expect("it opens with the steps");
    assert!(fold.bottom() <= thought.top());
}

fn writes_calmly(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, _| shell.mode = RunMode::Live);
}

fn is_revealing(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| {
        shell.thread(0).is_some_and(Thread::is_revealing)
    })
}

fn beats(count: usize, cx: &mut VisualTestContext) -> Counts {
    work_done_by(|| (0..count).for_each(|_| motion::let_a_beat_pass(cx)))
}

#[gpui::test]
fn thinking_keeps_its_place_until_the_first_word_shows(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = thought_for(Duration::ZERO, cx);
    writes_calmly(&shell, cx);
    hear(&shell, [word("m1", "Yes, it saves every time.")], cx);
    assert!(has("thinking", cx), "no word is out yet");
    let mut frames = 0;
    while has("thinking", cx) && frames < 60 {
        beats(1, cx);
        frames += 1;
    }
    assert!((2..60).contains(&frames), "{frames} frames");
    assert!(is_revealing(&shell, cx));
}

#[gpui::test]
fn the_chat_rests_once_the_last_word_has_eased_in(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = thought_for(Duration::ZERO, cx);
    writes_calmly(&shell, cx);
    hear(&shell, [word("m1", "Yes, it does.")], cx);
    let mut frames = 0;
    while is_revealing(&shell, cx) && frames < 240 {
        beats(1, cx);
        frames += 1;
    }
    assert!((26..240).contains(&frames), "{frames} frames");
    settle(cx);
    let _kept = keep_pictures();
    cx.update(|window, _| window.refresh());
    std::thread::sleep(Duration::from_millis(450));
    settle(cx);
    assert_eq!(beats(5, cx).of(Counted::TranscriptRender), 0);
}

#[gpui::test]
fn words_nobody_sees_do_not_keep_the_chat_moving(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [60]);
    start_turn(&shell, 0, cx);
    writes_calmly(&shell, cx);
    hear(&shell, [word("m1", "Reading the panes.")], cx);
    scroll_at(point(px(800.), px(300.)), 4_000., cx);
    settle(cx);
    hear(&shell, [word("m1", " And the sidebar, too.")], cx);
    beats(2, cx);
    assert!(!is_revealing(&shell, cx));
}

#[gpui::test]
fn less_motion_means_a_still_note_that_shows_at_once(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    cx.update(|cx| cx.set_reduce_motion(true));
    let (_shell, cx) = sent(4, cx);
    settle(cx);
    assert!(has("thinking", cx));
    let _kept = keep_pictures();
    cx.update(|window, _| window.refresh());
    std::thread::sleep(Duration::from_millis(450));
    settle(cx);
    assert_eq!(beats(5, cx).of(Counted::TranscriptRender), 0);
}
