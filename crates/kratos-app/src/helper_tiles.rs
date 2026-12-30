use std::{
    f32::consts::TAU,
    time::{Duration, SystemTime},
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Rgba, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, px, size,
};
use kratos_protocol::HelperId;

use crate::{
    advisor::{self, AdvisorDisplay},
    agent::{Answer, StepWords, in_two_units},
    approval_box::Wish,
    assets::Icon,
    diff,
    frost::capsule_glass,
    helpers::{Condition, Run},
    lift::lift,
    live::{Lines, WorkClock},
    motion,
    provider::{Model, ModelIcon, Provider},
    theme::{self, Backing},
    ui,
};

const MOST_BIG: usize = 3;
const COLUMNS: usize = 3;
const MOST_SMALL: usize = COLUMNS * 2;
const RADIUS: f32 = 12.;
const TUCKED_RADIUS: f32 = 14.;
const TUCKED_UNDER: f32 = 16.;
const GAP: f32 = 6.;
const NAME: f32 = 13.5;
const TEXT: f32 = 13.;
const DETAIL: f32 = 12.5;
const LINE: f32 = 19.;
const TALLEST_WISH: f32 = 76.;
const MARK_COLUMN: f32 = 14.;
const DOT: f32 = 8.;
const PULSE_SECONDS: f32 = 1.6;
const FAINTEST: f32 = 0.45;
pub(crate) const LOOKS_AGAIN: &str = "Looks again after fixes";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tile {
    pub(crate) id: HelperId,
    pub(crate) name: SharedString,
    pub(crate) agent: Provider,
    pub(crate) model: Option<Model>,
    pub(crate) run: Run,
    pub(crate) clock: WorkClock,
    pub(crate) heard_at: SystemTime,
    pub(crate) words: StepWords,
    pub(crate) found: SharedString,
    pub(crate) edited: Option<Lines>,
    pub(crate) waits: Waits,
    pub(crate) advisor: Option<AdvisorDisplay>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Waits {
    Nothing,
    Approval(Wish),
    ApprovalInPanel,
    Answer,
    Fixes { round: u8, most: u8 },
}

impl Waits {
    pub(crate) fn needs_approval(&self) -> bool {
        matches!(self, Self::Approval(_) | Self::ApprovalInPanel)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Room {
    Plenty,
    Little,
    NamesOnly,
    BehindMessageBox,
}

pub(crate) enum HelperAct {
    Open(HelperId),
    OpenAll,
    Answer(HelperId, Answer),
}

impl Tile {
    pub(crate) fn time(&self, now: SystemTime) -> SharedString {
        self.clock
            .so_far(now)
            .map(|time| in_two_units(time.as_secs()))
            .unwrap_or_default()
            .into()
    }

    pub(crate) fn doing(&self) -> SharedString {
        if self.words.now.is_empty() {
            "Starting".into()
        } else {
            self.words.now.clone()
        }
    }

    pub(crate) fn icon(&self) -> ModelIcon {
        self.agent.icon_running(self.model)
    }

    fn is_building(&self) -> bool {
        self.edited.is_some()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Pulse {
    color: Rgba,
}

impl Pulse {
    fn strength_at(seconds: f32) -> f32 {
        let dip = (1. - (seconds / PULSE_SECONDS * TAU).cos()) / 2.;
        1. - (1. - FAINTEST) * dip
    }

    fn dot(self, strength: f32) -> AnyElement {
        div()
            .size(px(DOT))
            .rounded_full()
            .bg(self.color)
            .opacity(strength)
            .into_any_element()
    }

    fn beating_dot(self) -> AnyElement {
        lift(size(px(DOT), px(DOT)), move |window, cx| {
            self.dot(Self::strength_at(motion::beat(window, cx)))
        })
        .into_any_element()
    }

    pub(crate) fn mark(self, condition: Condition) -> Div {
        let shown: AnyElement = match condition {
            Condition::Failed => Icon::X
                .render(MARK_COLUMN, theme::coral())
                .into_any_element(),
            Condition::Done => Icon::CHECK
                .render(MARK_COLUMN, theme::green())
                .into_any_element(),
            Condition::Stopped => Icon::STOP
                .render(MARK_COLUMN - 3., theme::text_muted())
                .into_any_element(),
            Condition::Quiet { .. }
            | Condition::NeedsApproval
            | Condition::HasQuestion
            | Condition::WaitsForFixes => self.dot(1.),
            Condition::Working => self.beating_dot(),
        };
        div()
            .w(px(MARK_COLUMN))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(shown)
    }
}

pub(crate) struct Refresh(Task<()>);

impl Refresh {
    pub(crate) fn idle() -> Self {
        Self(Task::ready(()))
    }

    pub(crate) fn pulse<V: 'static>(
        &mut self,
        conditions: &[Condition],
        color: Rgba,
        cx: &mut Context<V>,
    ) -> Pulse {
        self.0 = Task::ready(());
        let is_running = conditions.iter().any(|condition| condition.is_running());
        if is_running {
            self.0 = cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                view.update(cx, |_, cx| cx.notify()).ok();
            });
        }
        Pulse { color }
    }
}

pub(crate) struct HelperTiles {
    tiles: Vec<Tile>,
    room: Room,
    color: Rgba,
    backing: Backing,
    refresh: Refresh,
}

impl EventEmitter<HelperAct> for HelperTiles {}

impl HelperTiles {
    pub(crate) fn new() -> Self {
        Self {
            tiles: Vec::new(),
            room: Room::Plenty,
            color: theme::text(),
            backing: Backing::Glass,
            refresh: Refresh::idle(),
        }
    }

    pub(crate) fn show(&mut self, tiles: Vec<Tile>, room: Room, (color, backing): (Rgba, Backing)) {
        self.tiles = tiles;
        self.room = room;
        self.color = color;
        self.backing = backing;
    }

    pub(crate) fn room(&self) -> Option<Room> {
        let is_working = self.tiles.iter().any(|tile| tile.run == Run::Working);
        let is_shown = match self.room {
            Room::BehindMessageBox => is_working,
            Room::Plenty | Room::Little | Room::NamesOnly => !self.tiles.is_empty(),
        };
        is_shown.then_some(self.room)
    }

    fn asking(&self) -> Option<(&Tile, &Wish)> {
        self.tiles.iter().find_map(|tile| match &tile.waits {
            Waits::Approval(wish) if tile.run == Run::Working => Some((tile, wish)),
            _ => None,
        })
    }

    fn others(&self) -> Vec<&Tile> {
        let asking = self.asking().map(|(tile, _)| &tile.id);
        self.tiles
            .iter()
            .filter(|tile| Some(&tile.id) != asking)
            .collect()
    }

    fn ask_card(&self, pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Option<Div> {
        let (tile, wish) = self.asking()?;
        let id = tile.id.clone();
        let answer = |label: &'static str, answer: Answer| {
            let (id, name) = (tile.id.clone(), tile.id.as_str().to_owned());
            let button = if answer == Answer::Allow {
                ui::primary_button(label, label)
            } else {
                ui::wide_button(label, label).flex_none()
            };
            button
                .tab_index(0)
                .debug_selector(move || format!("helper-{name}-{label}"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(HelperAct::Answer(id.clone(), answer));
                }))
        };
        let heading = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(agent_mark(tile.icon()))
            .child(tile_name(tile, Condition::NeedsApproval))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_soft())
                    .child(wish.wants.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(theme::text_muted())
                    .child(tile.time(now)),
            )
            .child(pulse.mark(Condition::NeedsApproval));
        let exactly = div()
            .id("helper-wants")
            .debug_selector(|| "helper-wants".to_owned())
            .flex_1()
            .min_w_0()
            .max_h(px(TALLEST_WISH))
            .overflow_y_scroll()
            .font_family(theme::MONO_FONT)
            .text_size(px(DETAIL))
            .text_color(theme::text())
            .child(wish.exactly.clone());
        let card = tile_box(tile)
            .px(px(11.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(heading)
            .children(wish.why.clone().map(|why| {
                div()
                    .text_size(px(DETAIL))
                    .text_color(theme::text_muted())
                    .child(why)
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_end()
                    .gap(px(6.))
                    .child(exactly)
                    .child(answer("Deny", Answer::Deny))
                    .child(answer("Allow", Answer::Allow)),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone()))));
        Some(
            div()
                .w_full()
                .pb(px(GAP))
                .child(capsule_glass(RADIUS, card)),
        )
    }

    fn big(&self, pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Div {
        let others = self.others();
        let is_any_working = others.iter().any(|tile| tile.run == Run::Working);
        let columns = if is_any_working {
            others.len()
        } else {
            COLUMNS
        };
        grid(columns).children(others.into_iter().map(|tile| {
            let id = tile.id.clone();
            capsule_glass(
                RADIUS,
                big_tile(tile, pulse, now)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone())))),
            )
        }))
    }

    fn small(&self, pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Div {
        let mut order = self.others();
        order.sort_by_key(|tile| place_in_line(tile.condition(now)));
        let shown = if order.len() > MOST_SMALL {
            MOST_SMALL - 1
        } else {
            order.len()
        };
        let rest: Vec<Condition> = order
            .split_off(shown)
            .into_iter()
            .map(|tile| tile.condition(now))
            .collect();
        let tiles = order.into_iter().map(|tile| {
            let id = tile.id.clone();
            capsule_glass(
                RADIUS,
                small_tile(tile, self.room, pulse, now)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone())))),
            )
        });
        grid(COLUMNS)
            .children(tiles)
            .when(!rest.is_empty(), |tiles| {
                tiles.child(capsule_glass(
                    RADIUS,
                    div()
                        .id("helpers-rest")
                        .debug_selector(|| "helpers-rest".to_owned())
                        .tab_index(0)
                        .h(px(LINE + 10.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(theme::ink(0.06))
                        .text_size(px(DETAIL))
                        .text_color(theme::text_muted())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HelperAct::OpenAll)))
                        .child(div().min_w_0().truncate().child(rest_words(&rest))),
                ))
            })
    }

    fn other_tiles(&self, pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Option<Div> {
        let has_room = self.room == Room::Plenty && self.tiles.len() <= MOST_BIG;
        (!self.others().is_empty()).then(|| {
            if has_room {
                theme::on_card(|| self.big(pulse, now, cx))
            } else {
                self.small(pulse, now, cx)
            }
        })
    }

    fn tucked(&self, cx: &Context<Self>) -> Div {
        let working = || self.tiles.iter().filter(|tile| tile.run == Run::Working);
        let kinds = [(false, "reading"), (true, "building")];
        let groups = kinds.into_iter().filter_map(|(is_building, word)| {
            let mut icons: Vec<ModelIcon> = Vec::new();
            let mut count = 0;
            for tile in working().filter(|tile| tile.is_building() == is_building) {
                count += 1;
                if !icons.contains(&tile.icon()) {
                    icons.push(tile.icon());
                }
            }
            (count > 0).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .children(icons.into_iter().map(agent_mark))
                    .child(format!("{count} {word}"))
            })
        });
        let asking = working().filter(|tile| tile.waits.needs_approval()).count();
        let asks = match asking {
            0 => None,
            1 => Some("1 needs approval".to_owned()),
            many => Some(format!("{many} need approval")),
        };
        div()
            .px(px(12.))
            .mb(px(-TUCKED_UNDER - GAP))
            .child(capsule_glass(
                TUCKED_RADIUS,
                div()
                    .id("helpers-tucked")
                    .debug_selector(|| "helpers-tucked".to_owned())
                    .tab_index(0)
                    .w_full()
                    .px(px(13.))
                    .pt(px(8.))
                    .pb(px(TUCKED_UNDER + 8.))
                    .flex()
                    .gap(px(18.))
                    .rounded_t(px(TUCKED_RADIUS))
                    .border_1()
                    .border_color(theme::ink(0.1))
                    .text_size(px(TEXT))
                    .line_height(px(LINE))
                    .text_color(theme::text_soft())
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HelperAct::OpenAll)))
                    .children(groups)
                    .children(asks.map(|asks| div().text_color(theme::text()).child(asks))),
            ))
    }
}

