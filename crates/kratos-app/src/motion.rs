mod nested;

use std::{
    cell::{Cell, RefCell},
    mem::take,
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationElement, AnimationExt as _, App, DispatchPhase, Div, ElementId, EntityId,
    Global, HitboxBehavior, IntoElement, ParentElement, Pixels, ScrollDelta, ScrollHandle,
    ScrollWheelEvent, Styled, Window, WindowVisibility, canvas, div, ease_in_out, ease_out_quint,
    point, px,
};

use nested::Nested;
pub(crate) use nested::{Held, passes_scroll_on, scrolls_inside};

pub(crate) fn frame(window: &mut Window) -> f32 {
    window.request_animation_frame();
    now()
}

#[cfg(test)]
pub(crate) const EACH_BEAT: Duration = Duration::from_millis(16);
const SOONEST_BEAT: Duration = Duration::from_millis(12);
const LOST_FRAME: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pace {
    #[default]
    Beating,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum NextFrame {
    #[default]
    NotAsked,
    Asked(Instant),
}

#[derive(Default)]
struct Beat {
    waiting: Vec<EntityId>,
    pace: Pace,
    next: NextFrame,
    drawn: Option<Instant>,
}

impl Beat {
    fn needs_a_frame(&self) -> bool {
        let is_coming = match self.next {
            NextFrame::NotAsked => false,
            NextFrame::Asked(at) => instant().saturating_duration_since(at) < LOST_FRAME,
        };
        self.pace == Pace::Beating && !self.waiting.is_empty() && !is_coming
    }

    fn is_due(&self) -> bool {
        self.drawn
            .is_none_or(|at| instant().saturating_duration_since(at) >= SOONEST_BEAT)
    }
}

impl Global for Beat {}

const SECOND: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum NextSecond {
    #[default]
    NotAsked,
    Coming,
}

#[derive(Default)]
struct Seconds {
    waiting: Vec<EntityId>,
    next: NextSecond,
}

impl Global for Seconds {}

pub(crate) fn each_second(window: &Window, cx: &mut App) {
    let view = window.current_view();
    let seconds = cx.default_global::<Seconds>();
    if !seconds.waiting.contains(&view) {
        seconds.waiting.push(view);
    }
    if seconds.next == NextSecond::Coming {
        return;
    }
    seconds.next = NextSecond::Coming;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SECOND).await;
        cx.update(|cx| {
            cx.default_global::<Seconds>().next = NextSecond::NotAsked;
            if !is_out_of_sight(cx) {
                draw_what_ticks(cx);
            }
        });
    })
    .detach();
}

fn draw_what_ticks(cx: &mut App) {
    for view in take(&mut cx.default_global::<Seconds>().waiting) {
        cx.notify(view);
    }
}

fn draw_what_waits(cx: &mut App) {
    for view in take(&mut cx.default_global::<Beat>().waiting) {
        cx.notify(view);
    }
}

fn ask_for_a_frame(window: &Window, cx: &mut App) {
    let beat = cx.default_global::<Beat>();
    if beat.needs_a_frame() {
        beat.next = NextFrame::Asked(instant());
        window.on_next_frame(draw_on_the_beat);
    }
}

fn draw_on_the_beat(window: &mut Window, cx: &mut App) {
    let beat = cx.default_global::<Beat>();
    beat.next = NextFrame::NotAsked;
    if beat.pace == Pace::Beating && beat.is_due() {
        beat.drawn = Some(instant());
        draw_what_waits(cx);
    } else {
        ask_for_a_frame(window, cx);
    }
}

pub(crate) fn follow_visibility(visibility: WindowVisibility, cx: &mut App) {
    cx.default_global::<Beat>().pace = match visibility {
        WindowVisibility::Visible => Pace::Beating,
        WindowVisibility::Hidden => Pace::Paused,
    };
    if visibility == WindowVisibility::Visible {
        draw_what_waits(cx);
        draw_what_ticks(cx);
    }
}

pub(crate) fn is_out_of_sight(cx: &App) -> bool {
    cx.try_global::<Beat>()
        .is_some_and(|beat| beat.pace == Pace::Paused)
}

pub(crate) fn beat(window: &Window, cx: &mut App) -> f32 {
    if cx.reduce_motion() {
        return 0.;
    }
    let view = window.current_view();
    let waiting = &mut cx.default_global::<Beat>().waiting;
    if !waiting.contains(&view) {
        waiting.push(view);
    }
    ask_for_a_frame(window, cx);
    now()
}

