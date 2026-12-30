use std::time::Duration;

use gpui::{
    Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollWheelEvent, TestAppContext,
    VisualTestContext, WindowVisibility, point, px, size,
};

use kratos_api_client::Followed;
use kratos_protocol::{ThreadEventBody, TurnChanges, TurnId, TurnOutcome};

use super::{
    Shell,
    long_thread::{open, open_threads, say, scroll_at, settle, start_turn, word},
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
    threads::{ContextLevel, Entry, Place, ProjectPlace, Thread, ThreadId, WorkspaceTarget},
};

mod timings;

const LONG_CHAT: usize = 200;
const LONG_TURN_BLOCKS: usize = 500;
const BLOCKS_IN_A_REPLY: usize = 4;
const BLOCKS_NEAR_THE_VIEW: usize = 40;
const MIDDLE: Point<Pixels> = point(px(800.), px(300.));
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
                    output: "test result: ok. 212 passed; 0 failed\n".repeat(20),
                    exit_code: Some(0),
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
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    start_turn(&shell, 0, cx);
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(0, vec![word("streaming", "Reading the panes.")], cx);
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds("live-line").is_some());
    let _kept = keep_pictures();
    std::thread::sleep(Duration::from_millis(450));
    settle(cx);
    let tick = work_done_by(|| motion::let_a_beat_pass(cx));
    tick.report("one live-line animation tick");
    assert!(tick.of(Counted::LiveLineRender) > 0);
    assert_eq!(tick.of(Counted::ShellRender), 0);
    assert_eq!(tick.of(Counted::TranscriptRender), 0);
}

fn turn_wheel(delta: ScrollDelta, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(800.), px(300.)),
        delta,
        ..Default::default()
    });
}

#[gpui::test]
fn a_trackpad_moves_the_chat_at_once_and_a_wheel_click_glides(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [LONG_CHAT]);
    let newest = |cx: &mut VisualTestContext| {
        let entry = cx.debug_bounds("entry-199").expect("the newest entry");
        f32::from(entry.top())
    };
    let top = newest(cx);
    turn_wheel(ScrollDelta::Pixels(point(px(0.), px(40.))), cx);
    assert_eq!(newest(cx), top + 40., "one to one");
    turn_wheel(ScrollDelta::Pixels(point(px(0.), px(7.))), cx);
    assert_eq!(newest(cx), top + 47., "every time");
    settle(cx);
    let start = newest(cx);
    turn_wheel(ScrollDelta::Lines(point(0., 3.)), cx);
    let first = newest(cx) - start;
    settle(cx);
    let whole = newest(cx) - start;
    assert!(whole > 20. && first < whole - 1., "{first} of {whole}");
}

#[gpui::test]
fn an_unfocused_window_and_a_hidden_one_draw_nothing_while_idle(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [4]);
    let types = |text: &str, cx: &mut VisualTestContext| {
        cx.simulate_input(text);
        shell.read_with(cx, |shell, cx| shell.reply.read(cx).value().to_string())
    };
    let activate = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.activate_window());
        settle(cx);
    };
    activate(cx);
    assert_eq!(types("a", cx), "a");
    let typing = a_minute_later(cx);
    typing.report("a minute with the caret blinking in the window in front");
    within(&typing, Counted::RootRender, 1..=120);
    cx.deactivate_window();
    settle(cx);
    let unfocused = a_minute_later(cx);
    unfocused.report("a minute with another window in front");
    assert_eq!(unfocused, Counts::default());
    activate(cx);
    assert_eq!(types("b", cx), "ab");
    cx.simulate_visibility(WindowVisibility::Hidden);
    cx.run_until_parked();
    assert_eq!(a_minute_later(cx), Counts::default());
    cx.simulate_visibility(WindowVisibility::Visible);
    settle(cx);
    assert_eq!(types("c", cx), "abc", "you type on where you were");
}

