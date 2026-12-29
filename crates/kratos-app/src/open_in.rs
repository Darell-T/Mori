use std::{path::PathBuf, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, App, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, anchored, deferred, div,
    point, px,
};

use crate::{
    assets::Icon,
    editors::{self, Editor},
    escape::{Dismiss, closes_on_escape},
    theme,
    ui::hint,
};

const BUTTON: f32 = 28.;

enum Target {
    Nothing,
    Line(PathBuf, u32),
    Folder(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    IconOnly,
    Named,
}

pub(crate) struct OpenIn {
    editors: Vec<Editor>,
    chosen: usize,
    open: bool,
    target: Target,
    look: Look,
}

impl OpenIn {
    pub(crate) fn new() -> Self {
        Self {
            editors: editors::installed(),
            chosen: 0,
            open: false,
            target: Target::Nothing,
            look: Look::IconOnly,
        }
    }

    pub(crate) fn named(folder: PathBuf) -> Self {
        Self {
            target: Target::Folder(folder),
            look: Look::Named,
            ..Self::new()
        }
    }

    pub(crate) fn aim_at_folder(&mut self, folder: PathBuf) {
        self.target = Target::Folder(folder);
    }

    pub(crate) fn aim(&mut self, path: PathBuf, line: u32) {
        self.target = Target::Line(path, line);
    }

    pub(crate) fn is_menu_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub(crate) fn offer(&mut self, editors: Vec<Editor>) {
        self.editors = editors;
    }

    fn launch(&self, editor: Editor, cx: &App) {
        match &self.target {
            Target::Nothing => {}
            Target::Line(path, line) => cx.open_url(&editor.link(path, *line)),
            Target::Folder(folder) => cx.open_url(&editor.folder_link(folder)),
        }
    }
}

impl Render for OpenIn {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let showing = self.open;
        let icon_only = self.look == Look::IconOnly;
        let Some(&editor) = self.editors.get(self.chosen) else {
            return div();
        };
        let open = div()
            .id("open-in")
            .h_full()
            .px(px(if icon_only { 10. } else { 8. }))
            .when(!icon_only, |open| open.flex_1())
            .flex()
            .items_center()
            .hover(|style| style.bg(theme::hover()))
            .debug_selector(|| "open-in".to_owned())
            .on_click(cx.listener(move |this, _, _, cx| this.launch(editor, cx)))
            .gap(px(8.))
            .child(mark(editor))
            .map(|open| match self.look {
                Look::IconOnly => {
                    open.tooltip(hint(format!("Open this file in {}", editor.name())))
                }
                Look::Named => open.child(format!("Open in {}", editor.name())),
            });
        let pick = div()
            .id("pick-editor")
            .debug_selector(|| "pick-editor".to_owned())
            .h_full()
            .px(px(6.))
            .flex()
            .items_center()
            .when(icon_only, |pick| {
                pick.border_l_1().border_color(theme::ink(0.08))
            })
            .hover(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !showing {
                        this.open = true;
                        cx.notify();
                    }
                }),
            )
            .child(Icon::CHEVRON_DOWN.render(12., theme::text_muted()));
        div()
            .relative()
            .flex_none()
            .when(!icon_only, |button| button.w_full())
            .child(
                div()
                    .h(px(BUTTON))
                    .flex()
                    .rounded(px(7.))
                    .when(icon_only, |button| button.bg(theme::on_glass()))
                    .overflow_hidden()
                    .text_size(px(12.5))
                    .text_color(theme::text_soft())
                    .child(open)
                    .when(self.editors.len() > 1, |button| button.child(pick)),
            )
            .when(self.open, |button| {
                button.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl OpenIn {
    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.editors.iter().enumerate().map(|(index, &editor)| {
            div()
                .id(("editor", index))
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .hover(|style| style.bg(theme::hover()))
                .gap(px(8.))
                .when(index == self.chosen, |item| item.text_color(theme::text()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = index;
                    this.open = false;
                    this.launch(editor, cx);
                    cx.notify();
                }))
                .child(mark(editor))
                .child(editor.name())
        });
        let dismiss: Dismiss = Rc::new(cx.listener(|this, _, _, cx| {
            this.open = false;
            cx.notify();
        }));
        let dismiss_outside = dismiss.clone();
        deferred(closes_on_escape(
            "editor-menu-keys",
            dismiss,
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .anchor(Anchor::TopRight)
                .position(point(px(0.), px(BUTTON + 6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("editor-menu")
                        .occlude()
                        .w(px(160.))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(theme::glass_rim())
                        .bg(theme::surface(1.))
                        .text_size(px(12.5))
                        .text_color(theme::text_soft())
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(move |event, window, cx| {
                            dismiss_outside(event, window, cx);
                        })
                        .children(items),
                ),
        ))
    }
}

fn mark(editor: Editor) -> impl IntoElement {
    editor.mark().render(13., theme::text())
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui::test]
    fn escape_closes_the_editor_menu(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| OpenIn {
            editors: vec![Editor::Zed],
            open: true,
            ..OpenIn::new()
        });
        let open_in = window.root(cx).expect("the window has a root");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert!(!open_in.read_with(&cx, |open_in, _| open_in.open));
    }

    #[gpui::test]
    fn the_button_above_a_file_is_only_the_editors_icon(cx: &mut TestAppContext) {
        let mut width = |look: Look| {
            let window = cx.add_window(|_, _| OpenIn {
                editors: vec![Editor::Zed],
                look,
                ..OpenIn::new()
            });
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.run_until_parked();
            cx.debug_bounds("open-in").expect("a button").size.width
        };
        assert!(width(Look::IconOnly) < px(40.));
        assert!(width(Look::Named) > px(80.));
    }
}
