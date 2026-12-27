use std::time::SystemTime;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Rgba, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};

use crate::{
    agent::helpers_side,
    assets::Icon,
    helper_tiles::{HelperAct, LOOKS_AGAIN, Pulse, Refresh, Tile},
    helpers::{Condition, Helper, Run},
    markdown::Scope,
    motion::Glide,
    theme, ui,
};

const TOP: f32 = 38.;
const BUTTON: f32 = 26.;
const BESIDE: f32 = 16.;
const ENTRY: usize = usize::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Contents {
    Nothing,
    All(Vec<Tile>),
    One(Box<Tile>),
}

pub(crate) struct HelperPanel {
    contents: Contents,
    color: Rgba,
    refresh: Refresh,
}

impl EventEmitter<HelperAct> for HelperPanel {}

impl HelperPanel {
    pub(crate) fn new() -> Self {
        Self {
            contents: Contents::Nothing,
            color: theme::text(),
            refresh: Refresh::idle(),
        }
    }

    pub(crate) fn show(&mut self, contents: Contents, color: Rgba) {
        self.contents = contents;
        self.color = color;
    }

    fn top(content: impl IntoElement, cx: &Context<Self>) -> Div {
        div()
            .h(px(TOP))
            .flex_none()
            .pl(px(8.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::divider())
            .text_size(px(14.))
            .child(content)
            .child(
                ui::icon_button("close-helpers", BUTTON, 6.)
                    .debug_selector(|| "close-helpers".to_owned())
                    .tooltip(ui::hint("Close the panel (Esc)"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HelperAct::Close)))
                    .child(Icon::X.render(14., theme::text_muted())),
            )
    }

    fn one(tile: &Tile, now: SystemTime, cx: &Context<Self>) -> Div {
        let back = ui::icon_button("all-helpers", BUTTON, 6.)
            .debug_selector(|| "all-helpers".to_owned())
            .tooltip(ui::hint("All helpers"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(HelperAct::OpenAll)))
            .child(Icon::CHEVRON_LEFT.render(14., theme::text_muted()));
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(back)
            .child(tile.agent.logo(14.))
            .child(name(tile, theme::text()))
            .child(
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .text_color(theme::text_muted())
                    .child(tile.time(now)),
            );
        Self::top(words, cx)
    }

    fn all(tiles: &[Tile], pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Div {
        let title = div()
            .flex_1()
            .pl(px(8.))
            .font_weight(FontWeight::MEDIUM)
            .child("Helpers");
        let groups = [
            ("Failed", Group::Failed),
            ("Working", Group::Working),
            ("Done", Group::Done),
            ("Stopped", Group::Stopped),
        ];
        let groups = groups.into_iter().filter_map(|(heading, group)| {
            let rows: Vec<Stateful<Div>> = tiles
                .iter()
                .filter(|tile| Group::of(&tile.run) == group)
                .map(|tile| {
                    let id = tile.id.clone();
                    row(tile, pulse, now).on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone()))),
                    )
                })
                .collect();
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(BESIDE))
                            .pt(px(14.))
                            .pb(px(4.))
                            .text_size(px(13.))
                            .text_color(theme::text_muted())
                            .child(heading),
                    )
                    .children(rows)
            })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(Self::top(title, cx))
            .child(
                div()
                    .id("helper-list")
                    .debug_selector(|| "helper-list".to_owned())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(12.))
                    .children(groups),
            )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Failed,
    Working,
    Done,
    Stopped,
}

impl Group {
    fn of(run: &Run) -> Self {
        match run {
            Run::Failed { .. } => Self::Failed,
            Run::Working => Self::Working,
            Run::Done => Self::Done,
            Run::Stopped => Self::Stopped,
        }
    }
}

impl Render for HelperPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = SystemTime::now();
        let conditions: Vec<Condition> = match &self.contents {
            Contents::Nothing => Vec::new(),
            Contents::All(tiles) => tiles.iter().map(|tile| tile.condition(now)).collect(),
            Contents::One(tile) => match tile.condition(now) {
                Condition::Working => vec![Condition::Quiet { minutes: 0 }],
                other => vec![other],
            },
        };
        let pulse = self.refresh.pulse(&conditions, self.color, window, cx);
        match &self.contents {
            Contents::Nothing => div(),
            Contents::All(tiles) => Self::all(tiles, pulse, now, cx),
            Contents::One(tile) => Self::one(tile, now, cx),
        }
    }
}

fn name(tile: &Tile, color: Rgba) -> Div {
    div()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(tile.name.clone())
}

fn second_line(tile: &Tile, condition: Condition) -> (SharedString, Rgba) {
    let words = match (&tile.run, condition) {
        (_, Condition::WaitsForFixes) => LOOKS_AGAIN.into(),
        (Run::Failed { why }, _) => {
            return (format!("Failed. {why}").into(), theme::coral());
        }
        (Run::Working, Condition::NeedsApproval) => "Needs approval".into(),
        (Run::Working, Condition::HasQuestion) => "Has a question".into(),
        (Run::Working, Condition::Quiet { minutes }) if tile.words.before.is_empty() => {
            format!("No update for {minutes}m").into()
        }
        (Run::Working, Condition::Quiet { minutes }) => {
            format!("No update for {minutes}m. Last step: {}", tile.words.before).into()
        }
        (Run::Working, _) => tile.doing(),
        (Run::Done, _) => tile.found.clone(),
        (Run::Stopped, _) => tile.words.before.clone(),
    };
    (words, theme::text_muted())
}

fn row(tile: &Tile, pulse: Pulse, now: SystemTime) -> Stateful<Div> {
    let condition = tile.condition(now);
    let (words, color) = second_line(tile, condition);
    let id = tile.id.as_str().to_owned();
    div()
        .id(SharedString::from(format!("helper-row-{id}")))
        .debug_selector(move || format!("helper-row-{id}"))
        .tab_index(0)
        .w_full()
        .px(px(BESIDE))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(11.))
        .text_size(px(13.))
        .line_height(px(18.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(div().flex_none().child(tile.agent.logo(14.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(name(tile, theme::text()))
                .when(!words.is_empty(), |lines| {
                    lines.child(div().truncate().text_color(color).child(words))
                }),
        )
        .child(
            div()
                .flex_none()
                .text_color(theme::text_muted())
                .child(tile.time(now)),
        )
        .child(pulse.mark(condition))
}

fn model_line(model: SharedString) -> Option<Div> {
    (!model.is_empty()).then(|| {
        div()
            .flex_none()
            .text_size(px(13.))
            .text_color(theme::text_muted())
            .child(model)
    })
}

pub(crate) fn helpers_chat(helper: &Helper, chat: AnyElement) -> AnyElement {
    div()
        .debug_selector(|| "helper-chat".to_owned())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .children(model_line(helper.model()).map(|line| line.px(px(BESIDE)).pt(px(12.))))
        .child(div().flex_1().min_h_0().child(chat))
        .into_any_element()
}

pub(crate) fn helpers_talk(helper: &Helper, scroll: &Glide, scope: &Scope) -> AnyElement {
    let model = helper.model();
    scroll
        .over(
            div()
                .id("helper-talk")
                .debug_selector(|| "helper-talk".to_owned())
                .track_scroll(&scroll.handle)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(BESIDE))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(model_line(model))
                .children(
                    helpers_side(&helper.turn, ENTRY, scope)
                        .into_iter()
                        .map(|row| div().flex_none().w_full().child(row)),
                ),
        )
        .into_any_element()
}
