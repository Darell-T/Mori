use gpui::{
    Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};

use super::{
    Shell,
    long_thread::{open_threads, say, scroll_at, settle},
};
use crate::{live::Part, threads::Entry};

const REPLY: &str = "The **first** paragraph.\n\n- one `width`\n- two\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```\n\n| A | B |\n| --- | --- |\n| c | d |";
const COPIED: &str =
    "The first paragraph.\n\n- one width\n- two\n\nlet a = 1;\n\nlet b = 2;\n\nA\tB\nc\td";

fn reply(text: &str) -> Part {
    Part::Reply {
        id: "r".into(),
        text: text.into(),
    }
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    let none = Modifiers::none();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.simulate_keystrokes("secondary-c");
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn whole_reply(cx: &mut VisualTestContext) -> (Point<Pixels>, Point<Pixels>) {
    let reply = cx.debug_bounds("entry-1").expect("the reply");
    (
        reply.origin + point(px(1.), px(1.)),
        reply.bottom_right() - point(px(1.), px(1.)),
    )
}

fn open_reply<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    say(&shell, reply(text), cx);
    (shell, cx)
}

#[gpui::test]
fn dragging_over_a_reply_copies_paragraphs_lists_code_and_tables(cx: &mut TestAppContext) {
    let (_shell, cx) = open_reply(REPLY, cx);
    let (start, end) = whole_reply(cx);

    drag(start, end, cx);
    assert_eq!(copied(cx).as_deref(), Some(COPIED));

    drag(end, start, cx);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    assert_eq!(copied(cx).as_deref(), Some(COPIED), "upwards too");
}

#[gpui::test]
fn dragging_from_a_message_into_the_reply_copies_both(cx: &mut TestAppContext) {
    let (shell, cx) = open_reply("Sure.", cx);
    shell.update(cx, |shell, cx| {
        let thread = shell.thread_mut(0).expect("the thread");
        thread.entries[0] = Entry::You {
            text: "Run `main.rs` please".into(),
            files: Vec::new(),
        };
        cx.notify();
    });
    settle(cx);
    let message = cx.debug_bounds("entry-0").expect("the message");
    let (_, end) = whole_reply(cx);

    drag(message.origin, end, cx);

    assert_eq!(copied(cx).as_deref(), Some("Run main.rs please\n\nSure."));
}

#[gpui::test]
fn a_selection_stays_whole_after_its_start_scrolls_away(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [30]);
    cx.simulate_resize(gpui::size(px(1360.), px(1000.)));
    settle(cx);
    settle(cx);
    let from = cx
        .debug_bounds("entry-28")
        .expect("your last message")
        .origin;
    let to = cx.debug_bounds("entry-29").expect("its reply");
    drag(from, point(to.right(), to.top() + px(60.)), cx);
    let before = copied(cx);
    assert!(
        before
            .as_deref()
            .is_some_and(|text| text.starts_with("Message 14"))
    );

    scroll_at(point(px(800.), px(300.)), 5000., cx);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));

    assert_eq!(copied(cx), before);
}

#[gpui::test]
fn a_double_click_selects_a_word_and_a_click_clears_it(cx: &mut TestAppContext) {
    let (shell, cx) = open_reply("Hello there", cx);
    let (start, _) = whole_reply(cx);
    let position = start + point(px(8.), px(12.));
    let press = |click_count, cx: &mut VisualTestContext| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    };

    press(2, cx);
    assert_eq!(copied(cx).as_deref(), Some("Hello"));

    press(1, cx);
    let has_text = shell.read_with(cx, |shell, _| {
        shell.current().expect("the thread").selection.has_text()
    });
    assert!(!has_text);
}

#[gpui::test]
fn dragging_over_a_link_selects_it_and_a_click_opens_it(cx: &mut TestAppContext) {
    let (_shell, cx) = open_reply("[the whole site](https://example.com/)", cx);
    let link = cx.debug_bounds("links").expect("the link");
    let start = link.origin + point(px(1.), link.size.height / 2.);

    drag(start, start + point(px(60.), px(0.)), cx);
    assert_eq!(cx.opened_url(), None);
    assert!(copied(cx).is_some_and(|text| text.starts_with("the")));

    cx.simulate_click(start + point(px(20.), px(0.)), Modifiers::none());
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/"));
}

#[gpui::test]
fn copying_in_the_message_box_still_copies_what_is_selected_there(cx: &mut TestAppContext) {
    let (_shell, cx) = open_reply("Hello there", cx);
    cx.simulate_input("typed words");
    cx.simulate_keystrokes("secondary-a");
    assert_eq!(copied(cx).as_deref(), Some("typed words"));
}
