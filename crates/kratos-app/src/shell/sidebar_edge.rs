use gpui::{
    Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Styled as _, Window, div, px,
};

use super::{
    Shell,
    panes::{FRAME_MARGIN, ResizeTarget},
};
use crate::{sidebar, theme};

const EDGE: f32 = 8.;
const KEY_STEP: f32 = 16.;
const CHAT_ROOM: f32 = 440.;

pub(super) fn within_limits(width: f32) -> f32 {
    width.clamp(sidebar::NARROWEST, sidebar::WIDEST)
}

impl Shell {
    pub(super) fn sidebar_width(&self, window: &Window) -> f32 {
        let room = f32::from(window.viewport_size().width) - CHAT_ROOM - FRAME_MARGIN;
        self.panes.sidebar_width.min(room.max(sidebar::NARROWEST))
    }

    pub(super) fn panel_left(&self, window: &Window) -> f32 {
        if self.sidebar.is_open() {
            self.sidebar_width(window)
        } else {
            FRAME_MARGIN
        }
    }

    fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.panes.sidebar_width = within_limits(width);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(super) fn drag_sidebar_to(&mut self, edge: Pixels) {
        self.panes.sidebar_width = within_limits(f32::from(edge));
    }

    pub(super) fn sidebar_edge(&self, width: f32, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("sidebar-edge")
            .debug_selector(|| "sidebar-edge".to_owned())
            .group("sidebar-edge")
            .tab_index(0)
            .occlude()
            .absolute()
            .top(px(12.))
            .bottom(px(20.))
            .left(px(width - EDGE + 1.))
            .w(px(EDGE))
            .flex()
            .justify_center()
            .rounded_full()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    if event.click_count == 2 {
                        shell.set_sidebar_width(sidebar::WIDTH, cx);
                    } else {
                        shell
                            .panes
                            .grab(ResizeTarget::SidebarWidth, width, event.position);
                    }
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, _, cx| {
                let step = match event.keystroke.key.as_str() {
                    "left" => -KEY_STEP,
                    "right" => KEY_STEP,
                    _ => return,
                };
                shell.set_sidebar_width(width + step, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .rounded_full()
                    .group_hover("sidebar-edge", |line| line.bg(theme::ink(0.16))),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, size};

    use super::super::long_thread::{open_threads, settle};
    use super::*;

    fn width(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> f32 {
        settle(cx);
        let shown = cx.debug_bounds("sidebar").expect("the sidebar").size.width;
        let kept = shell.read_with(cx, |shell, _| shell.panes.sidebar_width);
        assert_eq!(shown, px(kept));
        kept
    }

    fn drag(by: f32, cx: &mut VisualTestContext) {
        let from = cx.debug_bounds("sidebar-edge").expect("the edge").center();
        let to = from + point(px(by), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn dragging_the_gap_changes_the_width_within_its_limits(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        assert_eq!(width(&shell, cx), sidebar::WIDTH);
        drag(60., cx);
        assert_eq!(width(&shell, cx), sidebar::WIDTH + 60.);
        drag(500., cx);
        assert_eq!(width(&shell, cx), sidebar::WIDEST);
        drag(-400., cx);
        assert_eq!(width(&shell, cx), sidebar::NARROWEST);
    }

    #[gpui::test]
    fn a_double_click_puts_the_usual_width_back(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        drag(80., cx);
        assert_ne!(width(&shell, cx), sidebar::WIDTH);
        let at = cx.debug_bounds("sidebar-edge").expect("the edge").center();
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        assert_eq!(width(&shell, cx), sidebar::WIDTH);
    }

    #[gpui::test]
    fn the_arrow_keys_move_it_when_it_has_focus(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        for _ in 0..60 {
            cx.simulate_keystrokes("tab");
            cx.simulate_keystrokes("right");
            settle(cx);
            if shell.read_with(cx, |shell, _| shell.panes.sidebar_width) != sidebar::WIDTH {
                break;
            }
        }
        assert_eq!(width(&shell, cx), sidebar::WIDTH + KEY_STEP);
        cx.simulate_keystrokes("left left");
        assert_eq!(width(&shell, cx), sidebar::WIDTH - KEY_STEP);
    }

    #[gpui::test]
    fn a_small_window_keeps_room_for_the_chat(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        drag(500., cx);
        assert_eq!(width(&shell, cx), sidebar::WIDEST);
        cx.simulate_resize(size(px(720.), px(600.)));
        settle(cx);
        let shown = cx.debug_bounds("sidebar").expect("the sidebar").size.width;
        assert_eq!(shown, px(720. - CHAT_ROOM - FRAME_MARGIN));
    }
}