impl Render for HelperTiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = SystemTime::now();
        let Some(room) = self.room() else {
            self.refresh = Refresh::idle();
            return div();
        };
        if room == Room::BehindMessageBox {
            self.refresh = Refresh::idle();
            return theme::drawn_over(self.backing, || theme::on_card(|| self.tucked(cx)));
        }
        let conditions: Vec<Condition> =
            self.tiles.iter().map(|tile| tile.condition(now)).collect();
        let pulse = self.refresh.pulse(&conditions, self.color, cx);
        theme::drawn_over(self.backing, || {
            let ask = theme::on_card(|| self.ask_card(pulse, now, cx));
            div()
                .w_full()
                .flex()
                .flex_col()
                .children(ask)
                .children(self.other_tiles(pulse, now, cx))
        })
        .debug_selector(|| "helper-tiles".to_owned())
    }
}

fn grid(columns: usize) -> Div {
    div()
        .w_full()
        .grid()
        .grid_cols(u16::try_from(columns).unwrap_or(1))
        .gap(px(GAP))
        .pb(px(3.))
}

fn agent_mark(icon: ModelIcon) -> AnyElement {
    div().flex_none().child(icon.logo(13.)).into_any_element()
}

fn tile_box(tile: &Tile) -> Stateful<Div> {
    let name = tile.id.as_str().to_owned();
    div()
        .id(SharedString::from(format!("helper-{name}")))
        .debug_selector(move || format!("helper-{name}"))
        .tab_index(0)
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(theme::ink(0.1))
        .text_size(px(TEXT))
        .line_height(px(LINE))
        .cursor_pointer()
        .hover(|style| style.border_color(theme::ink(0.22)))
}

