use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};

use crate::{
    frost::{capsule_glass, drop_shadow},
    theme, ui,
};

const HEIGHT: f32 = 38.;
const RADIUS: f32 = 11.;
const REASON_GIVES_WAY: f32 = 1000.;

pub(crate) struct AlertWords {
    pub(crate) title: SharedString,
    pub(crate) reason: SharedString,
    pub(crate) in_full: SharedString,
}

pub(crate) fn alert_row(
    mark: impl IntoElement,
    words: AlertWords,
    buttons: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let AlertWords {
        title,
        reason,
        in_full,
    } = words;
    let row = div()
        .debug_selector(|| "alert".to_owned())
        .occlude()
        .w_full()
        .h(px(HEIGHT))
        .pl(px(12.))
        .pr(px(5.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .child(div().flex_none().child(mark))
        .child(said(title, reason, in_full))
        .children(
            buttons
                .into_iter()
                .map(|button| div().flex_none().child(button)),
        );
    capsule_glass(
        RADIUS,
        row.rounded(px(RADIUS))
            .border_1()
            .border_color(theme::glass_rim())
            .shadow(vec![drop_shadow(6., 18., 0.3)]),
    )
    .into_any_element()
}

pub(crate) fn choice_card(
    mark: impl IntoElement,
    (title, detail): (SharedString, SharedString),
    choices: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let heading = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_none().child(mark))
        .child(medium(title));
    let card = div()
        .debug_selector(|| "choice-card".to_owned())
        .occlude()
        .w_full()
        .px(px(12.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_size(px(13.))
        .child(heading)
        .when(!detail.is_empty(), |card| {
            card.child(div().text_color(theme::text_muted()).child(detail))
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .children(choices),
        );
    capsule_glass(
        RADIUS,
        card.rounded(px(RADIUS))
            .border_1()
            .border_color(theme::glass_rim())
            .shadow(vec![drop_shadow(6., 18., 0.3)]),
    )
    .into_any_element()
}

fn said(title: SharedString, reason: SharedString, in_full: SharedString) -> impl IntoElement {
    let has_more = !in_full.is_empty();
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .gap(px(8.))
        .child(medium(title))
        .child(
            div()
                .min_w_0()
                .flex_shrink(REASON_GIVES_WAY)
                .truncate()
                .text_color(theme::text_muted())
                .child(reason),
        );
    words
        .id("alert-words")
        .when(has_more, |words| words.tooltip(ui::hint(in_full)))
}

fn medium(title: SharedString) -> Div {
    div()
        .debug_selector(|| "alert-title".to_owned())
        .min_w_0()
        .flex_shrink(1.)
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .child(title)
}
