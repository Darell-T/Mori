use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, div, px, relative,
};

use crate::{
    agent::{Act, ICON_COLUMN, ICON_GAP, ICON_SIDE, OnAct, status_row},
    assets::Icon,
    provider::Provider,
    review::{Below, Fate, FoundProblem, ReviewAct, ReviewLine, ShownReview, problems_words},
    text_size::scaled,
    theme, ui,
};

const TEXT: f32 = 13.;
const PLACE_TEXT: f32 = 12.;
const PLACE_WIDTH: f32 = 0.42;
const TICK: f32 = 16.;
const LIST_HEIGHT: f32 = 360.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Newest {
    Yes,
    No,
}

pub(crate) struct ReviewPlace<'a> {
    pub(crate) entry: usize,
    pub(crate) newest: Newest,
    pub(crate) runs_on: Option<Provider>,
    pub(crate) act: &'a OnAct,
}

pub(crate) fn review_line(review: &ShownReview, place: &ReviewPlace) -> Option<AnyElement> {
    let line = review.line()?;
    let entry = place.entry;
    let can_open = line.below != Below::Nothing;
    let is_open = can_open && review.is_open();
    let head = head(&line, place).when(can_open, |head| {
        let icon = if is_open {
            Icon::CHEVRON_DOWN
        } else {
            Icon::CHEVRON_RIGHT
        };
        head.tab_index(0)
            .cursor_pointer()
            .hover(|style| style.text_color(theme::text()))
            .on_click(on(place, ReviewAct::OpenOrClose))
            .child(icon.render(12., theme::text_muted()))
    });
    let opened = is_open.then(|| theme::on_card(|| opened(review, line.below, place)));
    Some(
        div()
            .debug_selector(|| format!("review-{entry}"))
            .flex()
            .flex_col()
            .child(head)
            .children(opened)
            .into_any_element(),
    )
}

fn on(
    place: &ReviewPlace,
    what: ReviewAct,
) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + use<> {
    let (act, entry) = (place.act.clone(), place.entry);
    move |_, window, cx| act(entry, Act::Review(what), window, cx)
}

fn head(line: &ReviewLine, place: &ReviewPlace) -> Stateful<Div> {
    let entry = place.entry;
    let mark = match place.runs_on {
        Some(agent) => agent.logo(ICON_SIDE).into_any_element(),
        None => Icon::ALERT
            .render(ICON_SIDE, theme::text_muted())
            .into_any_element(),
    };
    status_row(mark)
        .id(("review-line", entry))
        .debug_selector(|| format!("review-line-{entry}"))
        .min_w_0()
        .rounded(px(6.))
        .text_color(theme::text_soft())
        .child(
            div()
                .min_w_0()
                .flex()
                .gap(px(5.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(line.who),
                )
                .child(div().min_w_0().truncate().child(line.said.clone())),
        )
}

fn opened(review: &ShownReview, below: Below, place: &ReviewPlace) -> Div {
    let entry = place.entry;
    let can_decide = place.newest == Newest::Yes && review.waits_for_decision();
    let rows = match below {
        Below::Nothing => Vec::new(),
        Below::Reason(why) => vec![reason(why)],
        Below::Problems(problems) => problems
            .into_iter()
            .enumerate()
            .map(|(at, problem)| problem_row(problem, at, can_decide, place))
            .collect(),
    };
    let list = div()
        .id(("review-rows", entry))
        .max_h(px(LIST_HEIGHT))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .children(rows);
    div()
        .debug_selector(|| format!("review-open-{entry}"))
        .ml(px(ICON_COLUMN + ICON_GAP))
        .mt(px(4.))
        .mb(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.09))
        .bg(theme::well(0.6))
        .overflow_hidden()
        .text_size(px(scaled(TEXT)))
        .child(list)
        .when(can_decide, |card| card.child(decisions(review, place)))
}

fn reason(why: SharedString) -> AnyElement {
    div()
        .px(px(13.))
        .py(px(10.))
        .text_color(theme::text_soft())
        .child(why)
        .into_any_element()
}

fn problem_row(
    problem: FoundProblem,
    at: usize,
    can_decide: bool,
    place: &ReviewPlace,
) -> AnyElement {
    let entry = place.entry;
    let is_quiet = matches!(problem.fate, Fate::Unticked | Fate::LeftUnchanged);
    let color = if is_quiet {
        theme::text_muted()
    } else {
        theme::text()
    };
    let end = match problem.fate {
        Fate::Sent => Some("Sent to the agent"),
        Fate::LeftUnchanged => Some("Left unchanged"),
        Fate::Ticked | Fate::Unticked | Fate::Listed => None,
    };
    let row = div()
        .id((SharedString::from(format!("review-problem-{entry}")), at))
        .debug_selector(|| format!("review-problem-{at}"))
        .flex_none()
        .px(px(13.))
        .py(px(10.))
        .flex()
        .items_start()
        .gap(px(10.))
        .when(at > 0, |row| {
            row.border_t_1().border_color(theme::ink(0.07))
        });
    let words = div()
        .flex_1()
        .min_w_0()
        .text_color(color)
        .child(problem.what);
    let file = problem.place.map(|place| {
        div()
            .max_w_full()
            .truncate()
            .font_family(theme::MONO_FONT)
            .text_size(px(scaled(PLACE_TEXT)))
            .child(place)
    });
    let end = div()
        .flex_none()
        .max_w(relative(PLACE_WIDTH))
        .flex()
        .flex_col()
        .items_end()
        .gap(px(3.))
        .text_color(theme::text_muted())
        .children(file)
        .children(end);
    row.when(can_decide, |row| {
        row.tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(theme::ink(0.035)))
            .on_click(on(place, ReviewAct::Tick(at)))
            .child(tick_box(problem.fate))
    })
    .child(words)
    .child(end)
    .into_any_element()
}

fn tick_box(fate: Fate) -> Div {
    let tick = div()
        .size(px(TICK))
        .mt(px(2.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1();
    if fate == Fate::Ticked {
        tick.border_color(theme::text())
            .bg(theme::text())
            .child(Icon::CHECK.render(10., theme::window()))
    } else {
        tick.border_color(theme::ink(0.25))
    }
}

fn decisions(review: &ShownReview, place: &ReviewPlace) -> Div {
    let picked = review.picked().len();
    let is_sending = review.is_sending();
    let label = match (is_sending, picked) {
        (true, _) => "Sending…".to_owned(),
        (false, 0) => "Select a problem".to_owned(),
        (false, picked) => format!("Ask agent to fix {}", problems_words(picked)),
    };
    let can_fix = !is_sending && picked > 0;
    let fix = if can_fix {
        ui::primary_button("fix-problems", label)
            .tab_index(0)
            .on_click(on(place, ReviewAct::FixTicked))
    } else {
        ui::quiet_button("fix-problems", label)
            .cursor_default()
            .text_color(theme::text_muted())
    };
    let leave = ui::text_button("leave-as-is", "Leave it as it is")
        .debug_selector(|| "leave-as-is".to_owned())
        .tab_index(0)
        .on_click(on(place, ReviewAct::LeaveAsIs));
    let buttons = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .child(fix.debug_selector(|| "fix-problems".to_owned()))
        .when(!is_sending, |buttons| buttons.child(leave));
    div()
        .flex_none()
        .pl(px(13. + TICK + 10.))
        .pr(px(13.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .border_t_1()
        .border_color(theme::ink(0.07))
        .child(buttons)
        .children(review.why_not_submitted().map(|problem| {
            div()
                .debug_selector(|| "review-not-sent".to_owned())
                .text_color(theme::text_muted())
                .child(problem.clone())
        }))
}