#[gpui::test]
fn resizing_over_a_wallpaper_never_waits_for_the_picture(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("dunes.png");
    image::RgbaImage::new(64, 36)
        .save(&path)
        .expect("a picture");
    let (shell, cx) = open_threads(cx, [4]);
    shell.update(cx, |shell, cx| {
        let picture = crate::wallpaper::load(&path).expect("it loads");
        shell.wallpaper.set_image(picture, path);
        shell.wallpaper.settings.in_chats = crate::wallpaper::InChats::Shown;
        cx.notify();
    });
    settle(cx);
    let resizing = work_done_by(|| {
        for step in 1..=24_u8 {
            let smaller = f32::from(step) * 8.;
            cx.simulate_resize(size(px(1440. - smaller), px(900. - smaller)));
            cx.executor().advance_clock(Duration::from_millis(8));
            cx.run_until_parked();
            let picture = cx.debug_bounds("chat-picture").expect("the last picture");
            assert!(picture.size.width > px(0.));
        }
    });
    resizing.report("24 quick window resizes with a wallpaper");
    assert!(resizing.of(Counted::ShellRender) >= 24);
    assert_eq!(resizing.of(Counted::WallpaperProcessed), 0);
    let settled = work_done_by(|| settle(cx));
    assert_eq!(settled.of(Counted::WallpaperProcessed), 1, "the last size");
    let rested = a_minute_later(cx);
    assert_eq!(rested.of(Counted::WallpaperProcessed), 0);
}

fn end_of(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> f32 {
    shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the chat");
        f32::from(thread.transcript.handle.max_offset().y)
    })
}

#[gpui::test]
fn a_burst_of_words_is_written_calmly_and_the_chat_glides_along(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [12]);
    start_turn(&shell, 0, cx);
    settle(cx);
    shell.update(cx, |shell, _| shell.mode = super::RunMode::Live);
    let is_revealing = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            shell.thread(0).is_some_and(Thread::is_revealing)
        })
    };
    let burst = "Calm words you can read as they come.\n\n".repeat(40);
    hear_words(&shell, 0, &burst, cx);
    assert!(is_revealing(cx));
    let said = shell.read_with(cx, |shell, _| {
        shell.thread(0).and_then(|it| it.last_reply().map(str::len))
    });
    assert_eq!(said, Some(burst.len()), "the chat knows them all");
    let (mut frames, mut top, mut end) = (0, scrolled(&shell, cx), end_of(&shell, cx));
    while is_revealing(cx) && frames < 900 {
        motion::let_a_beat_pass(cx);
        let now = (scrolled(&shell, cx), end_of(&shell, cx));
        assert!(now.0 >= top && now.0 - top < 160., "{top} to {}", now.0);
        assert!(now.1 - end < 160., "{end} to {}", now.1);
        (top, end) = now;
        frames += 1;
    }
    assert!((20..900).contains(&frames), "written in {frames} frames");
    settle(cx);
    assert!((scrolled(&shell, cx) - end_of(&shell, cx)).abs() < 1.5);
    hear_words(&shell, 0, &burst, cx);
    assert!(is_revealing(cx));
    let ends = sample_event(ThreadEventBody::TurnCompleted {
        turn_id: TurnId::new("turn".into()),
        outcome: TurnOutcome::Completed,
        changes: TurnChanges::default(),
        context: None,
        thought_ms: 0,
    });
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(0, vec![ends], cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!is_revealing(cx), "a finished turn shows every word");
}