#[cfg(test)]
pub(crate) fn let_a_beat_pass(cx: &mut gpui::VisualTestContext) {
    assert!(
        HELD.with(Cell::get).is_some(),
        "call motion::hold_clock() before let_a_beat_pass"
    );
    advance(EACH_BEAT);
    cx.executor().advance_clock(EACH_BEAT);
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[cfg(test)]
pub(crate) fn is_beating(cx: &mut App) -> bool {
    !cx.default_global::<Beat>().waiting.is_empty()
}

#[cfg(not(test))]
pub(crate) fn instant() -> Instant {
    Instant::now()
}

#[cfg(test)]
thread_local! {
    static OFFSET: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static HELD: Cell<Option<Instant>> = const { Cell::new(None) };
    static MOVING: Cell<bool> = const { Cell::new(false) };
}

#[cfg(not(test))]
pub(crate) fn mark_moving() {}

#[cfg(test)]
pub(crate) fn mark_moving() {
    MOVING.with(|moving| moving.set(true));
}

#[cfg(test)]
pub(crate) fn clear_moving() {
    MOVING.with(|moving| moving.set(false));
}

#[cfg(test)]
pub(crate) fn was_moving() -> bool {
    MOVING.with(Cell::get)
}

#[cfg(test)]
pub(crate) struct HeldClock(Option<Instant>);

#[cfg(test)]
impl Drop for HeldClock {
    fn drop(&mut self) {
        HELD.with(|held| held.set(self.0));
    }
}

#[cfg(test)]
pub(crate) fn hold_clock() -> HeldClock {
    HeldClock(HELD.with(|held| held.replace(Some(Instant::now()))))
}

#[cfg(test)]
pub(crate) fn instant() -> Instant {
    HELD.with(Cell::get).unwrap_or_else(Instant::now) + OFFSET.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn advance(delta: Duration) {
    OFFSET.with(|offset| offset.set(offset.get() + delta));
}

pub(crate) fn now() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    instant().saturating_duration_since(start).as_secs_f32()
}

const PANEL_DURATION: Duration = Duration::from_millis(200);
pub(crate) const SCREEN_ENTER_DURATION: Duration = Duration::from_millis(420);
pub(crate) const SCREEN_ENTER_OFFSET_Y: f32 = 4.;
pub(crate) const QUICK_DURATION: Duration = Duration::from_millis(150);
const COMPOSER_GLIDE_DURATION: Duration = Duration::from_millis(380);

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1. - t;
    1. - inv * inv * inv
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum ComposerGlide {
    #[default]
    None,
    Running {
        since: Instant,
        from_y: f32,
    },
}

impl ComposerGlide {
    pub(crate) fn start(from_y: f32) -> Self {
        Self::Running {
            since: instant(),
            from_y,
        }
    }

    pub(crate) fn advance(&mut self, window: &mut Window, cx: &App) -> f32 {
        let Self::Running { since, from_y } = *self else {
            return 0.;
        };
        if cx.reduce_motion() {
            *self = Self::None;
            return 0.;
        }
        let elapsed = instant().saturating_duration_since(since).as_secs_f32();
        let ratio = (elapsed / COMPOSER_GLIDE_DURATION.as_secs_f32()).min(1.);
        if ratio >= 1. {
            *self = Self::None;
            return 0.;
        }
        window.request_animation_frame();
        from_y * (1. - ease_out_cubic(ratio))
    }

    pub(crate) fn offset_y(&self) -> f32 {
        let Self::Running { since, from_y } = *self else {
            return 0.;
        };
        let elapsed = instant().saturating_duration_since(since).as_secs_f32();
        let ratio = (elapsed / COMPOSER_GLIDE_DURATION.as_secs_f32()).min(1.);
        if ratio >= 1. {
            return 0.;
        }
        from_y * (1. - ease_out_cubic(ratio))
    }

    pub(crate) fn is_active(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}
pub(crate) const HOVER: Duration = Duration::from_millis(120);

#[expect(
    clippy::disallowed_methods,
    reason = "motion.rs is the single place that constructs GPUI animations"
)]
pub(crate) fn timed(duration: Duration) -> Animation {
    Animation::new(duration)
}

pub(crate) fn looping(duration: Duration) -> Animation {
    timed(duration).repeat()
}

pub(crate) fn appear(duration: Duration) -> Animation {
    timed(duration).with_easing(ease_out_quint())
}

