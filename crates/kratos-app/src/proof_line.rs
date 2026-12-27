use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Svg,
    Window, div, px,
};

use crate::{
    agent::{Act, ICON_COLUMN, ICON_GAP, ICON_SIDE, OnAct, lines_changed, status_row},
    as_shown,
    assets::Icon,
    markdown::Scope,
    proof::{CheckedWork, FileChanged, Headline, Mark, Offer, ProofPart, ProofRow, Word},
    text_size::scaled,
    theme, ui,
};

const TEXT: f32 = 13.;
const MONO_TEXT: f32 = 12.5;
const ROW: f32 = 28.;
const LIST_HEIGHT: f32 = 300.;
const OUTPUT_HEIGHT: f32 = 220.;
const OUTPUT_LINE: f32 = 18.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProofAct {
    Toggle(ProofPart),
    OpenChange(SharedString),
    Take(Offer),
}

pub(crate) struct ProofPlace<'a> {
    pub(crate) entry: usize,
    pub(crate) offers: Offers,
    pub(crate) projects_command: Option<&'a str>,
    pub(crate) problem: Option<&'a SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offers {
    Shown,
    Hidden,
}

pub(crate) fn proof_line(
    work: &CheckedWork,
    rows: Vec<ProofRow>,
    place: &ProofPlace,
    scope: &Scope,
) -> Option<AnyElement> {
    let headline = work.headline(place.projects_command)?;
    let entry = place.entry;
    let can_open = !rows.is_empty();
    let is_open = can_open && work.is_open(ProofPart::Line);
    let offer = work
        .offer(place.projects_command)
        .filter(|_| place.offers == Offers::Shown);
    let line = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(head(&headline, entry).when(can_open, |head| {
            let icon = if is_open {
                Icon::CHEVRON_DOWN
            } else {
                Icon::CHEVRON_RIGHT
            };
            head.tab_index(0)
                .cursor_pointer()
                .hover(|style| style.text_color(theme::text()))
                .on_click(on(scope.act, entry, ProofAct::Toggle(ProofPart::Line)))
                .child(chevron(icon))
        }))
        .children(offer.map(|offer| offer_button(offer, entry, scope.act)));
    Some(
        div()
            .debug_selector(|| format!("proof-{entry}"))
            .pt(px(4.))
            .flex()
            .flex_col()
            .child(line)
            .children(place.problem.map(|problem| said_below(problem, entry)))
            .when(is_open, |proof| {
                proof.child(theme::on_card(|| opened(work, rows, entry, scope.act)))
            })
            .into_any_element(),
    )
}

fn on(
    act: &OnAct,
    entry: usize,
    what: ProofAct,
) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + use<> {
    let act = act.clone();
    move |_, window, cx| act(entry, Act::Proof(what.clone()), window, cx)
}

fn chevron(icon: Icon) -> Svg {
    icon.render(12., theme::text_muted())
}

fn mark_icon(mark: Mark) -> Svg {
    match mark {
        Mark::Passed => Icon::CHECK.render(ICON_SIDE, theme::green()),
        Mark::Failed => Icon::X.render(ICON_SIDE, theme::coral()),
        Mark::Late => Icon::PEN.render(ICON_SIDE, theme::orange()),
        Mark::Vanished => Icon::ALERT.render(ICON_SIDE, theme::orange()),
        Mark::Unknown => Icon::QUESTION.render(ICON_SIDE, theme::text_muted()),
    }
}

fn head(headline: &Headline, entry: usize) -> Stateful<Div> {
    let words = headline.words.iter().map(|word| match word {
        Word::Said(words) => div().flex_none().child(words.clone()),
        Word::Command(command) => mono(command.clone()).min_w_0().truncate(),
    });
    status_row(mark_icon(headline.mark))
        .id(("proof-line", entry))
        .debug_selector(|| format!("proof-line-{entry}"))
        .flex_1()
        .min_w_0()
        .rounded(px(6.))
        .text_color(theme::text_soft())
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(5.))
                .children(words),
        )
}