#[gpui::test]
fn a_scroll_frame_reads_no_markdown_again(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (_shell, cx) = open_threads(cx, [LONG_CHAT]);
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(800.), px(300.)),
        delta: ScrollDelta::Lines(point(0., 25.)),
        ..Default::default()
    });
    motion::advance(Duration::from_millis(8));
    let frame = work_done_by(|| next_frame(cx));
    frame.report("one scroll frame of a 200-entry chat, no new text");
    assert_eq!(frame.of(Counted::ShellRender), 0);
    within(&frame, Counted::TranscriptRender, 1..=1);
    assert_eq!(frame.of(Counted::MarkdownParse), 0);
    assert_eq!(frame.of(Counted::HighlightedLine), 0);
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
        thought_ms: 0,
    });
    let ended = hearing(&news, [word("streaming", " Done."), ends], cx);
    assert!(ended.of(Counted::ShellRender) > 0, "its row changes");
}

#[gpui::test]
fn a_wide_chat_keeps_its_heights_when_the_window_narrows(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [LONG_CHAT]);
    cx.simulate_resize(size(px(2600.), px(900.)));
    settle_until_measured(cx);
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
    assert!(cx.debug_bounds("context-meter").is_some());
    let frame = drawn_again(&shell, cx);
    frame.report("one chat frame with the context ring");
    assert_eq!(frame.of(Counted::PaintedPath), 0);
}

#[gpui::test]
fn opening_a_long_chat_measures_what_is_off_screen(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2, LONG_CHAT]);
    let arriving = work_done_by(|| {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        cx.run_until_parked();
        next_frame(cx);
    });
    arriving.report("a 200-entry chat arriving");
    assert_eq!(arriving.of(Counted::OffscreenMeasure), 0);
    within(&arriving, Counted::MarkdownParse, 1..=20);
    let rested = work_done_by(|| settle(cx));
    rested.report("a 200-entry chat until it rests");
    within(&rested, Counted::OffscreenMeasure, 1..=LONG_CHAT);
    settle_until_measured(cx);
    open(&shell, 0, cx);
    let back = work_done_by(|| open(&shell, 1, cx));
    back.report("going back to a 200-entry chat");
    assert_eq!(back.of(Counted::OffscreenMeasure), 0);
    assert_eq!(back.of(Counted::MarkdownParse), 0);
    assert_eq!(back.of(Counted::HighlightedLine), 0);
}

#[gpui::test]
fn a_chat_left_long_ago_gives_back_its_drawings(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [4; 12]);
    let parses_to_return = |chats: std::ops::Range<ThreadId>, cx: &mut VisualTestContext| {
        for id in chats {
            open(&shell, id, cx);
        }
        work_done_by(|| open(&shell, 0, cx)).of(Counted::MarkdownParse)
    };
    assert_eq!(parses_to_return(0..5, cx), 0, "a chat you just left");
    assert!(
        parses_to_return(1..12, cx) > 0,
        "after eleven others it is drawn from scratch"
    );
}

fn settle_until_measured(cx: &mut VisualTestContext) {
    let is_measured =
        |cx: &mut VisualTestContext| work_done_by(|| settle(cx)).of(Counted::OffscreenMeasure) == 0;
    assert!((0..LONG_CHAT).any(|_| is_measured(cx)), "it never rests");
}

fn open_long_turn(cx: &mut TestAppContext) -> (Entity<Shell>, ThreadId, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let id = shell.update(cx, |shell, _| {
        let id = shell.threads.new_id();
        shell.threads.add_last(long_turn(id));
        id
    });
    open(&shell, id, cx);
    (shell, id, cx)
}