fn tile_name(tile: &Tile, condition: Condition) -> Div {
    let color = match condition {
        Condition::Done | Condition::Stopped => theme::text_muted(),
        Condition::Failed
        | Condition::NeedsApproval
        | Condition::HasQuestion
        | Condition::WaitsForFixes
        | Condition::Quiet { .. }
        | Condition::Working => theme::text(),
    };
    div()
        .min_w_0()
        .truncate()
        .text_size(px(NAME))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(tile.name.clone())
}

fn status_words(tile: &Tile, condition: Condition) -> Div {
    let (words, color) = match condition {
        Condition::Failed => ("Failed".into(), theme::coral()),
        Condition::Done => ("Done".into(), theme::green()),
        Condition::Stopped => ("Stopped".into(), theme::text_muted()),
        Condition::Quiet { minutes } => (
            SharedString::from(format!("No update for {minutes}m")),
            theme::text_soft(),
        ),
        Condition::NeedsApproval => ("Needs approval".into(), theme::text()),
        Condition::HasQuestion => ("Has a question".into(), theme::text()),
        Condition::WaitsForFixes => (LOOKS_AGAIN.into(), theme::text_soft()),
        Condition::Working => (tile.doing(), theme::text_soft()),
    };
    div().min_w_0().truncate().text_color(color).child(words)
}

