use gpui::{
    Anchor, AnimationExt as _, AnyElement, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, anchored, deferred,
    div, point, px, relative,
};

use super::{OnSidebarAction, Pointer, SidebarAction, ThreadAction};
use crate::{
    agent::Answer,
    approval_box::{Preview, Wish},
    code::CodeStyle,
    frost::drop_shadow,
    menu, motion,
    provider::Model,
    theme,
    threads::ThreadId,
    ui,
};

const WIDTH: f32 = 248.;
const LINE: f32 = 17.;
const PEEK_LINES: usize = 3;
const COMMAND_PADDING: f32 = 6.;
const TALLEST_COMMAND: f32 = COMMAND_PADDING + LINE * 3.5;
const GAP: f32 = 14.;
const WINDOW_MARGIN: f32 = 8.;
const MOST_FOR_THE_MODEL: f32 = 0.7;

pub(crate) struct HoverCard<'a> {
    pub(crate) style: &'a CodeStyle,
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) model: Model,
    pub(crate) place: SharedString,
    pub(crate) news: News,
}

pub(crate) enum News {
    Nothing,
    Approval(Wish),
    Question {
        text: SharedString,
        choices: Vec<SharedString>,
    },
    Doing(SharedString),
    Said(SharedString),
    Trouble(SharedString),
}

pub(super) fn beside_row(card: &HoverCard, on_action: &OnSidebarAction) -> impl IntoElement {
    let id = card.id;
    let point_at = on_action.clone();
    let content = div()
        .w(px(WIDTH))
        .px(px(12.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .text_size(px(13.))
        .line_height(px(LINE))
        .text_color(theme::text_soft())
        .child(heading(card))
        .children(news(card, on_action));
    let body = div()
        .id(("hover-card", id as usize))
        .debug_selector(move || format!("hover-card-{id}"))
        .occlude()
        .on_hover(move |hovered, window, cx| {
            let pointer = Pointer::new(super::PointedAt::Card(id), *hovered);
            point_at(SidebarAction::Point(pointer), window, cx);
        })
        .child(
            content
                .rounded(px(14.))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(menu::surface())
                .shadow(vec![drop_shadow(10., 28., 0.3)]),
        )
        .with_animation(
            ("hover-card-in", id as usize),
            motion::appear(motion::QUICK_DURATION),
            |body, shown| body.opacity(shown),
        );
    div().absolute().top_0().left_full().child(
        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(GAP), px(-4.)))
                .snap_to_window_with_margin(px(WINDOW_MARGIN))
                .child(body),
        )
        .with_priority(1),
    )
}

fn heading(card: &HoverCard) -> impl IntoElement {
    div()
        .flex()
        .gap(px(8.))
        .child(div().flex_none().pt(px(2.)).child(card.model.logo(13.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(card.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(card.place.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "hover-card-model".to_owned())
                                .flex_none()
                                .max_w(relative(MOST_FOR_THE_MODEL))
                                .truncate()
                                .text_color(theme::text_faint())
                                .child(card.model.label()),
                        ),
                ),
        )
}

fn news(card: &HoverCard, on_action: &OnSidebarAction) -> Vec<AnyElement> {
    let id = card.id;
    match &card.news {
        News::Nothing => Vec::new(),
        News::Approval(wish) => {
            let answer = |label: &'static str, answer| {
                let button = if label == "Allow" {
                    ui::primary_button(label, label).flex_1().justify_center()
                } else {
                    ui::wide_button(label, label)
                };
                on_click(
                    button.debug_selector(move || format!("answer-{id}-{label}")),
                    ThreadAction::Answer(id, answer),
                    on_action,
                )
            };
            let mut parts = vec![command(id, wish, card.style).into_any_element()];
            parts.extend(wish.why.as_ref().map(|why| {
                peek(id, why)
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .into_any_element()
            }));
            parts.push(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(answer("Deny", Answer::Deny))
                    .child(answer("Allow", Answer::Allow))
                    .into_any_element(),
            );
            parts
        }
        News::Question { text, choices } => {
            let mut parts = vec![peek(id, text).into_any_element()];
            let numbered: Vec<_> = choices.iter().enumerate().collect();
            parts.extend(numbered.chunks(2).map(|pair| {
                div()
                    .flex()
                    .gap(px(6.))
                    .children(pair.iter().map(|(option, label)| {
                        let option = *option;
                        on_click(
                            ui::wide_button(("choice", option), "")
                                .min_w_0()
                                .debug_selector(move || format!("card-choice-{id}-{option}"))
                                .child(div().min_w_0().truncate().child((*label).clone())),
                            ThreadAction::Choose(id, option),
                            on_action,
                        )
                    }))
                    .into_any_element()
            }));
            parts
        }
        News::Said(text) => vec![peek(id, text).into_any_element()],
        News::Doing(words) => vec![
            peek(id, words)
                .text_color(theme::text_muted())
                .into_any_element(),
        ],
        News::Trouble(text) => vec![peek(id, text).text_color(theme::coral()).into_any_element()],
    }
}

fn on_click(
    button: Stateful<gpui::Div>,
    action: ThreadAction,
    on_action: &OnSidebarAction,
) -> Stateful<gpui::Div> {
    let on_action = on_action.clone();
    button.on_click(move |_, window, cx| {
        cx.stop_propagation();
        on_action(SidebarAction::Thread(action), window, cx);
    })
}

fn command(id: ThreadId, wish: &Wish, style: &CodeStyle) -> impl IntoElement {
    let preview = div()
        .id(("hover-command", id as usize))
        .debug_selector(move || format!("hover-command-{id}"))
        .max_h(px(TALLEST_COMMAND))
        .overflow_y_scroll()
        .px(px(9.))
        .py(px(COMMAND_PADDING))
        .rounded(px(7.))
        .bg(theme::ink(0.05))
        .font_family(theme::MONO_FONT)
        .text_size(px(12.));
    match wish.preview {
        Preview::Command => preview
            .text_color(style.plain)
            .child(style.command(wish.exactly.clone())),
        Preview::Plain => preview
            .text_color(theme::text())
            .child(wish.exactly.clone()),
    }
}

fn peek(id: ThreadId, text: &SharedString) -> gpui::Div {
    div()
        .debug_selector(move || format!("peek-{id}"))
        .max_h(px(LINE * PEEK_LINES as f32))
        .overflow_hidden()
        .text_ellipsis()
        .line_clamp(PEEK_LINES)
        .child(text.clone())
}