fn hear_words(shell: &Entity<Shell>, id: ThreadId, text: &str, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(id, vec![word("streaming", text)], cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn scrolled(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> f32 {
    shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the chat");
        -f32::from(thread.transcript.handle.offset().y)
    })
}

#[gpui::test]
fn a_long_turn_builds_only_the_blocks_near_the_view(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_long_turn(cx);
    let frame = drawn_again(&shell, cx);
    frame.report("one frame of a 500-block turn");
    within(&frame, Counted::MarkdownBlock, 1..=BLOCKS_NEAR_THE_VIEW);
    assert_eq!(frame.of(Counted::MarkdownParse), 0);
    assert_eq!(frame.of(Counted::HighlightedLine), 0);
    scroll_at(MIDDLE, 6_000., cx);
    let frame = drawn_again(&shell, cx);
    frame.report("one frame in the middle of a 500-block turn");
    within(&frame, Counted::MarkdownBlock, 1..=BLOCKS_NEAR_THE_VIEW * 2);
}

#[gpui::test]
fn scrolling_up_a_long_turn_moves_its_blocks_exactly_as_far_as_the_wheel(cx: &mut TestAppContext) {
    let (shell, _, cx) = open_long_turn(cx);
    let block_top = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let thread = shell.current().expect("the chat");
            thread.selection.first_text_in_view()
        })
    };
    for _ in 0..12 {
        let (text, before) = block_top(&shell, cx).expect("a text is in view");
        scroll_at(MIDDLE, 150., cx);
        let after = shell.read_with(cx, |shell, _| {
            let thread = shell.current().expect("the chat");
            thread.selection.top_of(text)
        });
        let moved = f32::from(after.expect("it is still drawn") - before);
        assert!((moved - 150.).abs() <= 1.5, "it moved {moved}");
    }
}

#[gpui::test]
fn words_added_to_a_long_turn_read_only_its_last_block(cx: &mut TestAppContext) {
    let (shell, id, cx) = open_long_turn(cx);
    shell.update(cx, |shell, _| {
        let thread = shell.thread_mut(id).expect("the chat");
        thread.last_turn().expect("a turn").live.end = None;
        thread.transcript.scroll_to_bottom();
    });
    let add = |text: &str, cx: &mut VisualTestContext| hear_words(&shell, id, text, cx);
    add("```rust\nlet a = 1;\nlet b = 2;\n```\n\nThen ", cx);
    settle(cx);
    let batch = work_done_by(|| add("a few words", cx));
    batch.report("one live batch in a 500-block turn");
    within(&batch, Counted::MarkdownParse, 1..=1);
    assert_eq!(batch.of(Counted::HighlightedLine), 0);
    within(&batch, Counted::MarkdownBlock, 1..=BLOCKS_NEAR_THE_VIEW * 2);
    assert_eq!(batch.of(Counted::OffscreenMeasure), 0);
}

#[gpui::test]
fn a_reply_growing_below_what_you_read_is_not_laid_out(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [60]);
    start_turn(&shell, 0, cx);
    let add = |text: &str, cx: &mut VisualTestContext| hear_words(&shell, 0, text, cx);
    add("The first words.\n\n", cx);
    settle_until_measured(cx);
    scroll_at(MIDDLE, 4_000., cx);
    settle_until_measured(cx);
    let before = scrolled(&shell, cx);
    let grown = work_done_by(|| {
        for _ in 0..40 {
            add("Another paragraph of the reply.\n\n", cx);
        }
    });
    grown.report("40 live batches below what is on screen");
    assert_eq!(grown.of(Counted::OffscreenMeasure), 0);
    assert_eq!(grown.of(Counted::MarkdownParse), 0);
    assert_eq!(scrolled(&shell, cx), before);
    shell.update(cx, |shell, cx| {
        shell.jump_to_newest(0);
        cx.notify();
    });
    settle(cx);
    settle(cx);
    let (left, is_drawn) = shell.read_with(cx, |shell, _| {
        let handle = &shell.current().expect("the chat").transcript.handle;
        (
            handle.max_offset().y + handle.offset().y,
            handle.max_offset().y,
        )
    });
    assert!(left.abs() < px(1.), "{left:?} of {is_drawn:?} left below");
    assert!(cx.debug_bounds("jump-to-newest").is_none());
}

