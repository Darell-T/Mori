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
    agent::{Answer, StepWords, in_two_units, lines_changed},
    approval_box::Wish,
    assets::Icon,
    effort::Effort,
    frost::{self, FrostedPicture, capsule_glass},
    helpers::{Condition, HelperOrigin, Run},
    lift::lift,
    live::{Lines, WorkClock},
    motion,
    provider::{Model, ModelIcon, Provider},
    theme::{self, Backing},
    threads::ContextLevel,
    ui,
};

const RADIUS: f32 = 12.;
const TUCKED_RADIUS: f32 = 14.;
const TUCKED_UNDER: f32 = 16.;
const GAP: f32 = 6.;
const NAME: f32 = 13.;
const TEXT: f32 = 13.;
const DETAIL: f32 = 12.;
const LINE: f32 = 19.;
const COLUMN_BESIDE: f32 = 10.;
const MOST_SHARING: usize = 3;
const LEAST_SHARING: f32 = 184.;
const LEAST_SCROLLING: f32 = 232.;
const LEAST_WITH_NAMES_ONLY: f32 = 132.;
const SEAM: f32 = 22.;
const SEGMENT: f32 = 2.;
const PILL: f32 = 20.;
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
    pub(crate) origin: HelperOrigin,
    pub(crate) model: Option<Model>,
    pub(crate) run: Run,
    pub(crate) clock: WorkClock,
    pub(crate) heard_at: SystemTime,
    pub(crate) words: StepWords,
    pub(crate) found: SharedString,
    pub(crate) edited: Option<Lines>,
    pub(crate) waits: Waits,
    pub(crate) advisor: Option<AdvisorDisplay>,
    pub(crate) telemetry: Telemetry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Telemetry {
    pub(crate) effort: Option<Effort>,
    pub(crate) context: ContextLevel,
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

#[derive(Clone)]
pub(crate) enum HelperAct {
    Open(HelperId),
    OpenAll,
    Answer(HelperId, Answer),
    Stop(HelperId),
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

    fn result(&self) -> SharedString {
        if self.found.is_empty() {
            "Done".into()
        } else {
            self.found.clone()
        }
    }

    fn is_building(&self) -> bool {
        self.edited.is_some()
    }

    fn runs_on(&self) -> SharedString {
        let model = self
            .model
            .map_or_else(|| self.agent.name().into(), |model| model.label());
        match self.telemetry.effort {
            Some(effort) => format!("{model} · {}", effort.name().to_lowercase()).into(),
            None => model,
        }
    }

    fn context_used(&self) -> Option<SharedString> {
        let size = self.telemetry.context.size()?;
        Some(format!("{:.0}%", size.fraction() * 100.).into())
    }

    pub(crate) fn can_stop(&self) -> bool {
        self.run == Run::Working && self.origin == HelperOrigin::KratosThread
    }

    fn quick_act(&self) -> Option<(&'static str, String, HelperAct)> {
        let id = self.id.clone();
        match (&self.run, &self.waits) {
            (Run::Working, Waits::Approval(_)) => Some((
                "Allow",
                format!("helper-{}-Allow", id.as_str()),
                HelperAct::Answer(id, Answer::Allow),
            )),
            _ if self.can_stop() => Some((
                "Stop",
                format!("helper-stop-{}", id.as_str()),
                HelperAct::Stop(id),
            )),
            _ => None,
        }
    }
}

fn tint(condition: Condition) -> Rgba {
    match condition {
        Condition::Working => theme::green(),
        Condition::NeedsApproval | Condition::HasQuestion | Condition::Quiet { .. } => {
            theme::orange()
        }
        Condition::WaitsForFixes => theme::text_muted(),
        Condition::Done => theme::with_alpha(theme::green(), 0.45),
        Condition::Failed => theme::coral(),
        Condition::Stopped => theme::ink(0.18),
    }
}

fn strength_at(seconds: f32) -> f32 {
    let dip = (1. - (seconds / PULSE_SECONDS * TAU).cos()) / 2.;
    1. - (1. - FAINTEST) * dip
}

fn dot(color: Rgba, size: f32) -> Div {
    div().size(px(size)).flex_none().rounded_full().bg(color)
}

fn beating_dot(color: Rgba) -> AnyElement {
    lift(size(px(DOT), px(DOT)), move |window, cx| {
        dot(color, DOT)
            .opacity(strength_at(motion::beat(window, cx)))
            .into_any_element()
    })
    .into_any_element()
}

pub(crate) fn mark(condition: Condition) -> Div {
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
        | Condition::WaitsForFixes => dot(tint(condition), DOT).into_any_element(),
        Condition::Working => beating_dot(tint(condition)),
    };
    div()
        .w(px(MARK_COLUMN))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(shown)
}

