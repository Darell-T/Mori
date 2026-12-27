use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px, transparent_black,
};
use gpui_base::input::{Input, InputState};
use kratos_protocol::QuestionOption;

use crate::{
    answers::{AnswerSheet, Choice, option_label},
    assets::Icon,
    composer,
    frost::{floating_shadow, frosted},
    markdown::without_backticks,
    motion, theme,
    ui::{self, icon_button},
};

const CORNER_RADIUS: f32 = 18.;
const TALLEST: f32 = 410.;
const SEGMENT_WIDTH: f32 = 16.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxAct {
    Pick(usize),
    Continue,
    Skip,
    Back,
    Hide,
    Type(char),
}

type OnBoxAct = Rc<dyn Fn(BoxAct, &mut Window, &mut App)>;

pub(crate) fn question_box(
    sheet: &AnswerSheet,
    secret: &Entity<InputState>,
    focus: &FocusHandle,
    window: &Window,
    act: &OnBoxAct,
) -> AnyElement {
    let Some(item) = sheet.item() else {
        return div().into_any_element();
    };
    let tallest = TALLEST.min(f32::from(window.viewport_size().height) / 2.);
    let on_key = act.clone();
    let own_focus = focus.clone();
    let choices = item
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| choice_row(index, option, sheet.choice(), act));
    let body = div()
        .id(("question-body", sheet.at()))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(10.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .px(px(12.))
                .pb(px(8.))
                .text_size(px(14.5))
                .line_height(px(21.))
                .font_weight(FontWeight::MEDIUM)
                .child(without_backticks(&sheet.headline())),
        )
        .children(choices);
    let card = div()
        .debug_selector(|| "question-box".to_owned())
        .track_focus(focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if own_focus.is_focused(window)
                && let Some(pressed) = pressed(event)
            {
                on_key(pressed, window, cx);
                cx.stop_propagation();
            }
        })
        .w_full()
        .max_h(px(tallest))
        .flex()
        .flex_col()
        .rounded(px(CORNER_RADIUS))
        .border_1()
        .border_color(composer::border_color(false))
        .bg(theme::composer_surface())
        .shadow(vec![floating_shadow()])
        .child(top_row(sheet, act))
        .child(motion::scrolls_inside(body))
        .when(sheet.asks_for_a_secret(), |card| {
            card.child(secret_row(secret))
        })
        .child(bottom_row(sheet, act));
    let box_id = SharedString::from(format!("question-box-{}", item.id));
    motion::rise_in(
        div()
            .relative()
            .w_full()
            .child(frosted(CORNER_RADIUS, card)),
        box_id,
        0,
    )
    .into_any_element()
}

fn pressed(event: &KeyDownEvent) -> Option<BoxAct> {
    let held = event.keystroke.modifiers;
    if held.control || held.alt || held.platform || held.function {
        return None;
    }
    match event.keystroke.key.as_str() {
        "enter" => Some(BoxAct::Continue),
        "escape" => Some(BoxAct::Hide),
        key => match key.parse::<usize>() {
            Ok(number) => number.checked_sub(1).map(BoxAct::Pick),
            Err(_) => typed(event).map(BoxAct::Type),
        },
    }
}

fn typed(event: &KeyDownEvent) -> Option<char> {
    let mut letters = event.keystroke.key_char.as_deref()?.chars();
    letters
        .next()
        .filter(|letter| !letter.is_control() && letters.next().is_none())
}

