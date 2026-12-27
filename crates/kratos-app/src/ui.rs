use std::{path::Path, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext as _, Context, Div, ElementId, Entity, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Stateful, Styled, Window, div, px,
};
use gpui_base::input::TextareaState;

use crate::{access, assets::Icon, file_icon::FileIcon, text_box::TextBox, theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Fold {
    #[default]
    Folded,
    Open,
}

impl Fold {
    pub(crate) fn of(is_open: bool) -> Self {
        if is_open { Self::Open } else { Self::Folded }
    }

    pub(crate) fn other(self) -> Self {
        match self {
            Self::Folded => Self::Open,
            Self::Open => Self::Folded,
        }
    }
}

pub(crate) type WindowAction = Rc<dyn Fn(&mut Window, &mut App)>;

const ONE_LINE: (usize, usize) = (1, 1);

pub(crate) fn textarea(
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) -> TextareaState {
    TextareaState::new(window, cx)
        .auto_grow(rows.0, rows.1)
        .placeholder(placeholder)
        .submit_on_enter(rows == ONE_LINE)
}

struct Hint(SharedString);

impl Render for Hint {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.0.clone();
        hint_card()
            .debug_selector(move || format!("hint-{text}"))
            .child(self.0.clone())
    }
}

pub(crate) fn hint_card() -> Div {
    div()
        .max_w(px(360.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(theme::floating())
        .border_1()
        .border_color(theme::glass_rim())
        .font_family(theme::UI_FONT)
        .text_size(px(12.))
        .text_color(theme::text_soft())
}

pub(crate) fn hint(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Hint(text.clone())).into()
}

pub(crate) fn icon_button(id: impl Into<ElementId>, size: f32, radius: f32) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
}

pub(crate) fn toggle_switch(enabled: bool) -> Div {
    div()
        .w(px(26.))
        .h(px(15.))
        .p(px(2.))
        .flex()
        .rounded_full()
        .when(enabled, |track| {
            track.justify_end().bg(access::plan_color())
        })
        .when(!enabled, |track| track.bg(theme::ink(0.12)))
        .child(div().size(px(11.)).rounded_full().bg(if enabled {
            theme::surface(1.)
        } else {
            theme::text_muted()
        }))
}

pub(crate) fn file_name(path: &Path) -> SharedString {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
        .into()
}

pub(crate) fn card() -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::card())
}

pub(crate) fn pill_button(
    id: impl Into<ElementId>,
    icon: Option<Icon>,
    label: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .when_some(icon, |button, icon| {
            button.child(icon.render(13., theme::text_muted()))
        })
        .child(label)
}

pub(crate) fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    small_button(id, label)
        .bg(theme::text())
        .text_color(theme::window())
        .hover(|style| style.bg(theme::text_soft()))
}

pub(crate) fn quiet_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    small_button(id, label)
        .bg(theme::on_glass())
        .text_color(theme::text())
        .hover(|style| style.bg(theme::hover()))
}

pub(crate) fn wide_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    small_button(id, label)
        .flex_1()
        .justify_center()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
}

pub(crate) fn button_row() -> Div {
    div()
        .flex_none()
        .px(px(10.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(6.))
}

pub(crate) fn text_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    small_button(id, label)
        .text_color(theme::text_muted())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
}

fn small_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(11.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(12.5))
        .child(label.into())
}

pub(crate) fn key_chip(keys: &'static str) -> Div {
    if keys.is_empty() {
        return div();
    }
    div()
        .px(px(5.))
        .h(px(18.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.03))
        .font_family(theme::MONO_FONT)
        .text_size(px(10.))
        .text_color(theme::text_muted())
        .child(keys)
}

pub(crate) fn search_box(input: &Entity<TextareaState>) -> Div {
    div()
        .h(px(30.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(8.))
        .bg(theme::on_glass())
        .text_size(px(12.5))
        .child(Icon::SEARCH.render(13., theme::text_muted()))
        .child(div().flex_1().min_w_0().child(TextBox::new(input)))
}

pub(crate) fn toggle_item<T: PartialEq>(items: &mut Vec<T>, item: T) {
    match items.iter().position(|existing| *existing == item) {
        Some(index) => {
            items.remove(index);
        }
        None => items.push(item),
    }
}

pub(crate) fn list_row(id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .flex_none()
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(6.))
        .text_size(px(12.5))
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_soft()
        })
        .when(selected, |row| row.bg(theme::hover()))
        .hover(|style| style.bg(theme::hover()))
        .cursor_pointer()
}

pub(crate) fn name(text: SharedString) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(text)
}

pub(crate) fn note(text: &'static str) -> Div {
    div()
        .h(px(26.))
        .mt(px(4.))
        .px(px(10.))
        .flex()
        .items_center()
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(text)
}

pub(crate) fn file_path(path: &str) -> Div {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(FileIcon::file(file).render(14.))
        .child(
            div()
                .flex()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .when(!folder.is_empty(), |name| {
                    name.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .text_color(theme::text_muted())
                            .child(format!("{folder}/")),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::text())
                        .child(file.to_owned()),
                ),
        )
}
