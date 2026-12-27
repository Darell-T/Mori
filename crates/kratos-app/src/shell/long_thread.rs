use std::{path::PathBuf, time::Duration};

use gpui::{
    Context, Entity, Pixels, Point, ScrollDelta, ScrollWheelEvent, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use kratos_api_client::Followed;
use kratos_protocol::{LiveUpdate, TurnId};

use super::Shell;
use crate::{
    agent::Turn,
    live::{End, Part},
    provider::Model,
    saved::Saved,
    threads::{Entry, Place, Thread, ThreadId},
    wallpaper::Chosen,
};

const REPLY: &str = "I moved the **resize handler** into `panes.rs`, so the sidebar and the \
terminal now share one drag state. The old copy in `sidebar.rs` is gone.\n\n\
- `resize_pane` clamps the width before it saves\n\
- the terminal keeps its height when the window shrinks\n\
- *nothing* else reads the old field\n\n\
```rust\n\
fn resize_pane(&mut self, position: Point<Pixels>) {\n    \
    let width = f32::from(position.x).clamp(MIN_WIDTH, MAX_WIDTH);\n    \
    if width != self.width {\n        \
        self.width = width;\n    \
    }\n\
}\n\
```\n\n\
| Check | Result |\n| --- | --- |\n| unit tests | 212 passed |\n| clippy | clean |\n\n\
Run `cargo test -p kratos-app` to see it. The next step is the [title bar](https://example.com).";

const GLIDE_FRAMES: usize = 45;
const GLIDE_FRAME: Duration = Duration::from_millis(12);

fn thread_with(id: ThreadId, messages: usize) -> Thread {
    let mut thread = Thread::new(id, format!("Thread {id}").into(), Model::default());
    for number in 0..messages / 2 {
        thread.entries.push(Entry::You {
            text: format!(
                "Message {number}: move the resize handler and check nothing else uses it."
            )
            .into(),
            files: Vec::new(),
        });
        let mut turn = Turn::live();
        turn.live.parts = vec![
            Part::Command {
                id: format!("command-{number}"),
                command: "cargo test -p kratos-app".into(),
                output: "212 passed".into(),
                done: true,
            },
            Part::Reply {
                id: format!("reply-{number}"),
                text: format!("Reply {number}. {REPLY}"),
            },
        ];
        turn.live.end = Some(End::Done);
        thread.entries.push(Entry::Agent(turn));
    }
    thread
}

fn shell(window: &mut Window, cx: &mut Context<Shell>) -> Shell {
    Shell::new(
        Chosen::None,
        PathBuf::new(),
        (Saved::default(), None),
        window,
        cx,
    )
}

pub(super) fn open_threads(
    cx: &mut TestAppContext,
    lengths: impl IntoIterator<Item = usize>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(gpui_base::init);
    cx.update(crate::keys::bind);
    let (shell, cx) = cx.add_window_view(shell);
    cx.simulate_resize(size(px(1440.), px(900.)));
    shell.update(cx, |shell, _| {
        for messages in lengths {
            let id = shell.threads.new_id();
            shell.threads.add_last(thread_with(id, messages));
        }
    });
    open(&shell, 0, cx);
    (shell, cx)
}

fn open(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Thread(id), window, cx);
    });
    settle(cx);
}

pub(super) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..GLIDE_FRAMES {
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.executor().advance_clock(GLIDE_FRAME);
        cx.run_until_parked();
        std::thread::sleep(GLIDE_FRAME);
    }
}

fn shown(messages: usize, cx: &mut VisualTestContext) -> Vec<(usize, Pixels)> {
    (0..messages)
        .filter_map(|entry| {
            let bounds = cx.debug_bounds(format!("entry-{entry}").leak())?;
            Some((entry, bounds.top()))
        })
        .collect()
}

pub(super) fn scroll_at(position: Point<Pixels>, distance: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
        ..Default::default()
    });
    settle(cx);
}

fn scroll(distance: f32, cx: &mut VisualTestContext) {
    scroll_at(point(px(800.), px(300.)), distance, cx);
}

#[gpui::test]
fn there_is_one_dot_per_turn(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [12]);
    settle(cx);
    let dots = (0..12).filter(|entry| {
        cx.debug_bounds(format!("turn-mark-{entry}").leak())
            .is_some()
    });
    assert_eq!(dots.collect::<Vec<_>>(), [0, 2, 4, 6, 8, 10]);
}

#[gpui::test]
fn a_chat_with_two_messages_has_no_dots(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [2]);
    settle(cx);
    assert!(cx.debug_bounds("turn-mark-0").is_none());
}

#[gpui::test]
fn a_very_long_chat_draws_only_what_is_near_the_screen(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [300]);
    let drawn = shown(300, cx);
    assert_eq!(drawn.last().map(|(entry, _)| *entry), Some(299));
    assert!(drawn.len() < 40, "{} messages are drawn", drawn.len());
    scroll(4000., cx);
    assert!(cx.debug_bounds("entry-299").is_none());
    let drawn = shown(300, cx);
    assert!(drawn.first().is_some_and(|(_, top)| *top < px(0.)));
    assert!(drawn.last().is_some_and(|(_, top)| *top > px(900.)));
}
fn word(item: &str, text: &str) -> Followed {
    Followed::Live(LiveUpdate::ReplyDelta {
        turn_id: TurnId::new("turn".into()),
        item_id: item.into(),
        delta: text.into(),
    })
}

fn same_place(top: Pixels, expected: Pixels) -> bool {
    f32::from(top - expected).abs() <= 1.
}

fn same_places(tops: &[(usize, Pixels)], expected: &[(usize, Pixels)]) -> bool {
    tops.len() == expected.len()
        && tops
            .iter()
            .zip(expected)
            .all(|(top, expected)| top.0 == expected.0 && same_place(top.1, expected.1))
}

#[gpui::test]
fn switching_threads_keeps_each_threads_scroll_position(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30, 30]);
    let newest = shown(30, cx);
    scroll(900., cx);
    let scrolled_up = shown(30, cx);
    assert!(
        !same_places(&scrolled_up, &newest),
        "the wheel moved the first thread"
    );
    open(&shell, 1, cx);
    assert!(
        same_places(&shown(30, cx), &newest),
        "the second thread opens at its end"
    );
    open(&shell, 0, cx);
    assert!(same_places(&shown(30, cx), &scrolled_up));
}

fn stream(shell: &Entity<Shell>, id: ThreadId, words: usize, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        for _ in 0..words {
            shell.apply_live_events(id, vec![word("streaming", "another line\n\n")], cx);
        }
        cx.notify();
    });
    cx.run_until_parked();
}

fn start_turn(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, _| {
        let thread = shell.thread_mut(id).expect("the thread exists");
        thread.entries.push(Entry::Agent(Turn::live()));
    });
}

fn entry_top(entry: usize, cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds(format!("entry-{entry}").leak())
        .expect("the message is laid out")
        .top()
}

#[gpui::test]
fn new_words_move_the_chat_only_while_the_reader_is_at_the_bottom(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    start_turn(&shell, 0, cx);
    stream(&shell, 0, 5, cx);
    let before = entry_top(28, cx);
    stream(&shell, 0, 5, cx);
    assert!(entry_top(28, cx) < before, "the chat follows the new words");
    scroll(600., cx);
    let reading = entry_top(28, cx);
    stream(&shell, 0, 5, cx);
    assert_eq!(
        entry_top(28, cx),
        reading,
        "the reader stays where they are"
    );
}
