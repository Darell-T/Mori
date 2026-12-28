use std::time::Duration;

use gpui::{
    Entity, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, point, px, size,
};

use kratos_api_client::Followed;
use kratos_protocol::{ThreadEventBody, TurnChanges, TurnId, TurnOutcome};

use super::{
    Shell,
    long_thread::{open, open_threads, settle, start_turn, word},
    session_card::tests::repo_on,
};
use crate::{
    agent::Turn,
    compacted::ContextSize,
    lift::in_tests::keep_pictures,
    live::{End, Part, StepState, sample_event},
    motion,
    perf::{Counted, Counts, work_done_by},
    provider::Model,
    side_panel::PanelTab,
    sidebar::{PointedAt, Pointer},
    threads::{ContextLevel, Entry, ProjectPlace, Thread, ThreadId, WorkspaceTarget},
};

mod timings;

const LONG_CHAT: usize = 200;
const LONG_TURN_BLOCKS: usize = 500;
const BLOCKS_IN_A_REPLY: usize = 4;
const MINUTE: Duration = Duration::from_secs(60);
const REPLY_BLOCKS: &str = "### Moving the drag state\n\n\
I moved the **resize handler** into `panes.rs`, so the sidebar and the terminal share one state.\n\n\
```rust\n\
fn resize_pane(&mut self, position: Point<Pixels>) {\n    \
    let width = f32::from(position.x).clamp(MIN_WIDTH, MAX_WIDTH);\n    \
    if width != self.width {\n        \
        self.width = width;\n    \
    }\n\
}\n\
```\n\n\
The old copy in `sidebar.rs` is gone and *nothing* else reads the field.";

fn long_turn(id: ThreadId) -> Thread {
    let mut turn = Turn::live();
    turn.live.parts = (0..LONG_TURN_BLOCKS / BLOCKS_IN_A_REPLY)
        .flat_map(|number| {
            [
                Part::Command {
                    id: format!("command-{number}"),
                    command: format!("cargo test -p kratos-app case_{number}"),
                    purpose: kratos_protocol::CommandPurpose::Run,
                    output: "test result: ok. 212 passed; 0 failed\n".repeat(20).into(),
                    state: StepState::Done,
                },
                Part::Reply {
                    id: format!("reply-{number}"),
                    text: REPLY_BLOCKS.into(),
                },
            ]
        })
        .collect();
    turn.live.end = Some(End::Done);
    let mut thread = Thread::new(id, "One long turn".into(), Model::default());
    thread.entries = vec![
        Entry::You {
            text: "Move the resize handler.".into(),
            files: Vec::new(),
        },
        Entry::Agent(turn),
    ];
    thread
}

fn next_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn drawn_again(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Counts {
    work_done_by(|| {
        shell.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    })
}

fn within(counts: &Counts, counted: Counted, baseline: std::ops::RangeInclusive<usize>) {
    let done = counts.of(counted);
    assert!(
        baseline.contains(&done),
        "{counted:?} ran {done} times, outside its {baseline:?} baseline"
    );
}

#[gpui::test]
fn a_live_line_tick_draws_no_shell_and_no_transcript(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    start_turn(&shell, 0, cx);
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(0, vec![word("streaming", "Reading the panes.")], cx);
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds("live-line").is_some());
    let _kept = keep_pictures();
    settle(cx);
    let tick = work_done_by(|| {
        cx.executor().advance_clock(motion::EACH_BEAT);
        cx.run_until_parked();
    });
    tick.report("one live-line animation tick");
    assert!(tick.of(Counted::LiveLineRender) > 0);
    assert_eq!(tick.of(Counted::ShellRender), 0);
    assert_eq!(tick.of(Counted::TranscriptRender), 0);
}

#[gpui::test]
fn a_scroll_frame_reads_its_markdown_again(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [LONG_CHAT]);
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(800.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(600.))),
        ..Default::default()
    });
    motion::advance(Duration::from_millis(8));
    let frame = work_done_by(|| next_frame(cx));
    frame.report("one scroll frame of a 200-entry chat, no new text");
    assert_eq!(frame.of(Counted::ShellRender), 0);
    within(&frame, Counted::TranscriptRender, 1..=1);
}

fn followed_off_screen(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    async_channel::Sender<Followed>,
    &mut VisualTestContext,
) {
    let (shell, cx) = open_threads(cx, [30, 30]);
    start_turn(&shell, 1, cx);
    let (news, followed) = async_channel::unbounded();
    shell.update(cx, |shell, cx| shell.follow_live(1, followed, cx));
    settle(cx);
    (shell, news, cx)
}

fn hearing(
    news: &async_channel::Sender<Followed>,
    batch: impl IntoIterator<Item = Followed>,
    cx: &mut VisualTestContext,
) -> Counts {
    work_done_by(|| {
        for followed in batch {
            news.try_send(followed).expect("the chat is followed");
        }
        cx.run_until_parked();
    })
}