fn big_tile(tile: &Tile, pulse: Pulse, now: SystemTime) -> Stateful<Div> {
    let condition = tile.condition(now);
    let line = || div().w_full().flex().items_center().gap(px(7.));
    let last = match (&tile.waits, &tile.run) {
        (Waits::Fixes { round, most }, _) => format!("Round {round} of {most}").into(),
        (_, Run::Failed { why }) => why.clone(),
        (_, Run::Done) => tile.found.clone(),
        (_, Run::Working | Run::Stopped) => {
            tile.model.map(|model| model.label()).unwrap_or_default()
        }
    };
    let lines = match (condition, tile.edited) {
        (Condition::Working | Condition::Quiet { .. }, Some(Lines::Counted { added, removed })) => {
            Some(diff::line_counts(added, removed).font_family(theme::UI_FONT))
        }
        _ => None,
    };
    tile_box(tile)
        .px(px(11.))
        .py(px(7.))
        .flex()
        .flex_col()
        .child(
            line()
                .child(agent_mark(tile.icon()))
                .child(tile_name(tile, condition).flex_1())
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(tile.time(now)),
                ),
        )
        .child(
            line()
                .child(pulse.mark(condition))
                .child(status_words(tile, condition))
                .children(lines),
        )
        .child(
            line()
                .h(px(LINE))
                .text_size(px(DETAIL))
                .text_color(theme::text_muted())
                .child(div().flex_1().min_w_0().truncate().child(last))
                .children(tile.advisor.as_ref().map(|display| {
                    advisor::mark(display).debug_selector(|| "tile-advisor".to_owned())
                })),
        )
}