pub(crate) struct Refresh(Task<()>);

impl Refresh {
    pub(crate) fn idle() -> Self {
        Self(Task::ready(()))
    }

    pub(crate) fn keep_time<V: 'static>(&mut self, conditions: &[Condition], cx: &mut Context<V>) {
        self.0 = Task::ready(());
        let is_running = conditions.iter().any(|condition| condition.is_running());
        if is_running {
            self.0 = cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                view.update(cx, |_, cx| cx.notify()).ok();
            });
        }
    }
}

pub(crate) struct HelperTiles {
    tiles: Vec<Tile>,
    room: Room,
    backing: Backing,
    frosted: Option<FrostedPicture>,
    refresh: Refresh,
}

impl EventEmitter<HelperAct> for HelperTiles {}

impl HelperTiles {
    pub(crate) fn new() -> Self {
        Self {
            tiles: Vec::new(),
            room: Room::Plenty,
            backing: Backing::Glass,
            frosted: None,
            refresh: Refresh::idle(),
        }
    }

    pub(crate) fn show(
        &mut self,
        tiles: Vec<Tile>,
        room: Room,
        backing: Backing,
        frosted: Option<FrostedPicture>,
    ) {
        self.tiles = tiles;
        self.room = room;
        self.backing = backing;
        self.frosted = frosted;
    }

