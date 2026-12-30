use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, Context, DispatchPhase, Div, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Render, Rgba, SharedString,
    StatefulInteractiveElement as _, Styled, Window, canvas, div, point, px, relative,
};
use kratos_protocol::{ContextItem, ContextLimit, ContextPart, ContextReport};

use crate::{
    assets::Icon,
    compact_mark::{Mark, MarkSource, Toward},
    compacted::{ContextSize, short_tokens},
    menu::{self, MenuState},
    provider::Provider,
    theme,
    threads::{ContextLevel, ThreadId},
};

const WIDTH: f32 = 330.;
const INSET: f32 = 10.;
const BAR: f32 = 8.;
const ROW: f32 = 26.;
const ROWS_HEIGHT: f32 = 236.;
const GRIP: (f32, f32) = (3., 18.);
const GRIP_REACH: f32 = 20.;
const SWATCH: f32 = 8.;
const PART_COLORS: [u32; 6] = [
    0x7A_A2F7, 0xE0_A13C, 0x73_C991, 0xC7_92EA, 0xE5_8F7B, 0x5F_C4C0,
];
const NOT_MEASURED: &str = "Measured after the agent's first reply";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactNow {
    BeforeFirstReply,
    WhenTurnEnds,
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum NextModel {
    #[default]
    HoldsTheChat,
    TooSmall {
        name: SharedString,
        window: i64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InChat {
    pub(crate) chat: ThreadId,
    pub(crate) provider: Provider,
    pub(crate) agent: SharedString,
    pub(crate) size: ContextLevel,
    pub(crate) own_limit: Option<i64>,
    pub(crate) compact: CompactNow,
    pub(crate) next_model: NextModel,
}

impl InChat {
    fn outdates_report_of(&self, before: &Self) -> bool {
        let tokens = |chat: &Self| chat.size.size().map(|size| size.tokens);
        self.chat != before.chat || self.agent != before.agent || tokens(self) < tokens(before)
    }

    fn finished_since(&self, before: &Self) -> bool {
        self.compact == CompactNow::Ready && before.compact != CompactNow::Ready
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextAsk {
    WhatFillsIt(ThreadId),
    Compact(ThreadId),
    MoveHomeMark(Option<ContextLimit>),
    MoveMark {
        chat: ThreadId,
        limit: Option<ContextLimit>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grip {
    Resting,
    Held(Mark),
    Sent(Mark),
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnState {
    #[default]
    Idle,
    Working,
}

#[derive(Default, PartialEq)]
struct ModelContext {
    max: i64,
    provider: Provider,
    home_limit: Option<ContextLimit>,
}

pub(crate) struct ContextMeter {
    shown: Option<InChat>,
    report: ContextReport,
    mark_source: MarkSource,
    grip: Grip,
    open_parts: Vec<String>,
    menu: MenuState,
    rows: FocusHandle,
    model: ModelContext,
    turn: TurnState,
}

impl EventEmitter<ContextAsk> for ContextMeter {}

struct Fill {
    size: ContextSize,
    parts: Vec<ContextPart>,
}

impl ContextMeter {
    pub(crate) fn new(cx: &Context<Self>) -> Self {
        Self {
            shown: None,
            report: ContextReport::NotReported,
            mark_source: MarkSource::NoSetting,
            grip: Grip::Resting,
            open_parts: Vec::new(),
            menu: MenuState::Closed,
            rows: cx.focus_handle(),
            model: ModelContext::default(),
            turn: TurnState::Idle,
        }
    }

    pub(crate) fn set_model(
        &mut self,
        max: i64,
        provider: Provider,
        home_limit: Option<ContextLimit>,
        cx: &mut Context<Self>,
    ) {
        let model = ModelContext {
            max,
            provider,
            home_limit,
        };
        if self.model != model {
            self.model = model;
            if self.shown.is_none() {
                self.grip = Grip::Resting;
            }
            cx.notify();
        }
    }

    pub(crate) fn set_turn(&mut self, turn: TurnState) {
        self.turn = turn;
    }

    pub(crate) fn show(&mut self, now: Option<InChat>, cx: &mut Context<Self>) {
        if now == self.shown {
            return;
        }
        let before = std::mem::replace(&mut self.shown, now);
        let both = self.shown.as_ref().zip(before.as_ref());
        if both.is_none_or(|(now, before)| now.outdates_report_of(before)) {
            self.report = ContextReport::NotReported;
            self.mark_source = MarkSource::NoSetting;
        }
        if both.is_none_or(|(now, before)| now.own_limit != before.own_limit) {
            self.grip = Grip::Resting;
        }
        if both.is_none_or(|(now, before)| now.chat != before.chat) {
            self.menu = MenuState::Closed;
        } else if both.is_some_and(|(now, before)| now.finished_since(before)) {
            self.read_if_open(cx);
        }
        cx.notify();
    }

    fn size(&self) -> Option<ContextSize> {
        match &self.shown {
            Some(chat) => chat.size.size(),
            None if self.model.max > 0 && self.model.provider != Provider::Antigravity => {
                Some(ContextSize {
                    tokens: 0,
                    window: self.model.max,
                })
            }
            None => None,
        }
    }

    fn own_limit(&self) -> Option<i64> {
        match &self.shown {
            Some(chat) => chat.own_limit,
            None => self.model.home_limit.map(i64::from),
        }
    }

    fn saved_mark(&self, window: i64) -> Option<Mark> {
        let source = match &self.shown {
            Some(chat) if chat.provider == Provider::Antigravity => return None,
            Some(_) => self.mark_source,
            None => MarkSource::AgentNeverTells,
        };
        source.mark(window, self.own_limit())
    }

    fn mark(&self, window: i64) -> Option<Mark> {
        match self.grip {
            Grip::Held(mark) => Some(mark),
            _ => self.committed_mark(window),
        }
    }

    fn committed_mark(&self, window: i64) -> Option<Mark> {
        match self.grip {
            Grip::Sent(mark) => Some(mark),
            _ => self.saved_mark(window),
        }
    }

    pub(crate) fn committed_mark_fraction(&self) -> Option<f32> {
        let window = self.size()?.window;
        let mark = self.committed_mark(window)?;
        Some(mark.tokens() as f32 / window.max(1) as f32)
    }

    fn capacity_label(&self) -> Option<String> {
        let model_max = if self.model.max > 0 {
            Some(self.model.max)
        } else {
            None
        };
        let committed_limit = match self.grip {
            Grip::Sent(mark) => Some(mark.tokens()),
            _ => self.own_limit(),
        };
        let tokens = committed_limit
            .or(self.size().map(|s| s.window))
            .or(model_max)?;
        Some(short_tokens(tokens))
    }

    pub(crate) fn hairline_fraction(&self) -> f32 {
        self.size().map_or(0., ContextSize::fraction)
    }

    fn hold(&mut self, mark: Mark, cx: &mut Context<Self>) {
        self.grip = Grip::Held(mark);
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Grip::Held(mark) = self.grip else {
            return;
        };
        let window = self.fill().map_or(0, |fill| fill.size.window);
        if self.saved_mark(window) == Some(mark) {
            self.grip = Grip::Resting;
            cx.notify();
            return;
        }
        self.grip = Grip::Sent(mark);
        self.move_mark(mark.limit(), cx);
    }

    fn reset_mark(&mut self, cx: &mut Context<Self>) {
        self.grip = Grip::Resting;
        self.move_mark(None, cx);
    }

    fn move_mark(&self, limit: Option<ContextLimit>, cx: &mut Context<Self>) {
        if let Some(shown) = &self.shown {
            cx.emit(ContextAsk::MoveMark {
                chat: shown.chat,
                limit,
            });
        } else {
            cx.emit(ContextAsk::MoveHomeMark(limit));
        }
        cx.notify();
    }

    pub(crate) fn mark_refused(&mut self, cx: &mut Context<Self>) {
        self.grip = Grip::Refused;
        cx.notify();
    }

    fn compact_now(&self) -> CompactNow {
        self.shown
            .as_ref()
            .map_or(CompactNow::BeforeFirstReply, |shown| shown.compact)
    }

    pub(crate) fn tell(&mut self, about: ThreadId, report: ContextReport, cx: &mut Context<Self>) {
        let is_shown = self.shown.as_ref().is_some_and(|shown| shown.chat == about);
        if is_shown && self.size().is_some() {
            self.mark_source = self.mark_source.learn(&report, self.own_limit());
            self.report = report;
            cx.notify();
        }
    }

    fn read_if_open(&self, cx: &mut Context<Self>) {
        if self.menu == MenuState::Open
            && self.size().is_some()
            && let Some(shown) = &self.shown
        {
            cx.emit(ContextAsk::WhatFillsIt(shown.chat));
        }
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.menu = MenuState::Open;
        if self.grip == Grip::Refused {
            self.grip = Grip::Resting;
        }
        self.read_if_open(cx);
        cx.notify();
    }

    fn compact(&mut self, cx: &mut Context<Self>) {
        self.menu = MenuState::Closed;
        if let Some(shown) = &self.shown {
            cx.emit(ContextAsk::Compact(shown.chat));
        }
        cx.notify();
    }

    fn fold(&mut self, part: &str, cx: &mut Context<Self>) {
        crate::ui::toggle_item(&mut self.open_parts, part.to_owned());
        cx.notify();
    }

    fn fill(&self) -> Option<Fill> {
        let size = self.size()?;
        Some(match &self.report {
            ContextReport::NotReported => Fill {
                size,
                parts: Vec::new(),
            },
            ContextReport::Reported {
                used_tokens,
                window_tokens,
                parts,
                ..
            } => Fill {
                size: ContextSize {
                    tokens: *used_tokens,
                    window: *window_tokens,
                },
                parts: parts.clone(),
            },
        })
    }

    fn panel(&self, cx: &Context<Self>) -> AnyElement {
        let body = div()
            .debug_selector(|| "context-panel".to_owned())
            .p(px(INSET))
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_size(px(13.));
        let body = match self.fill() {
            None => body.child(quiet(NOT_MEASURED)),
            Some(fill) => body
                .child(total(fill.size))
                .when(self.shown.is_none(), |body| body.child(quiet(NOT_MEASURED)))
                .child(self.bar(&fill, cx))
                .children(self.mark_line(fill.size.window, cx))
                .children(self.too_small(fill.size))
                .children(self.rows_of(&fill.parts, cx)),
        };
        let body = body.child(self.compact_button(cx));
        menu::arrow_key_rows(&self.rows, [body.into_any_element()])
    }

    fn bar(&self, fill: &Fill, cx: &Context<Self>) -> Div {
        let window = fill.size.window;
        let mark = self.mark(window);
        div()
            .debug_selector(|| "context-bar".to_owned())
            .relative()
            .my(px(5.))
            .h(px(BAR))
            .child(filled(fill))
            .children(mark.map(|mark| self.grip(mark, window, cx)))
            .when(matches!(self.grip, Grip::Held(_)), |bar| {
                bar.children(mark.map(|mark| follow_mouse(mark, window, cx)))
            })
    }

    fn grip(&self, mark: Mark, window: i64, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("compacts-at-mark")
            .debug_selector(|| "compacts-at-mark".to_owned())
            .tab_index(0)
            .absolute()
            .top(px((BAR - GRIP.1) / 2. - 3.))
            .left(relative(share(mark.tokens(), window)))
            .ml(px(-GRIP_REACH / 2.))
            .w(px(GRIP_REACH))
            .h(px(GRIP.1 + 6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_ew_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |meter, _, _, cx| meter.hold(mark, cx)),
            )
            .on_key_down(cx.listener(move |meter, event: &KeyDownEvent, _, cx| {
                let toward = match event.keystroke.key.as_str() {
                    "left" => Toward::Fewer,
                    "right" => Toward::More,
                    _ => return,
                };
                cx.stop_propagation();
                meter.hold(mark.a_step(toward), cx);
            }))
            .on_key_up(cx.listener(|meter, _, _, cx| meter.let_go(cx)))
            .child(
                div()
                    .w(px(GRIP.0 + 4.))
                    .h(px(GRIP.1))
                    .rounded_full()
                    .border_2()
                    .border_color(menu::surface())
                    .bg(theme::text()),
            )
    }

    fn mark_line(&self, window: i64, cx: &Context<Self>) -> Option<Div> {
        let words = if self.grip == Grip::Refused {
            "Couldn't move the mark. Try again after the next reply.".to_owned()
        } else {
            self.mark(window)?.words()
        };
        let reset = self.own_limit().is_some().then(|| {
            div()
                .id("reset-mark")
                .debug_selector(|| "reset-mark".to_owned())
                .tab_index(0)
                .flex_none()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|style| style.text_color(theme::text()))
                .on_click(cx.listener(|meter, _, _, cx| meter.reset_mark(cx)))
                .child("Reset")
        });
        Some(
            div()
                .debug_selector(|| "compacts-at".to_owned())
                .flex()
                .justify_between()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(words)
                .children(reset),
        )
    }

    fn too_small(&self, size: ContextSize) -> Option<Div> {
        let NextModel::TooSmall { name, window } = &self.shown.as_ref()?.next_model else {
            return None;
        };
        let (tokens, window) = (short_tokens(size.tokens), short_tokens(*window));
        Some(
            div()
                .debug_selector(|| "context-too-small".to_owned())
                .flex()
                .flex_col()
                .text_color(theme::coral())
                .child(format!("{tokens} in this chat, {name} holds {window}"))
                .child("Compact it first, or pick a bigger model"),
        )
    }

    fn rows_of(&self, parts: &[ContextPart], cx: &Context<Self>) -> Option<AnyElement> {
        let rows = parts.iter().enumerate().map(|(at, part)| {
            let is_open = self.open_parts.contains(&part.name);
            let items = part.items.iter().filter(|_| is_open).map(item_row);
            div()
                .flex()
                .flex_col()
                .child(self.part_row(at, part, is_open, cx))
                .children(items)
        });
        (!parts.is_empty()).then(|| {
            div()
                .id("context-rows")
                .max_h(px(ROWS_HEIGHT))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        })
    }

    fn part_row(
        &self,
        at: usize,
        part: &ContextPart,
        is_open: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let chevron = if is_open {
            Icon::CHEVRON_DOWN
        } else {
            Icon::CHEVRON_RIGHT
        };
        let row = div()
            .id(("context-part", at))
            .debug_selector(move || format!("context-part-{at}"))
            .h(px(ROW))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(6.))
            .child(
                div()
                    .size(px(SWATCH))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(part_color(at)),
            )
            .child(div().min_w_0().truncate().child(part.name.clone()));
        let row = if part.items.is_empty() {
            row
        } else {
            let name = part.name.clone();
            row.tab_index(0)
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .on_click(cx.listener(move |meter, _, _, cx| meter.fold(&name, cx)))
                .child(chevron.render(11., theme::text_muted()))
        };
        row.child(div().flex_1())
            .child(count(part.tokens))
            .into_any_element()
    }

    fn compact_button(&self, cx: &Context<Self>) -> Div {
        let button = div()
            .id("compact-now")
            .debug_selector(|| "compact-now".to_owned())
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(theme::hover())
            .child("Compact now");
        let button = match self.compact_now() {
            CompactNow::Ready => button
                .tab_index(0)
                .cursor_pointer()
                .text_color(theme::text())
                .hover(|style| style.bg(theme::ink(0.14)))
                .on_click(cx.listener(|meter, _, _, cx| meter.compact(cx))),
            CompactNow::WhenTurnEnds | CompactNow::BeforeFirstReply => {
                button.text_color(theme::text_faint())
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(button)
            .when(self.compact_now() == CompactNow::WhenTurnEnds, |below| {
                below.child(quiet("Ready when this turn ends"))
            })
    }
}

const HAIRLINE_HEIGHT: f32 = 1.;
const HAIRLINE_HOVER_HEIGHT: f32 = 2.;
const HAIRLINE_MARGIN: f32 = 24.;
const HAIRLINE_LABEL_HEIGHT: f32 = 14.;
const COMET_DURATION: std::time::Duration = std::time::Duration::from_millis(1600);

fn hairline_fill_color(fraction: f32) -> Rgba {
    if fraction >= 0.9 {
        theme::coral()
    } else if fraction >= 0.75 {
        theme::orange()
    } else {
        theme::dark_or_light(0x48C78E, 0x1E9E68)
    }
}

fn hairline_labels(fraction: f32, mark_fraction: Option<f32>, capacity: Option<String>) -> Div {
    let percent = format!("{}%", (fraction * 100.).round() as u32);
    let tip = fraction.clamp(0., 0.78);
    div()
        .relative()
        .h(px(HAIRLINE_LABEL_HEIGHT))
        .text_size(px(10.5))
        .line_height(px(HAIRLINE_LABEL_HEIGHT))
        .text_color(theme::text_soft())
        .group_hover("context-rim", |style| style.text_color(theme::text()))
        .child(div().absolute().top_0().left(relative(tip)).child(percent))
        .children(mark_fraction.map(|at| {
            div()
                .debug_selector(|| "context-rim-mark".to_owned())
                .absolute()
                .top(px(1.))
                .left(relative(at.clamp(0.08, 0.90)))
                .ml(px(-6.))
                .child(Icon::AUTO_COMPACT.render(11., theme::text_soft()))
        }))
        .children(capacity.map(|cap| {
            div()
                .debug_selector(|| "context-rim-capacity".to_owned())
                .absolute()
                .top_0()
                .right_0()
                .child(cap)
        }))
}

fn hairline_track(fraction: f32, working_comet: bool) -> Div {
    div()
        .relative()
        .h(px(HAIRLINE_HEIGHT))
        .overflow_hidden()
        .rounded_full()
        .bg(theme::ink(0.18))
        .group_hover("context-rim", |style| style.h(px(HAIRLINE_HOVER_HEIGHT)))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(relative(fraction))
                .rounded_full()
                .bg(hairline_fill_color(fraction)),
        )
        .when(working_comet, |bar| {
            bar.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(36.))
                    .rounded_full()
                    .bg(theme::with_alpha(hairline_fill_color(fraction), 0.34))
                    .with_animation(
                        SharedString::from("comet-sweep"),
                        Animation::new(COMET_DURATION).repeat(),
                        move |comet, ratio| comet.left(relative(ratio.clamp(0., 1.))),
                    ),
            )
        })
}

impl Render for ContextMeter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.menu == MenuState::Open;
        let fraction = self.hairline_fraction();
        let working_comet = self.turn == TurnState::Working && !cx.reduce_motion();
        let opening = cx.weak_entity();
        let trigger = div()
            .id("context-hairline")
            .debug_selector(|| "context-hairline".to_owned())
            .group("context-rim")
            .mx(px(HAIRLINE_MARGIN))
            .pt(px(2.))
            .pb(px(3.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .cursor_pointer()
            .child(hairline_labels(
                fraction,
                self.committed_mark_fraction(),
                self.capacity_label(),
            ))
            .child(hairline_track(fraction, working_comet));
        let trigger = menu::opens_menu(trigger, is_open, &self.rows, move |_, cx| {
            opening.update(cx, Self::open).ok();
        });
        div()
            .debug_selector(|| "context-meter".to_owned())
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .child(trigger)
            .when(is_open, |meter| {
                meter.child(menu::corner_popover(
                    "context-menu",
                    Anchor::BottomRight,
                    point(px(0.), px(-6.)),
                    WIDTH,
                    cx.listener(|meter, _, _, cx| {
                        meter.menu = MenuState::Closed;
                        cx.notify();
                    }),
                    [self.panel(cx)],
                ))
            })
    }
}

fn quiet(words: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(words.into())
}

fn total(size: ContextSize) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(20.))
                .line_height(px(26.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(if size.tokens == 0 {
                    "0".to_owned()
                } else {
                    short_tokens(size.tokens)
                }),
        )
        .child(
            div()
                .text_color(theme::text_muted())
                .child(format!("of {} used", short_tokens(size.window))),
        )
}

fn part_color(at: usize) -> Rgba {
    theme::hex(PART_COLORS[at % PART_COLORS.len()])
}

fn share(tokens: i64, window: i64) -> f32 {
    (tokens as f32 / window.max(1) as f32).clamp(0., 1.)
}

fn filled(fill: &Fill) -> Div {
    let window = fill.size.window;
    let piece = |tokens: i64, color: Rgba| {
        div()
            .h_full()
            .flex_none()
            .min_w(px(2.))
            .w(relative(share(tokens, window)))
            .bg(color)
    };
    let pieces: Vec<Div> = if fill.parts.is_empty() {
        let color = hairline_fill_color(share(fill.size.tokens, fill.size.window));
        vec![piece(fill.size.tokens, color).rounded_l(px(BAR / 2.))]
    } else {
        fill.parts
            .iter()
            .enumerate()
            .map(|(at, part)| {
                piece(part.tokens, part_color(at))
                    .when(at == 0, |first| first.rounded_l(px(BAR / 2.)))
            })
            .collect()
    };
    div()
        .size_full()
        .flex()
        .gap(px(1.))
        .overflow_hidden()
        .rounded_full()
        .bg(theme::ink(0.12))
        .children(pieces)
}

fn follow_mouse(mark: Mark, window: i64, cx: &Context<ContextMeter>) -> impl IntoElement + use<> {
    let meter = cx.weak_entity();
    canvas(
        |_, _, _| {},
        move |bounds, (), painted, _| {
            let moving = meter.clone();
            painted.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.dragging() {
                    let along = (event.position.x - bounds.left()) / bounds.size.width;
                    let to = mark.at((along * window as f32) as i64);
                    moving.update(cx, |meter, cx| meter.hold(to, cx)).ok();
                }
            });
            painted.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                meter.update(cx, ContextMeter::let_go).ok();
            });
        },
    )
    .absolute()
    .size_full()
}