#[gpui::test]
fn finding_words_deep_in_a_long_turn_brings_them_into_view(cx: &mut TestAppContext) {
    let (shell, id, cx) = open_long_turn(cx);
    shell.update(cx, |shell, cx| {
        let turn = shell.thread_mut(id).and_then(Thread::last_turn);
        let parts = &mut turn.expect("a turn").live.parts;
        parts[81] = Part::Reply {
            id: "deep".into(),
            text: format!("{REPLY_BLOCKS}\n\nA pineapple hides here."),
        };
        cx.notify();
    });
    settle(cx);
    cx.simulate_keystrokes("secondary-f");
    settle(cx);
    cx.simulate_input("pineapple");
    settle(cx);
    let (top, view) = shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the chat");
        let found = thread.selection.top_of_text_with("pineapple");
        (found, thread.transcript.handle.bounds())
    });
    let top = top.expect("the words are drawn");
    assert!(
        top > view.top() && top < view.bottom(),
        "{top:?} in {view:?}"
    );
}

#[gpui::test]
fn a_code_block_is_one_hitbox_and_still_selects_across_its_lines(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let code = Part::Reply {
        id: "code".into(),
        text: "```rust\nlet first = 1;\nlet second = 2;\nlet third = 3;\n```".into(),
    };
    say(&shell, code, cx);
    let line = |text: &str, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let thread = shell.current().expect("the chat");
            thread.selection.bounds_of_text_with(text).expect("a line")
        })
    };
    let (first, third) = (line("first", cx), line("third", cx));
    let modifiers = Modifiers::none();
    cx.simulate_mouse_down(
        first.origin + point(px(1.), px(5.)),
        MouseButton::Left,
        modifiers,
    );
    let end = third.bottom_right() - point(px(1.), px(5.));
    cx.simulate_mouse_move(end, Some(MouseButton::Left), modifiers);
    cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
    let copied = shell.update(cx, |shell, cx| {
        assert!(shell.copy_selection(cx));
        cx.read_from_clipboard().and_then(|item| item.text())
    });
    let copied = copied.expect("some text");
    assert_eq!(copied, "let first = 1;\nlet second = 2;\nlet third = 3;");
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
fn git_rests_while_a_chat_is_idle_and_never_runs_while_hidden(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = repo_on("side-work");
    let changed = folder.path().join("new.txt");
    std::fs::write(&changed, "one\ntwo\n").expect("a new file");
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
    let lines = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let diff = shell.panes.git.read(cx).counts_of("new.txt");
            diff.map(|diff| diff.counts().0)
        })
    };
    assert_eq!(lines(cx), Some(2));

    let idle = a_minute_later(cx);
    idle.report("a minute with an idle chat open");
    within(&idle, Counted::GitProcess, 0..=0);

    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Changes);
        cx.notify();
    });
    settle(cx);
    let watching = a_minute_later(cx);
    watching.report("a minute with the Changes tab open");
    within(&watching, Counted::GitSnapshot, 0..=0);
    within(&watching, Counted::GitProcess, 1..=6);

    let hidden = work_done_by(|| {
        cx.simulate_visibility(WindowVisibility::Hidden);
        cx.run_until_parked();
        std::fs::write(&changed, "one\ntwo\nthree\n").expect("an edit");
        shell.update(cx, |shell, cx| {
            let ends = sample_event(ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("turn".into()),
                outcome: TurnOutcome::Completed,
                changes: TurnChanges::default(),
                context: None,
                thought_ms: 0,
            });
            shell.follow_edits(0, &[ends], cx);
            cx.notify();
        });
    });
    within(&hidden, Counted::GitProcess, 0..=0);
    let hidden = a_minute_later(cx);
    hidden.report("a minute with the window hidden");
    assert_eq!(hidden, Counts::default(), "a hidden window draws nothing");

    let back = work_done_by(|| {
        cx.simulate_visibility(WindowVisibility::Visible);
        settle(cx);
    });
    within(&back, Counted::GitSnapshot, 1..=1);
    assert_eq!(lines(cx), Some(3), "what changed meanwhile shows at once");
}