    pub(crate) fn is_shown(&self) -> bool {
        match self.room {
            Room::BehindMessageBox => self.tiles.iter().any(|tile| tile.run == Run::Working),
            Room::Plenty | Room::Little | Room::NamesOnly => !self.tiles.is_empty(),
        }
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

    fn ask_card(&self, now: SystemTime, cx: &Context<Self>) -> Option<Div> {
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
            .child(mark(Condition::NeedsApproval));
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
            .rounded(px(RADIUS))
            .border_1()
            .border_color(theme::ink(0.1))
            .hover(|style| style.border_color(theme::ink(0.22)))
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

    fn deck(&self, now: SystemTime, cx: &Context<Self>) -> Option<Div> {
        let others = self.others();
        if others.is_empty() {
            return None;
        }
        let least = least_width(others.len(), self.room);
        let columns = others.into_iter().enumerate().map(|(at, tile)| {
            self.column(tile, now, cx)
                .min_w(px(least))
                .when(at > 0, |column| {
                    column.border_l_1().border_color(theme::ink(0.08))
                })
        });
        let sheet = div()
            .debug_selector(|| "helper-deck".to_owned())
            .w_full()
            .pb(px(TUCKED_UNDER))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_t(px(RADIUS))
            .border_1()
            .border_color(theme::ink(0.1))
            .child(
                div()
                    .id("helper-deck-scroll")
                    .debug_selector(|| "helper-deck-scroll".to_owned())
                    .w_full()
                    .flex()
                    .overflow_x_scroll()
                    .children(columns),
            )
            .child(self.seam(now, cx));
        Some(tucked_under(capsule_glass(RADIUS, sheet)))
    }

    fn column(&self, tile: &Tile, now: SystemTime, cx: &Context<Self>) -> Stateful<Div> {
        let condition = tile.condition(now);
        let group = SharedString::from(format!("helper-{}", tile.id.as_str()));
        let id = tile.id.clone();
        let column = tile_box(tile)
            .group(group.clone())
            .flex_1()
            .px(px(COLUMN_BESIDE))
            .py(px(6.))
            .flex()
            .flex_col()
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone()))));
        let says = || {
            status_words(tile, condition)
                .debug_selector(|| "helper-says".to_owned())
                .flex_1()
                .text_size(px(DETAIL))
        };
        let first = |said: Option<Div>| {
            let name = tile_name(tile, condition).when(said.is_none(), |name| name.flex_1());
            line()
                .child(mark(condition))
                .child(name)
                .children(said)
                .child(progress(tile, &group, now, cx))
        };
        match self.room {
            Room::Plenty => column
                .child(first(None))
                .child(second_line(tile, says()))
                .child(third_line(tile)),
            Room::Little => column.child(first(Some(says()))),
            Room::NamesOnly | Room::BehindMessageBox => column.child(first(None)),
        }
    }

    fn seam(&self, now: SystemTime, cx: &Context<Self>) -> Div {
        let segments = self
            .tiles
            .iter()
            .map(|tile| div().flex_1().h(px(SEGMENT)).bg(tint(tile.condition(now))));
        let counters = counts(&self.tiles)
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(condition, count)| counter(condition, count));
        div()
            .h(px(SEAM))
            .w_full()
            .px(px(COLUMN_BESIDE))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .debug_selector(|| "helper-segments".to_owned())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(2.))
                    .children(segments),
            )
            .child(
                div()
                    .id("helper-counts")
                    .debug_selector(|| "helper-counts".to_owned())
                    .tab_index(0)
                    .h(px(PILL))
                    .px(px(5.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(9.))
                    .rounded(px(6.))
                    .text_size(px(DETAIL))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .tooltip(ui::hint("All helpers"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HelperAct::OpenAll)))
                    .children(counters),
            )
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
        tucked_under(capsule_glass(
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
        if !self.is_shown() {
            self.refresh = Refresh::idle();
            return div();
        }
        if self.room == Room::BehindMessageBox {
            self.refresh = Refresh::idle();
            return frost::over_picture(self.frosted.clone(), || {
                theme::drawn_over(self.backing, || theme::on_card(|| self.tucked(cx)))
            });
        }
        let conditions: Vec<Condition> =
            self.tiles.iter().map(|tile| tile.condition(now)).collect();
        self.refresh.keep_time(&conditions, cx);
        frost::over_picture(self.frosted.clone(), || {
            theme::drawn_over(self.backing, || {
                theme::on_card(|| {
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .children(self.ask_card(now, cx))
                        .children(self.deck(now, cx))
                })
            })
        })
        .debug_selector(|| "helper-tiles".to_owned())
    }
}

fn least_width(columns: usize, room: Room) -> f32 {
    match room {
        Room::NamesOnly => LEAST_WITH_NAMES_ONLY,
        Room::Plenty | Room::Little | Room::BehindMessageBox if columns <= MOST_SHARING => {
            LEAST_SHARING
        }
        Room::Plenty | Room::Little | Room::BehindMessageBox => LEAST_SCROLLING,
    }
}

fn tucked_under(sheet: impl IntoElement) -> Div {
    div().px(px(12.)).mb(px(-TUCKED_UNDER - GAP)).child(sheet)
}

fn counts(tiles: &[Tile]) -> [(Condition, usize); 3] {
    let count = |wanted: fn(&Run) -> bool| tiles.iter().filter(|tile| wanted(&tile.run)).count();
    [
        (Condition::Working, count(|run| *run == Run::Working)),
        (Condition::Done, count(|run| *run == Run::Done)),
        (
            Condition::Failed,
            count(|run| matches!(run, Run::Failed { .. })),
        ),
    ]
}

fn counter(condition: Condition, count: usize) -> Div {
    let (mark, color) = match condition {
        Condition::Failed => (
            Icon::X.render(11., theme::coral()).into_any_element(),
            theme::coral(),
        ),
        Condition::Done => (
            Icon::CHECK.render(11., theme::green()).into_any_element(),
            theme::green(),
        ),
        _ => (dot(theme::green(), 6.).into_any_element(), theme::green()),
    };
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_color(color)
        .child(mark)
        .child(count.to_string())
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
        .text_size(px(TEXT))
        .line_height(px(LINE))
        .cursor_pointer()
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
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(tile.name.clone())
}