fn count(tokens: i64) -> Div {
    div()
        .flex_none()
        .text_color(theme::text_muted())
        .child(short_tokens(tokens))
}

fn item_row(item: &ContextItem) -> Div {
    div()
        .h(px(ROW - 2.))
        .flex_none()
        .pl(px(SWATCH + 9.))
        .flex()
        .items_center()
        .gap(px(9.))
        .text_color(theme::text_muted())
        .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
        .child(count(item.tokens))
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::*;

    #[gpui::test]
    fn home_waits_for_release_and_excludes_unknown_windows_and_antigravity(
        cx: &mut TestAppContext,
    ) {
        let meter = cx.new(|cx| ContextMeter::new(cx));
        meter.update(cx, |meter, cx| {
            assert!(meter.fill().is_none());
            meter.set_model(200_000, Provider::Antigravity, None, cx);
            assert!(meter.fill().is_none());
            meter.set_model(200_000, Provider::Claude, None, cx);
            assert_eq!(meter.fill().unwrap().size.tokens, 0);
            meter.hold(meter.mark(200_000).unwrap().at(120_000), cx);
            assert_eq!(meter.committed_mark_fraction(), Some(1.));
            assert_eq!(meter.capacity_label().as_deref(), Some("200k"));
            meter.let_go(cx);
            assert_eq!(meter.committed_mark_fraction(), Some(0.6));
            assert_eq!(meter.capacity_label().as_deref(), Some("120k"));
        });
    }

    #[gpui::test]
    fn deferred_marker_and_capacity_wait_until_drag_is_committed(cx: &mut TestAppContext) {
        let meter = cx.new(|cx| ContextMeter::new(cx));
        meter.update(cx, |meter, cx| {
            meter.set_model(1_000_000, Provider::Claude, None, cx);
            assert_eq!(meter.capacity_label().as_deref(), Some("1M"));
            meter.show(
                Some(InChat {
                    chat: 0,
                    provider: Provider::Claude,
                    agent: "Opus 5.6".into(),
                    size: ContextLevel::Used(ContextSize {
                        tokens: 40_000,
                        window: 200_000,
                    }),
                    own_limit: None,
                    compact: CompactNow::Ready,
                    next_model: NextModel::HoldsTheChat,
                }),
                cx,
            );
            meter.tell(
                0,
                ContextReport::Reported {
                    used_tokens: 40_000,
                    window_tokens: 200_000,
                    compacts_at_tokens: Some(160_000),
                    parts: Vec::new(),
                },
                cx,
            );
            assert_eq!(meter.capacity_label().as_deref(), Some("200k"));
            assert_eq!(meter.committed_mark_fraction(), Some(0.8));

            let dragged = meter.mark(200_000).expect("a mark").at(120_000);
            meter.hold(dragged, cx);
            assert_eq!(
                meter.committed_mark_fraction(),
                Some(0.8),
                "top rim stays put while dragging inside the popup"
            );
            assert_eq!(meter.capacity_label().as_deref(), Some("200k"));

            meter.let_go(cx);
            assert_eq!(meter.committed_mark_fraction(), Some(0.6));
            assert_eq!(meter.capacity_label().as_deref(), Some("120k"));

            meter.reset_mark(cx);
            assert_eq!(meter.committed_mark_fraction(), Some(0.8));
            assert_eq!(meter.capacity_label().as_deref(), Some("200k"));
        });
    }
}