fn mono(text: SharedString) -> Div {
    div()
        .font_family(theme::MONO_FONT)
        .text_size(px(scaled(MONO_TEXT)))
        .child(text)
}

fn run_label(command: &SharedString) -> SharedString {
    format!("Run {command}").into()
}

fn offer_button(offer: Offer, entry: usize, act: &OnAct) -> Stateful<Div> {
    let (name, label) = match &offer {
        Offer::Run(command) => ("run-tests", run_label(&as_shown::short_command(command))),
        Offer::CountAsTest(_) => ("count-as-test", "Count it as a test".into()),
        Offer::SetTestCommand => ("set-test-command", "Set a test command".into()),
    };
    ui::quiet_button((name, entry), SharedString::default())
        .debug_selector(|| name.to_owned())
        .tab_index(0)
        .flex_shrink(1.)
        .max_w(px(260.))
        .child(div().min_w_0().truncate().child(label))
        .on_click(on(act, entry, ProofAct::Take(offer)))
}

fn said_below(problem: &SharedString, entry: usize) -> Div {
    div()
        .debug_selector(|| format!("proof-problem-{entry}"))
        .pl(px(ICON_COLUMN + ICON_GAP))
        .pb(px(4.))
        .text_size(px(scaled(TEXT)))
        .text_color(theme::text_muted())
        .child(problem.clone())
}

fn opened(work: &CheckedWork, rows: Vec<ProofRow>, entry: usize, act: &OnAct) -> Div {
    let shows_output = work.is_open(ProofPart::Output);
    let rows: Vec<AnyElement> = rows
        .into_iter()
        .enumerate()
        .flat_map(|(at, row)| match row {
            ProofRow::Output(output) => output_rows(&output, shows_output, entry, act),
            row => vec![shown_row(row, (entry, at), act)],
        })
        .collect();
    let list = div()
        .id(("proof-rows", entry))
        .max_h(px(LIST_HEIGHT))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .py(px(4.))
        .children(rows);
    detail_card()
        .debug_selector(|| format!("proof-open-{entry}"))
        .child(list)
}

pub(crate) fn detail_card() -> Div {
    div()
        .ml(px(ICON_COLUMN + ICON_GAP))
        .mt(px(4.))
        .mb(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.09))
        .bg(theme::well(0.6))
        .overflow_hidden()
        .text_size(px(scaled(TEXT)))
}

pub(crate) fn plain_row() -> Div {
    div()
        .flex_none()
        .min_h(px(ROW))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(9.))
}

fn row_name(name: SharedString) -> Div {
    mono(name).flex_1().min_w_0().truncate()
}

fn command_lines(command: &str) -> Div {
    div()
        .debug_selector(|| "proof-command".to_owned())
        .flex_1()
        .min_w_0()
        .py(px(4.))
        .children(
            command
                .lines()
                .map(|line| mono(line.to_owned().into()).truncate()),
        )
}

fn failed_test_row(name: SharedString) -> Div {
    plain_row()
        .child(Icon::X.render(12., theme::coral()))
        .child(row_name(name))
}