fn words_color(condition: Condition) -> Rgba {
    match condition {
        Condition::Failed => theme::coral(),
        Condition::Stopped => theme::text_muted(),
        Condition::NeedsApproval | Condition::HasQuestion | Condition::Quiet { .. } => {
            theme::orange()
        }
        Condition::Working | Condition::Done | Condition::WaitsForFixes => theme::text_soft(),
    }
}

fn status_words(tile: &Tile, condition: Condition) -> Div {
    let words = match (condition, &tile.run) {
        (Condition::WaitsForFixes, _) => LOOKS_AGAIN.into(),
        (_, Run::Failed { why }) => why.clone(),
        (_, Run::Done) => tile.result(),
        (_, Run::Stopped) => "Stopped".into(),
        (Condition::Quiet { minutes }, _) => format!("No update for {minutes}m").into(),
        (Condition::NeedsApproval, _) => "Needs approval".into(),
        (Condition::HasQuestion, _) => "Has a question".into(),
        (_, Run::Working) => tile.doing(),
    };
    div()
        .min_w_0()
        .truncate()
        .text_color(words_color(condition))
        .child(words)
}

fn line() -> Div {
    div().w_full().h(px(LINE)).flex().items_center().gap(px(6.))
}

fn progress(tile: &Tile, group: &SharedString, now: SystemTime, cx: &Context<HelperTiles>) -> Div {
    let act = tile.quick_act();
    let words = div()
        .text_size(px(DETAIL))
        .text_color(theme::text_muted())
        .child(tile.time(now));
    div()
        .relative()
        .h(px(PILL))
        .flex()
        .flex_none()
        .items_center()
        .justify_end()
        .map(|corner| match act {
            None => corner.child(words),
            Some((label, name, act)) => corner
                .min_w(px(46.))
                .child(words.group_hover(group.clone(), |style| style.invisible()))
                .child(
                    pill(label)
                        .debug_selector(move || name)
                        .invisible()
                        .group_hover(group.clone(), |style| style.visible())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(act.clone());
                        })),
                ),
        })
}