fn top_row(sheet: &AnswerSheet, act: &OnBoxAct) -> impl IntoElement {
    let count = sheet.len();
    let counter = if count > 1 {
        format!("Question {} of {count}", sheet.at() + 1)
    } else {
        "Quick question".to_owned()
    };
    let segments = (0..count).map(|index| {
        div()
            .w(px(SEGMENT_WIDTH))
            .h(px(2.))
            .rounded_full()
            .bg(if index <= sheet.at() {
                theme::text_soft()
            } else {
                theme::ink(0.14)
            })
    });
    let hide = act.clone();
    div()
        .flex_none()
        .pt(px(10.))
        .pb(px(6.))
        .pl(px(22.))
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(counter)
        .when(count > 1, |row| {
            row.child(div().flex().gap(px(4.)).children(segments))
        })
        .child(div().flex_1())
        .when(sheet.at() > 0, |row| {
            row.child(text_button("question-back", "Back", BoxAct::Back, act))
        })
        .child(
            icon_button("question-hide", 26., 7.)
                .debug_selector(|| "question-hide".to_owned())
                .tooltip(ui::hint("Hide and reply normally"))
                .on_click(move |_, window, cx| hide(BoxAct::Hide, window, cx))
                .child(Icon::X.render(11., theme::text_muted())),
        )
}

fn choice_row(
    index: usize,
    option: &QuestionOption,
    choice: &Choice,
    act: &OnBoxAct,
) -> impl IntoElement {
    let label = option_label(&option.label);
    let picked = *choice == Choice::Option(index);
    let act = act.clone();
    div()
        .id(("choice", index))
        .debug_selector(move || format!("choice-{index}"))
        .px(px(11.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(picked, |row| {
            row.bg(theme::ink(0.08)).border_color(theme::ink(0.06))
        })
        .when(!picked, |row| row.hover(|style| style.bg(theme::hover())))
        .on_click(move |_, window, cx| act(BoxAct::Pick(index), window, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap_x(px(8.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(div().max_w_full().child(without_backticks(label.text)))
                        .when(label.recommended, |line| {
                            line.child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(theme::text_muted())
                                    .child("Recommended"),
                            )
                        }),
                )
                .when(!option.description.is_empty(), |text| {
                    text.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(theme::text_muted())
                            .child(without_backticks(&option.description)),
                    )
                }),
        )
        .child(div().size(px(13.)).flex_none().when(picked, |mark| {
            mark.child(Icon::CHECK.render(13., theme::text()))
        }))
}

fn secret_row(secret: &Entity<InputState>) -> impl IntoElement {
    div()
        .debug_selector(|| "question-secret".to_owned())
        .flex_none()
        .mx(px(10.))
        .h(px(34.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(9.))
        .bg(theme::ink(0.05))
        .text_size(px(13.))
        .child(Input::new(secret))
}

fn bottom_row(sheet: &AnswerSheet, act: &OnBoxAct) -> impl IntoElement {
    let is_last = sheet.at() + 1 == sheet.len();
    let is_ready = *sheet.choice() != Choice::Unanswered;
    let go_on = act.clone();
    let skip = act.clone();
    ui::button_row()
        .child(
            ui::wide_button("question-skip", "Skip")
                .debug_selector(|| "question-skip".to_owned())
                .on_click(move |_, window, cx| skip(BoxAct::Skip, window, cx)),
        )
        .child(
            ui::primary_button(
                "question-continue",
                if is_last { "Send" } else { "Continue" },
            )
            .debug_selector(|| "question-continue".to_owned())
            .flex_1()
            .justify_center()
            .when(!is_ready, |button| button.opacity(0.4))
            .on_click(move |_, window, cx| go_on(BoxAct::Continue, window, cx)),
        )
}

fn text_button(
    id: &'static str,
    label: &'static str,
    on_press: BoxAct,
    act: &OnBoxAct,
) -> Stateful<Div> {
    let act = act.clone();
    ui::text_button(id, label)
        .debug_selector(move || id.to_owned())
        .on_click(move |_, window, cx| act(on_press, window, cx))
}

pub(crate) fn waiting_line(sheet: &AnswerSheet) -> SharedString {
    match sheet.len() {
        1 => "The agent is waiting for your answer. Your next message answers it.".into(),
        count => {
            format!("The agent is waiting for {count} answers. Your next message answers them.")
                .into()
        }
    }
}