fn shown_row(row: ProofRow, (entry, at): (usize, usize), act: &OnAct) -> AnyElement {
    let late = |words: &'static str| div().flex_none().text_color(theme::orange()).child(words);
    match row {
        ProofRow::Vanished { test, how } => plain_row()
            .child(row_name(test))
            .child(late(how))
            .into_any_element(),
        ProofRow::File { path, lines, when } => plain_row()
            .id((SharedString::from(format!("proof-file-{entry}")), at))
            .debug_selector(|| format!("proof-file-{path}"))
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(on(act, entry, ProofAct::OpenChange(path.clone())))
            .child(Icon::PEN.render(13., theme::text_muted()))
            .child(row_name(path))
            .children(lines_changed(lines))
            .when(when == FileChanged::AfterTests, |row| {
                row.child(late("changed after"))
            })
            .child(chevron(Icon::CHEVRON_RIGHT))
            .into_any_element(),
        ProofRow::Tests { command, result } => plain_row()
            .child(Icon::TERMINAL.render(13., theme::text_muted()))
            .child(command_lines(&command))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::text_muted())
                    .child(result),
            )
            .into_any_element(),
        row => {
            let toggle = on(act, entry, ProofAct::Toggle(ProofPart::EveryFailedTest));
            shown_failed_test(row, toggle).unwrap_or_else(|| div().into_any_element())
        }
    }
}

pub(crate) fn shown_failed_test(
    row: ProofRow,
    toggle: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Option<AnyElement> {
    match row {
        ProofRow::FailedTest(name) => Some(failed_test_row(name).into_any_element()),
        ProofRow::MoreFailedTests(more) => Some(more_failed_tests(more, toggle).into_any_element()),
        ProofRow::FewerFailedTests => Some(fewer_failed_tests(toggle).into_any_element()),
        _ => None,
    }
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;

fn more_failed_tests(
    more: usize,
    toggle: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let tests = if more == 1 { "test" } else { "tests" };
    let label = format!("+ {} more failed {tests}", crate::proof::with_commas(more));
    fold_row(
        "more-failed-tests",
        label.into(),
        Icon::CHEVRON_RIGHT,
        Box::new(toggle),
    )
}

fn fewer_failed_tests(
    toggle: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = format!("Show first {}", crate::proof::FAILED_TESTS_AT_FIRST);
    fold_row(
        "more-failed-tests",
        label.into(),
        Icon::CHEVRON_DOWN,
        Box::new(toggle),
    )
}

fn fold_row(name: &'static str, label: SharedString, icon: Icon, toggle: OnClick) -> Stateful<Div> {
    plain_row()
        .id(name)
        .debug_selector(|| name.to_owned())
        .tab_index(0)
        .cursor_pointer()
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text()))
        .on_click(toggle)
        .child(chevron(icon))
        .child(label)
}

fn output_rows(output: &str, is_open: bool, entry: usize, act: &OnAct) -> Vec<AnyElement> {
    let toggle = Box::new(on(act, entry, ProofAct::Toggle(ProofPart::Output)));
    let (label, icon) = if is_open {
        ("Hide the output", Icon::CHEVRON_DOWN)
    } else {
        ("See the output", Icon::CHEVRON_RIGHT)
    };
    let fold = fold_row("test-output", label.into(), icon, toggle).into_any_element();
    let shown =
        is_open.then(|| output_box(("proof-output", entry).into(), output).into_any_element());
    [Some(fold), shown].into_iter().flatten().collect()
}

pub(crate) fn output_box(id: gpui::ElementId, output: &str) -> Stateful<Div> {
    let is_long = output.lines().count() as f32 * scaled(OUTPUT_LINE) > OUTPUT_HEIGHT;
    let lines = output.lines().map(|line| {
        div()
            .whitespace_nowrap()
            .min_h(px(scaled(OUTPUT_LINE)))
            .child(line.to_owned())
    });
    div()
        .id(id)
        .debug_selector(|| "test-output-text".to_owned())
        .flex_none()
        .max_h(px(OUTPUT_HEIGHT))
        .overflow_scroll()
        .when(is_long, gpui::InteractiveElement::occlude)
        .flex()
        .flex_col()
        .items_start()
        .px(px(12.))
        .py(px(7.))
        .border_t_1()
        .border_color(theme::divider())
        .font_family(theme::MONO_FONT)
        .font_weight(FontWeight::NORMAL)
        .text_size(px(scaled(12.)))
        .line_height(px(scaled(OUTPUT_LINE)))
        .text_color(theme::text_muted())
        .children(lines)
}