fn pill(label: &'static str) -> Stateful<Div> {
    div()
        .id(label)
        .absolute()
        .right_0()
        .top_0()
        .h(px(PILL))
        .px(px(9.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(theme::ink(0.1))
        .text_size(px(DETAIL))
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|style| style.bg(theme::ink(0.16)))
        .child(label)
}

fn second_line(tile: &Tile, says: Div) -> Div {
    let icon = tile.words.icon;
    line()
        .children(icon.map(|icon| icon.render(MARK_COLUMN - 2., theme::text_muted())))
        .child(says)
        .children(
            tile.edited
                .and_then(lines_changed)
                .map(|lines| lines.font_family(theme::UI_FONT)),
        )
}

fn third_line(tile: &Tile) -> Div {
    let words = match tile.waits {
        Waits::Fixes { round, most } => format!("Round {round} of {most}").into(),
        _ => tile.runs_on(),
    };
    let used = tile.context_used();
    line()
        .text_size(px(DETAIL))
        .text_color(theme::text_muted())
        .child(agent_mark(tile.icon()))
        .child(div().flex_1().min_w_0().truncate().child(words))
        .children(
            tile.advisor
                .as_ref()
                .map(|display| advisor::mark(display).debug_selector(|| "tile-advisor".to_owned())),
        )
        .children(used.map(|used| div().flex_none().child(used)))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::compacted::ContextSize;

    #[test]
    fn a_dot_fades_to_under_half_and_comes_back() {
        let at = strength_at;
        assert!((at(0.) - 1.).abs() < 0.01);
        assert!((at(PULSE_SECONDS / 2.) - FAINTEST).abs() < 0.01);
        assert!((at(PULSE_SECONDS) - 1.).abs() < 0.01);
    }

    fn tile(name: &str, run: Run) -> Tile {
        Tile {
            id: HelperId::new(name.to_owned()),
            name: name.to_owned().into(),
            agent: Provider::Claude,
            origin: HelperOrigin::KratosThread,
            model: None,
            run,
            clock: WorkClock::default(),
            heard_at: SystemTime::now(),
            words: StepWords::default(),
            found: SharedString::default(),
            edited: None,
            waits: Waits::Nothing,
            advisor: None,
            telemetry: Telemetry::default(),
        }
    }

    fn failed() -> Run {
        Run::Failed {
            why: "No disk".into(),
        }
    }

    #[test]
    fn a_working_helper_is_green_and_one_that_waits_is_amber() {
        assert_eq!(tint(Condition::Working), theme::green());
        for waits in [
            Condition::NeedsApproval,
            Condition::HasQuestion,
            Condition::Quiet { minutes: 4 },
        ] {
            assert_eq!(tint(waits), theme::orange());
        }
        assert_eq!(
            tint(Condition::Done),
            theme::with_alpha(theme::green(), 0.45)
        );
        assert_eq!(tint(Condition::Failed), theme::coral());
        assert_eq!(tint(Condition::Stopped), theme::ink(0.18));
    }

    #[test]
    fn the_seam_counts_who_works_who_is_done_and_who_failed() {
        let tiles = [
            tile("a", Run::Working),
            tile("b", Run::Working),
            tile("c", Run::Done),
            tile("d", failed()),
            tile("e", Run::Stopped),
        ];
        assert_eq!(
            counts(&tiles),
            [
                (Condition::Working, 2),
                (Condition::Done, 1),
                (Condition::Failed, 1),
            ]
        );
    }

    #[test]
    fn a_column_says_how_far_its_helper_is_and_what_it_runs_on() {
        let now = SystemTime::now();
        let mut tile = tile("a", Run::Working);
        tile.clock.start(now - Duration::from_secs(2 * 60 + 14));
        assert_eq!(tile.time(now), "2m 14s");
        assert_eq!(
            (tile.runs_on(), tile.context_used()),
            ("Claude".into(), None)
        );
        tile.telemetry = Telemetry {
            effort: Some(Effort::High),
            context: ContextLevel::Used(ContextSize {
                tokens: 10_000,
                window: 200_000,
            }),
        };
        assert_eq!(tile.time(now), "2m 14s");
        assert_eq!(tile.runs_on(), "Claude · high");
        assert_eq!(tile.context_used(), Some("5%".into()));
    }

    #[gpui::test]
    fn up_to_three_helpers_share_the_sheet_and_more_scroll(cx: &mut TestAppContext) {
        let _clock = motion::hold_clock();
        let (view, cx) = cx.add_window_view(|_, _| HelperTiles::new());
        cx.simulate_resize(size(px(760.), px(400.)));
        let names = ["a", "b", "c", "d", "e"];
        let columns = ["helper-a", "helper-b", "helper-c", "helper-d", "helper-e"];
        for shown in [1, 3, 5] {
            view.update(cx, |view, cx| {
                let tiles = names[..shown]
                    .iter()
                    .map(|name| tile(name, Run::Working))
                    .collect();
                view.show(tiles, Room::Plenty, Backing::Glass, None);
                cx.notify();
            });
            cx.run_until_parked();
            let deck = cx.debug_bounds("helper-deck").expect("one sheet");
            let seam = cx.debug_bounds("helper-segments").expect("its seam");
            assert!(deck.contains(&seam.center()));
            let placed: Vec<_> = columns[..shown]
                .iter()
                .map(|column| cx.debug_bounds(column).expect("its column"))
                .collect();
            for pair in placed.windows(2) {
                assert_eq!(pair[0].right(), pair[1].left(), "columns touch");
                assert_eq!(pair[0].top(), pair[1].top(), "in one row");
            }
            let last = placed[shown - 1];
            if shown <= MOST_SHARING {
                assert!((last.right() - deck.right()).abs() <= px(1.5), "{last:?}");
            } else {
                assert!(last.right() > deck.right(), "the rest scrolls in");
            }
        }
    }
}