fn small_tile(tile: &Tile, room: Room, pulse: Pulse, now: SystemTime) -> Stateful<Div> {
    let condition = tile.condition(now);
    let (words, color): (SharedString, Rgba) = match condition {
        Condition::Failed => ("Failed".into(), theme::coral()),
        Condition::Done => ("Done".into(), theme::green()),
        Condition::Stopped => ("Stopped".into(), theme::text_muted()),
        Condition::Quiet { .. } => ("No update".into(), theme::text_soft()),
        Condition::NeedsApproval => ("Needs approval".into(), theme::text()),
        Condition::HasQuestion => ("Has a question".into(), theme::text()),
        Condition::WaitsForFixes => (LOOKS_AGAIN.into(), theme::text_muted()),
        Condition::Working => (tile.words.target.clone(), theme::text_muted()),
    };
    let says = (room != Room::NamesOnly).then(|| {
        div()
            .debug_selector(|| "helper-says".to_owned())
            .min_w(px(24.))
            .truncate()
            .text_size(px(DETAIL))
            .text_color(color)
            .child(words)
    });
    tile_box(tile)
        .h(px(LINE + 10.))
        .pl(px(9.))
        .pr(px(7.))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(agent_mark(tile.icon()))
        .child(tile_name(tile, condition))
        .children(says)
        .child(div().flex_1())
        .child(pulse.mark(condition))
}

fn place_in_line(condition: Condition) -> u8 {
    match condition {
        Condition::NeedsApproval => 0,
        Condition::Failed => 1,
        Condition::HasQuestion => 2,
        Condition::Quiet { .. } => 3,
        Condition::Working => 4,
        Condition::WaitsForFixes => 5,
        Condition::Done => 6,
        Condition::Stopped => 7,
    }
}

fn rest_words(rest: &[Condition]) -> SharedString {
    let count = |wanted: fn(&Condition) -> bool| rest.iter().filter(|each| wanted(each)).count();
    let counts = [
        (count(|each| *each == Condition::Failed), "failed"),
        (count(|each| each.is_running()), "working"),
        (count(|each| *each == Condition::Done), "done"),
        (count(|each| *each == Condition::Stopped), "stopped"),
    ];
    counts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .enumerate()
        .map(|(at, (count, word))| match at {
            0 => format!("{count} more {word}"),
            _ => format!("{count} {word}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_tile_counts_what_is_not_shown() {
        let rest = [
            Condition::Quiet { minutes: 4 },
            Condition::Working,
            Condition::Done,
        ];
        assert_eq!(rest_words(&rest), "2 more working, 1 done");
        assert_eq!(rest_words(&rest[2..]), "1 more done");
    }

    #[test]
    fn a_dot_fades_to_under_half_and_comes_back() {
        let at = Pulse::strength_at;
        assert!((at(0.) - 1.).abs() < 0.01);
        assert!((at(PULSE_SECONDS / 2.) - FAINTEST).abs() < 0.01);
        assert!((at(PULSE_SECONDS) - 1.).abs() < 0.01);
    }
}