pub(crate) const FADE_OUT: Duration = Duration::from_millis(190);

pub(crate) fn fade_out<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    element.with_animation(id, appear(FADE_OUT), |element, gone| {
        element.opacity(1. - gone)
    })
}

const RISE_DURATION: Duration = Duration::from_millis(240);
const RISE_STAGGER: Duration = Duration::from_millis(28);
pub(crate) const RISE_OFFSET_Y: f32 = 6.;
const RISE_MAX_ORDER: u32 = 8;

pub(crate) fn rise_in<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    order: usize,
) -> AnimationElement<E> {
    let delay = RISE_STAGGER * (order as u32).min(RISE_MAX_ORDER);
    let total = RISE_DURATION + delay;
    let lead = delay.as_secs_f32() / total.as_secs_f32();
    element.with_animation(id, timed(total), move |element, elapsed| {
        let shown = if cfg!(test) {
            1.
        } else {
            ease_out_quint()(((elapsed - lead) / (1. - lead)).clamp(0., 1.))
        };
        element.opacity(shown).top(px(RISE_OFFSET_Y * (1. - shown)))
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Presence {
    visible: bool,
    started_at: Instant,
}

impl Presence {
    pub(crate) fn new(visible: bool) -> Self {
        let now = instant();
        Self {
            visible,
            started_at: now.checked_sub(PANEL_DURATION).unwrap_or(now),
        }
    }

    pub(crate) fn is_visible(self) -> bool {
        self.visible
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        let now = instant();
        let elapsed_ratio = self.elapsed_ratio(now);
        self.visible = visible;
        let offset = PANEL_DURATION.mul_f32(1. - elapsed_ratio);
        self.started_at = now.checked_sub(offset).unwrap_or(now);
    }

    fn elapsed_ratio(self, now: Instant) -> f32 {
        (now.duration_since(self.started_at).as_secs_f32() / PANEL_DURATION.as_secs_f32()).min(1.)
    }

    pub(crate) fn progress(self, window: &mut Window) -> f32 {
        let ratio = self.elapsed_ratio(instant());
        if ratio < 1. {
            mark_moving();
            window.request_animation_frame();
        }
        let eased = ease_in_out(ratio);
        if self.visible { eased } else { 1. - eased }
    }
}

pub(crate) struct Arrival<S> {
    screen: S,
    since: Instant,
}

impl<S: PartialEq> Arrival<S> {
    pub(crate) fn of(screen: S) -> Self {
        Self {
            screen,
            since: instant(),
        }
    }

    pub(crate) fn progress(&mut self, screen: S, window: &Window, cx: &App) -> f32 {
        if self.screen != screen {
            *self = Self::of(screen);
        }
        let elapsed = instant().duration_since(self.since).as_secs_f32();
        let ratio = (elapsed / SCREEN_ENTER_DURATION.as_secs_f32()).min(1.);
        if ratio >= 1. || cx.reduce_motion() {
            return 1.;
        }
        window.request_animation_frame();
        ease_out_quint()(ratio)
    }
}

const SCROLL_DECAY_RATE: f32 = 18.;
const READING_LINE: f32 = 0.35;
const ITEM_MARGIN: f32 = 20.;

#[derive(Clone)]
pub(crate) struct Glide {
    pub(crate) handle: ScrollHandle,
    target_y: Rc<Cell<Option<f32>>>,
    last_frame: Rc<Cell<Option<Instant>>>,
    resting: Rc<Cell<Resting>>,
    aim: Rc<Cell<Aim>>,
    keeps_up: Rc<Cell<KeepsUp>>,
    viewport_height: Rc<Cell<Pixels>>,
    nested: Rc<RefCell<Nested>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum KeepsUp {
    #[default]
    AtOnce,
    Smoothly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Travel {
    Exactly,
    Smoothly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Turned {
    by: f32,
    travel: Travel,
}

impl Turned {
    fn of(delta: ScrollDelta, line_height: Pixels) -> Option<Self> {
        let by = delta.pixel_delta(line_height);
        let travel = if delta.precise() {
            Travel::Exactly
        } else {
            Travel::Smoothly
        };
        (by.y.abs() >= by.x.abs()).then_some(Self {
            by: by.y.into(),
            travel,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Aim {
    #[default]
    Place,
    Item(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Resting {
    #[default]
    AtEnd,
    Elsewhere,
}

impl Glide {
    pub(crate) fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            target_y: Rc::default(),
            last_frame: Rc::default(),
            resting: Rc::default(),
            aim: Rc::default(),
            keeps_up: Rc::default(),
            viewport_height: Rc::default(),
            nested: Rc::default(),
        }
    }

    pub(crate) fn scroll_to_bottom(&self) {
        self.keeps_up.set(KeepsUp::AtOnce);
        self.jump_to_end();
    }

    pub(crate) fn follow_end(&self) {
        self.keeps_up.set(KeepsUp::Smoothly);
    }

    fn is_behind_end(&self) -> bool {
        self.keeps_up.get() == KeepsUp::Smoothly
            && self.is_at_end()
            && self.aim.get() == Aim::Place
            && self.heading() > self.end() + 0.5
    }

    fn jump_to_end(&self) {
        self.target_y.set(None);
        self.resting.set(Resting::AtEnd);
        self.handle.scroll_to_bottom();
    }

    pub(crate) fn is_at_end(&self) -> bool {
        self.resting.get() == Resting::AtEnd
    }

    pub(crate) fn glide_to_end(&self) {
        self.set_target_y(f32::NEG_INFINITY);
    }

    pub(crate) fn jump_to(&self, y: f32) {
        self.target_y.set(None);
        self.resting.set(Resting::Elsewhere);
        self.handle.set_offset(point(px(0.), px(-y)));
    }

    pub(crate) fn drag_to(&self, y: f32) {
        let is_near_end = -y <= self.end() + 1.;
        self.set_target_y(if is_near_end { f32::NEG_INFINITY } else { -y });
        self.land();
    }

    pub(crate) fn is_resting_at_end(&self) -> bool {
        self.is_at_end() && self.target_y.get().is_none()
    }

    pub(crate) fn reading_line(&self) -> f32 {
        let into_view = self.handle.bounds().size.height * READING_LINE;
        f32::from(into_view - self.handle.offset().y)
    }

    pub(crate) fn glide_to_item(&self, item: usize, top: f32) {
        self.set_target_y(ITEM_MARGIN - top);
        self.aim.set(Aim::Item(item));
    }

    pub(crate) fn aimed_at(&self) -> Option<usize> {
        match self.aim.get() {
            Aim::Item(item) if self.is_moving() => Some(item),
            Aim::Item(_) | Aim::Place => None,
        }
    }

    pub(crate) fn is_moving(&self) -> bool {
        self.target_y.get().is_some()
    }

    pub(crate) fn keep_aiming_at_end(&self) {
        if self.is_moving() && self.is_at_end() && self.aim.get() == Aim::Place {
            self.glide_to_end();
        }
    }

    pub(crate) fn content_above_grew(&self, by: f32) {
        let offset = self.handle.offset();
        self.handle.set_offset(point(offset.x, offset.y - px(by)));
        self.target_y
            .set(self.target_y.get().map(|target_y| target_y - by));
    }

    pub(crate) fn over(&self, list: impl IntoElement) -> Div {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.wheel())
            .child(self.holding(list))
    }

    pub(crate) fn scroll_by(&self, delta_y: f32) {
        self.set_target_y(self.heading() + delta_y);
    }

    fn take(&self, Turned { by, travel }: Turned) -> f32 {
        let is_closing_in = self.is_moving() && self.is_at_end() && by < 0.;
        let lands_now = travel == Travel::Exactly && by != 0. && !is_closing_in;
        if lands_now {
            self.target_y.set(None);
        }
        let before = self.heading().max(self.end());
        self.scroll_by(by);
        let left = by - (self.heading() - before);
        if lands_now {
            self.land();
        }
        left
    }

    fn land(&self) {
        self.last_frame.set(None);
        if let Some(target_y) = self.target_y.take() {
            let offset = self.handle.offset();
            self.handle.set_offset(point(offset.x, px(target_y)));
        }
    }

    fn heading(&self) -> f32 {
        self.target_y
            .get()
            .unwrap_or_else(|| f32::from(self.handle.offset().y))
    }

    fn end(&self) -> f32 {
        (-f32::from(self.handle.max_offset().y)).min(0.)
    }

    fn set_target_y(&self, target_y: f32) {
        let end = self.end();
        let target_y = target_y.clamp(end, 0.);
        self.resting.set(if target_y == end {
            Resting::AtEnd
        } else {
            Resting::Elsewhere
        });
        self.aim.set(Aim::Place);
        self.target_y.set(Some(target_y));
    }

    pub(crate) fn reveal(&self, top: f32, bottom: f32) {
        let offset_y = self.heading();
        let viewport_height = f32::from(self.handle.bounds().size.height);
        if let Some(target_y) = reveal_offset(offset_y, viewport_height, top, bottom) {
            self.set_target_y(target_y);
        }
    }

    fn keep_end_in_view(&self, viewport_height: Pixels) {
        let resized = self.viewport_height.replace(viewport_height) != viewport_height;
        let is_drawn_at_end = -self.handle.offset().y >= self.handle.max_offset().y - px(1.);
        if resized && self.is_at_end() && is_drawn_at_end {
            self.jump_to_end();
        }
    }

    fn step(&self, window: &Window) {
        self.advance();
        if self.is_moving() {
            draw_next_frame(window);
        }
    }

    pub(crate) fn advance(&self) {
        if self.is_behind_end() {
            self.glide_to_end();
        }
        let Some(target_y) = self.target_y.get() else {
            return;
        };
        let now = instant();
        let dt_secs = self.last_frame.get().map_or(1. / 60., |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        let offset = self.handle.offset();
        let next_y = smooth_step(f32::from(offset.y), target_y, dt_secs);
        if next_y == target_y {
            self.target_y.set(None);
            self.last_frame.set(None);
        } else {
            self.last_frame.set(Some(now));
        }
        self.handle.set_offset(point(offset.x, px(next_y)));
        if self.is_resting_at_end() && self.keeps_up.get() == KeepsUp::AtOnce {
            self.handle.scroll_to_bottom();
        }
    }

    pub(crate) fn wheel(&self) -> impl IntoElement + use<> {
        let glide = self.clone();
        let resized = self.clone();
        canvas(
            move |bounds, window, _| {
                resized.keep_end_in_view(bounds.size.height);
                resized.step(window);
                resized.forget_boxes_in(window.current_view());
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |_, hitbox, window, _| {
                if glide.is_behind_end() {
                    draw_next_frame(window);
                }
                let view = window.current_view();
                let line_height = window.line_height();
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && let Some(turned) = Turned::of(event.delta, line_height)
                        && glide.takes_wheel(turned, (&hitbox, view), window, cx)
                    {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

fn draw_next_frame(window: &Window) {
    mark_moving();
    let view = window.current_view();
    window.on_next_display_frame(move |_, cx| cx.notify(view));
}

fn reveal_offset(offset_y: f32, viewport_height: f32, top: f32, bottom: f32) -> Option<f32> {
    if top < -offset_y {
        Some(-top)
    } else if bottom > viewport_height - offset_y {
        Some(viewport_height - bottom)
    } else {
        None
    }
}

fn smooth_step(from: f32, to: f32, dt_secs: f32) -> f32 {
    let next = from + (to - from) * (1. - (-SCROLL_DECAY_RATE * dt_secs).exp());
    if (to - next).abs() < 0.5 { to } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glide_converges_consistently_across_frame_rates() {
        let mut at_60 = 0.;
        for _ in 0..6 {
            at_60 = smooth_step(at_60, -300., 1. / 60.);
        }
        let mut at_120 = 0.;
        for _ in 0..12 {
            at_120 = smooth_step(at_120, -300., 1. / 120.);
        }
        assert!(
            (at_60 - at_120).abs() < 0.5,
            "{at_60} at 60 fps, {at_120} at 120"
        );
        assert!(at_60 > -300. && at_60 < -250., "{at_60}");
        assert_eq!(smooth_step(-299.8, -300., 1. / 60.), -300.);
    }

    #[test]
    fn reveal_moves_only_when_item_is_outside_viewport() {
        assert_eq!(reveal_offset(0., 400., 100., 136.), None);
        assert_eq!(reveal_offset(0., 400., 380., 416.), Some(-16.));
        assert_eq!(reveal_offset(-200., 400., 100., 136.), Some(-100.));
    }

    #[test]
    fn presence_settles_and_reverses_without_jumping() {
        let _clock = hold_clock();
        let mut presence = Presence::new(true);
        assert_eq!(presence.elapsed_ratio(instant()), 1.);
        let now = instant();
        presence.started_at = now - PANEL_DURATION.mul_f32(0.3);
        presence.visible = true;
        let before = ease_in_out(presence.elapsed_ratio(now));
        presence.set_visible(false);
        let after = 1. - ease_in_out(presence.elapsed_ratio(instant()));
        assert!((before - after).abs() < 0.05, "{before} then {after}");
        presence.set_visible(false);
        assert!(!presence.visible);
    }
}