fn words() -> [Followed; 3] {
    ["Reading ", "the ", "panes."].map(|text| word("streaming", text))
}

#[gpui::test]
fn words_in_a_chat_off_screen_draw_nothing_and_wait_there(cx: &mut TestAppContext) {
    let (shell, news, cx) = followed_off_screen(cx);
    let batch = hearing(&news, words(), cx);
    batch.report("one live batch for a chat that is off screen");
    assert_eq!(batch, Counts::default());
    let said = shell.read_with(cx, |shell, _| {
        let thread = shell.thread(1).expect("the chat");
        thread.last_reply().map(str::to_owned)
    });
    assert_eq!(said.as_deref(), Some("Reading the panes."));
    open(&shell, 1, cx);
    let batch = hearing(&news, words(), cx);
    assert!(batch.of(Counted::ShellRender) > 0, "it is on screen now");
}

#[gpui::test]
fn a_chat_off_screen_that_ends_or_shows_its_words_beside_the_sidebar_is_drawn(
    cx: &mut TestAppContext,
) {
    let (shell, news, cx) = followed_off_screen(cx);
    shell.update(cx, |shell, cx| {
        shell.point_in_sidebar(Pointer::Arrived(PointedAt::Row(1)), cx);
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let hovered = hearing(&news, words(), cx);
    assert!(hovered.of(Counted::ShellRender) > 0, "the card shows them");
    shell.update(cx, |shell, _| shell.close_hover_card());
    let ends = sample_event(ThreadEventBody::TurnCompleted {
        turn_id: TurnId::new("turn".into()),
        outcome: TurnOutcome::Completed,
        changes: TurnChanges::default(),
        context: None,
    });
    let ended = hearing(&news, [word("streaming", " Done."), ends], cx);
    assert!(ended.of(Counted::ShellRender) > 0, "its row changes");
}

#[gpui::test]
fn a_wide_chat_keeps_its_heights_when_the_window_narrows(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [LONG_CHAT]);
    cx.simulate_resize(size(px(2600.), px(900.)));
    settle(cx);
    let narrowed = work_done_by(|| {
        cx.simulate_resize(size(px(2400.), px(900.)));
        settle(cx);
    });
    narrowed.report("narrowing a wide window over a 200-entry chat");
    assert!(narrowed.of(Counted::ShellRender) > 0);
    assert_eq!(narrowed.of(Counted::OffscreenMeasure), 0);
}

#[gpui::test]
fn the_context_ring_paints_no_path(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [12]);
    drawn_again(&shell, cx).report("one chat frame, context not measured");
    shell.update(cx, |shell, cx| {
        shell.thread_mut(0).expect("the chat").context = ContextLevel::Used(ContextSize {
            tokens: 90_000,
            window: 200_000,
        });
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds("reply-context").is_some());
    let frame = drawn_again(&shell, cx);
    frame.report("one chat frame with the context ring");
    assert_eq!(frame.of(Counted::PaintedPath), 0);
}

#[gpui::test]
fn opening_a_long_chat_measures_what_is_off_screen(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2, LONG_CHAT]);
    let opened = work_done_by(|| open(&shell, 1, cx));
    opened.report("opening a 200-entry chat until it rests");
    within(&opened, Counted::OffscreenMeasure, 1..=LONG_CHAT);
}

#[gpui::test]
fn a_long_turn_is_built_whole_in_every_frame(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let id = shell.update(cx, |shell, _| {
        let id = shell.threads.new_id();
        shell.threads.add_last(long_turn(id));
        id
    });
    open(&shell, id, cx);
    let frame = drawn_again(&shell, cx);
    frame.report("one frame of a 500-block turn");
    within(&frame, Counted::MarkdownBlock, 1..=LONG_TURN_BLOCKS);
}

fn a_minute_later(cx: &mut VisualTestContext) -> Counts {
    work_done_by(|| {
        for _ in 0..MINUTE.as_secs() {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
    })
}

#[gpui::test]
fn git_is_read_all_the_time_a_chat_is_open(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = repo_on("side-work");
    std::fs::write(folder.path().join("new.txt"), "one\ntwo\n").expect("a new file");
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.thread_mut(0).expect("the chat").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: folder.path().to_path_buf(),
            place: ProjectPlace::LocalCheckout,
        };
        shell.sync_panes_folder(window, cx);
        cx.notify();
    });
    settle(cx);
    let idle = a_minute_later(cx);
    idle.report("a minute with an idle chat open");
    within(&idle, Counted::GitSnapshot, 1..=99);
    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Changes);
        cx.notify();
    });
    settle(cx);
    let watching = a_minute_later(cx);
    watching.report("a minute with the Changes tab open");
    within(&watching, Counted::GitSnapshot, 1..=99);
}
