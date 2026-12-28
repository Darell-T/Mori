use std::{cell::Cell, f32::consts::PI, fmt::Write as _, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    AnyElement, Bounds, Context, Corners, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Render, RenderImage, Rgba, Styled as _, Task, Window,
    canvas, div, point, px, size,
};

use crate::{
    blocks::{
        ACROSS, APART, BLOCKS, Block, DEEP, ICON_SCALE, MIDDLE, Paint, TALL, push_block, twist,
    },
    motion,
    theme::{self, Appearance},
};

pub(crate) const ROOM: f32 = 44.;
const STANDS_ABOVE_BOX: f32 = 5.;
const SCALE: f32 = 1.15;
const BESIDE: f32 = 28.5;
const REST_STRENGTH: f32 = 0.62;

const PIECES: usize = 4;
const FLIES: f32 = 0.72;
const LOCKS: f32 = 1.05;
const FLASH: f32 = 0.4;
const ARRIVES: f32 = LOCKS + FLASH;

const EACH_WAVE: f32 = 5.;
const FIRST_LIFT: f32 = 0.8;
const EACH_LATER: f32 = 0.32;
const RISES: f32 = 0.85;
const STAYS_UP: f32 = 0.05;
const SETTLES: f32 = 1.;
const LIFT: f32 = 7.;
const LIFTED_COLOR: f32 = 0.85;
const WAVE_ENDS: f32 = FIRST_LIFT + (BLOCKS - 1) as f32 * EACH_LATER + RISES + STAYS_UP + SETTLES;

const CALMS: f32 = 0.42;
const JOINS: f32 = 0.6;

pub(crate) type Spot = Rc<Cell<Option<Point<Pixels>>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MessageBox {
    Empty,
    BeingFilled,
    OffScreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Row {
    #[default]
    Away,
    Arriving {
        since: f32,
    },
    Waiting {
        since: f32,
    },
    StillWhileTyping {
        since: f32,
        lifts: [f32; BLOCKS],
    },
    BecomingIcon {
        since: f32,
        from: Point<Pixels>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Redraw {
    EachFrame,
    EachBeat,
    After(f32),
    Never,
}

impl Row {
    fn next(self, message_box: MessageBox, now: f32) -> Self {
        match message_box {
            MessageBox::OffScreen => self.after_leaving(now),
            MessageBox::Empty | MessageBox::BeingFilled if self.has_arrived(now) => {
                self.at_the_box(message_box, now)
            }
            MessageBox::Empty | MessageBox::BeingFilled => self.on_its_way(now),
        }
    }

    fn after_leaving(self, now: f32) -> Self {
        match self {
            Self::BecomingIcon { since, .. } if now - since < JOINS => self,
            _ => Self::Away,
        }
    }

    fn has_arrived(self, now: f32) -> bool {
        match self {
            Self::Away | Self::BecomingIcon { .. } => false,
            Self::Arriving { since } => now - since >= ARRIVES,
            Self::Waiting { .. } | Self::StillWhileTyping { .. } => true,
        }
    }

    fn on_its_way(self, now: f32) -> Self {
        match self {
            Self::Arriving { .. } => self,
            _ => Self::Arriving { since: now },
        }
    }

    fn at_the_box(self, message_box: MessageBox, now: f32) -> Self {
        let is_empty = message_box == MessageBox::Empty;
        match self {
            Self::Arriving { since } if is_empty => Self::Waiting {
                since: since + LOCKS,
            },
            Self::StillWhileTyping { .. } if is_empty => Self::Waiting { since: now },
            Self::Arriving { .. } | Self::Waiting { .. } if !is_empty => Self::StillWhileTyping {
                since: now,
                lifts: self.lifts(now),
            },
            _ => self,
        }
    }

    fn lifts(self, now: f32) -> [f32; BLOCKS] {
        match self {
            Self::Waiting { since } => {
                let along = (now - since).rem_euclid(EACH_WAVE);
                [0, 1, 2].map(|block| wave(along, block))
            }
            Self::StillWhileTyping { since, lifts } => {
                let left = 1. - part(now - since, 0., CALMS);
                lifts.map(|lift| lift * left)
            }
            Self::Away | Self::Arriving { .. } | Self::BecomingIcon { .. } => [0.; BLOCKS],
        }
    }

    fn redraw(self, now: f32) -> Redraw {
        match self {
            Self::Arriving { .. } | Self::BecomingIcon { .. } => Redraw::EachFrame,
            Self::Waiting { since } => {
                let along = (now - since).rem_euclid(EACH_WAVE);
                if along < FIRST_LIFT {
                    Redraw::After(FIRST_LIFT - along)
                } else if along < WAVE_ENDS {
                    Redraw::EachBeat
                } else {
                    Redraw::After(EACH_WAVE - along + FIRST_LIFT)
                }
            }
            Self::StillWhileTyping { since, lifts } => {
                if now - since < CALMS && lifts != [0.; BLOCKS] {
                    Redraw::EachBeat
                } else {
                    Redraw::Never
                }
            }
            Self::Away => Redraw::Never,
        }
    }

    fn scene(self, now: f32) -> Scene {
        match self {
            Self::Arriving { since } if now - since < LOCKS => flying_in(now - since),
            Self::Arriving { since } => {
                let flash = 1. - part(now - since, LOCKS, FLASH);
                standing([0.; BLOCKS], flash)
            }
            Self::BecomingIcon { since, .. } => joining(smooth(part(now - since, 0., JOINS)), now),
            Self::Away | Self::Waiting { .. } | Self::StillWhileTyping { .. } => {
                standing(self.lifts(now), 0.)
            }
        }
    }
}

fn part(at: f32, from: f32, lasts: f32) -> f32 {
    ((at - from) / lasts).clamp(0., 1.)
}

fn smooth(along: f32) -> f32 {
    along * along * (3. - 2. * along)
}

fn between(from: f32, to: f32, along: f32) -> f32 {
    from + (to - from) * along
}

fn wave(along: f32, block: usize) -> f32 {
    let starts = FIRST_LIFT + block as f32 * EACH_LATER;
    let risen = smooth(part(along, starts, RISES));
    let settled = smooth(part(along, starts + RISES + STAYS_UP, SETTLES));
    risen - settled
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Slab {
    block: Block,
    of: usize,
    strength: f32,
    flash: f32,
    seen: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shadow {
    aside: f32,
    seen: f32,
}

#[derive(Clone, Debug, PartialEq)]
struct Scene {
    wide: f32,
    high: f32,
    scale: f32,
    shadows: Vec<Shadow>,
    slabs: Vec<Slab>,
}

const BELOW: f32 = 4.;
const ROW_SPACE: (f32, f32) = (100., 36.);
const FLIGHT_SPACE: (f32, f32) = (300., 116.);
const STACK_SPACE: (f32, f32) = (100., 46.);

impl Scene {
    fn size(&self) -> (f32, f32) {
        (self.wide * self.scale, (self.high + BELOW) * self.scale)
    }

    fn place(&self, feet: Point<Pixels>) -> Bounds<Pixels> {
        let (wide, high) = self.size();
        let corner = point(px(wide / 2.), px(self.high * self.scale));
        Bounds::new(feet - corner, size(px(wide), px(high)))
    }

    fn svg(&self, look: Look) -> String {
        let (width, height) = self.size();
        let (wide, high) = (self.wide, self.high);
        let left = MIDDLE - wide / 2.;
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{left} {} {wide} {}">"#,
            -high,
            high + BELOW,
        );
        for shadow in &self.shadows {
            write!(
                svg,
                r##"<ellipse cx="{:.2}" cy="{:.2}" rx="{:.2}" ry="{:.2}" fill="#000" opacity="{:.3}"/>"##,
                MIDDLE + shadow.aside,
                -DEEP * 0.45,
                ACROSS * 1.02,
                DEEP * 0.85,
                shadow.seen * look.shadow,
            )
            .expect("a string takes any text");
        }
        let colors = look.paint.blocks();
        for slab in &self.slabs {
            let tint = theme::mix(look.paint.rest, colors[slab.of], slab.strength);
            let tint = theme::mix(tint, theme::hex(0xFF_FFFF), slab.flash * 0.35);
            write!(svg, r#"<g opacity="{:.3}">"#, slab.seen).expect("a string takes any text");
            push_block(&mut svg, slab.block, tint);
            svg.push_str("</g>");
        }
        svg.push_str("</svg>");
        svg
    }
}

fn whole(aside: f32, up: f32, angle: f32) -> Block {
    Block {
        top: -(DEEP + TALL) - up,
        tall: TALL,
        wide: 1.,
        aside,
        angle,
    }
}

fn beside(block: usize) -> f32 {
    (block as f32 - 1.) * BESIDE
}

fn standing(lifts: [f32; BLOCKS], flash: f32) -> Scene {
    let each = || lifts.into_iter().enumerate();
    let shadows = each().map(|(block, lift)| Shadow {
        aside: beside(block),
        seen: (-lift * LIFT / 14.).exp(),
    });
    let slabs = each().map(|(block, lift)| Slab {
        block: whole(beside(block), lift * LIFT, 0.),
        of: block,
        strength: between(REST_STRENGTH, 1., (lift * LIFTED_COLOR).max(flash)),
        flash,
        seen: 1.,
    });
    Scene {
        wide: ROW_SPACE.0,
        high: ROW_SPACE.1,
        scale: SCALE,
        shadows: shadows.collect(),
        slabs: slabs.collect(),
    }
}

fn piece(block: usize, piece: usize, seconds: f32) -> Slab {
    let number = (block * PIECES + piece) as f32;
    let around = number * 2.399;
    let far = 61. + ((block * 5 + piece * 7) % 6) as f32 * 11.3;
    let up = 30. + (around * 1.7).sin().abs() * 54.;
    let starts = ((block * 3 + piece * 5) % 7) as f32 * 0.03 + block as f32 * 0.1;
    let along = 1. - (1. - part(seconds, starts, FLIES)).powi(3);
    let away = 1. - along;
    let side = piece as f32 * PI / 2.;
    let spins = if piece.is_multiple_of(2) { -2.6 } else { 2.6 };
    let place = whole(
        beside(block) + side.cos() * ACROSS / 2. + around.cos() * far * away,
        up * away - side.sin() * DEEP / 2.,
        away * spins,
    );
    Slab {
        block: Block { wide: 0.5, ..place },
        of: block,
        strength: 1.,
        flash: 0.,
        seen: (along * 2.2).min(1.),
    }
}

fn flying_in(seconds: f32) -> Scene {
    let mut slabs: Vec<Slab> = (0..BLOCKS * PIECES)
        .map(|number| piece(number / PIECES, number % PIECES, seconds))
        .collect();
    slabs.sort_by(|one, other| one.block.top.total_cmp(&other.block.top));
    let shadows = (0..BLOCKS).map(|block| Shadow {
        aside: beside(block),
        seen: part(seconds, 0.5, 0.5),
    });
    Scene {
        wide: FLIGHT_SPACE.0,
        high: FLIGHT_SPACE.1,
        scale: SCALE,
        shadows: shadows.collect(),
        slabs,
    }
}

fn joining(along: f32, now: f32) -> Scene {
    let slabs = (0..BLOCKS).rev().map(|block| {
        let icon = twist(now, block);
        let up = (BLOCKS - 1 - block) as f32 * APART * along;
        Slab {
            block: whole(beside(block) * (1. - along), up, icon.angle * along),
            of: block,
            strength: between(REST_STRENGTH, icon.color, along),
            flash: 0.,
            seen: 1.,
        }
    });
    Scene {
        wide: STACK_SPACE.0,
        high: STACK_SPACE.1,
        scale: between(SCALE, ICON_SCALE, along),
        shadows: Vec::new(),
        slabs: slabs.collect(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    paint: Paint,
    shadow: f32,
}

struct Drawn {
    scene: Scene,
    look: Look,
    picture: Arc<RenderImage>,
}

pub(crate) struct LandedAsIcon;

impl EventEmitter<LandedAsIcon> for BlockRow {}

pub(crate) struct BlockRow {
    row: Row,
    message_box: MessageBox,
    agent: Rgba,
    feet: Spot,
    icon: Spot,
    drawn: Option<Drawn>,
    next_wave: Task<()>,
}

impl BlockRow {
    pub(crate) fn new(icon: Spot) -> Self {
        Self {
            row: Row::Away,
            message_box: MessageBox::OffScreen,
            agent: theme::text(),
            feet: Spot::default(),
            icon,
            drawn: None,
            next_wave: Task::ready(()),
        }
    }

    pub(crate) fn follow(&mut self, message_box: MessageBox, agent: Rgba) {
        self.agent = agent;
        self.message_box = message_box;
        self.row = self.row.next(message_box, motion::now());
    }

    fn move_on(&mut self, now: f32, cx: &mut Context<Self>) {
        let was_flying = self.is_becoming_icon();
        self.row = self.row.next(self.message_box, now);
        if was_flying && !self.is_becoming_icon() {
            cx.emit(LandedAsIcon);
        }
    }

    pub(crate) fn become_icon(&mut self, cx: &Context<Self>) {
        self.icon.set(None);
        self.row = match self.feet.get() {
            Some(from) if !cx.reduce_motion() => Row::BecomingIcon {
                since: motion::now(),
                from,
            },
            _ => Row::Away,
        };
    }

    pub(crate) fn is_becoming_icon(&self) -> bool {
        matches!(self.row, Row::BecomingIcon { .. })
    }

    fn draw_again(&mut self, now: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.next_wave = Task::ready(());
        match self.row.redraw(now) {
            Redraw::EachFrame => window.request_animation_frame(),
            Redraw::EachBeat => {
                motion::beat(window, cx);
            }
            Redraw::After(seconds) => {
                self.next_wave = cx.spawn(async move |row, cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs_f32(seconds))
                        .await;
                    row.update(cx, |_, cx| cx.notify()).ok();
                });
            }
            Redraw::Never => {}
        }
    }

    fn picture(
        &mut self,
        scene: &Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let look = Look {
            paint: Paint::of(self.agent, window),
            shadow: match theme::current().appearance {
                Appearance::Dark => 0.34,
                Appearance::Light => 0.16,
            },
        };
        if let Some(drawn) = &self.drawn
            && drawn.scene == *scene
            && drawn.look == look
        {
            return Some(drawn.picture.clone());
        }
        let picture = look.paint.picture_of(&scene.svg(look), cx)?;
        let before = self.drawn.replace(Drawn {
            scene: scene.clone(),
            look,
            picture: picture.clone(),
        });
        if let Some(before) = before {
            cx.drop_image(before.picture, Some(window));
        }
        Some(picture)
    }

    fn flight(&self, scene: Scene, now: f32, picture: Option<Arc<RenderImage>>) -> AnyElement {
        let Row::BecomingIcon { since, from } = self.row else {
            return div().into_any_element();
        };
        let along = smooth(part(now - since, 0., JOINS));
        let icon = self.icon.clone();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                if let Some(icon) = icon.get() {
                    let feet = from + (icon - from) * along;
                    paint(picture, scene.place(feet), window);
                }
            },
        )
        .size_full()
        .into_any_element()
    }

    fn at_the_box(&self, scene: Scene, picture: Option<Arc<RenderImage>>) -> AnyElement {
        let feet = self.feet.clone();
        let blocks = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let stands = point(bounds.center().x, bounds.bottom() - px(STANDS_ABOVE_BOX));
                feet.set(Some(stands));
                paint(picture, scene.place(stands), window);
            },
        );
        div()
            .debug_selector(|| "block-row".to_owned())
            .w_full()
            .h(px(ROOM))
            .child(blocks.size_full())
            .into_any_element()
    }
}

fn paint(picture: Option<Arc<RenderImage>>, place: Bounds<Pixels>, window: &mut Window) {
    if let Some(picture) = picture {
        window
            .paint_image(place, Corners::default(), picture, 0, false)
            .ok();
    }
}

impl Render for BlockRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = motion::now();
        if cx.reduce_motion() {
            self.next_wave = Task::ready(());
            let scene = standing([0.; BLOCKS], 0.);
            let picture = self.picture(&scene, window, cx);
            return self.at_the_box(scene, picture);
        }
        self.move_on(now, cx);
        self.draw_again(now, window, cx);
        let scene = self.row.scene(now);
        let picture = self.picture(&scene, window, cx);
        if self.is_becoming_icon() {
            self.flight(scene, now, picture)
        } else {
            self.at_the_box(scene, picture)
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;

    const AT_REST: [f32; BLOCKS] = [0.; BLOCKS];

    fn waiting() -> Row {
        Row::Waiting { since: 0. }
    }

    #[test]
    fn a_wave_goes_from_left_to_right_and_starts_and_ends_at_rest() {
        for at in [
            0.,
            FIRST_LIFT,
            WAVE_ENDS + 0.01,
            EACH_WAVE - 0.01,
            EACH_WAVE,
        ] {
            assert_eq!(waiting().lifts(at), AT_REST, "at {at}");
        }
        for block in 0..BLOCKS {
            let top = FIRST_LIFT + block as f32 * EACH_LATER + RISES;
            assert!(waiting().lifts(top)[block] > 0.99);
        }
        let [left, middle, right] = waiting().lifts(FIRST_LIFT + 0.7);
        assert!(left > middle && middle > right, "{left} {middle} {right}");
    }

    #[test]
    fn nothing_is_drawn_again_between_two_waves() {
        assert_eq!(waiting().redraw(FIRST_LIFT + 0.1), Redraw::EachBeat);
        let Redraw::After(wait) = waiting().redraw(4.) else {
            panic!("it rests");
        };
        assert!((wait - (EACH_WAVE + FIRST_LIFT - 4.)).abs() < 1e-3);
    }

    #[test]
    fn typing_settles_the_blocks_and_keeps_them_still_until_the_box_is_empty() {
        let mid_wave = FIRST_LIFT + RISES;
        let typing = waiting().next(MessageBox::BeingFilled, mid_wave);
        assert_eq!(typing.lifts(mid_wave), waiting().lifts(mid_wave), "no jump");
        assert_eq!(typing.redraw(mid_wave), Redraw::EachBeat);
        for later in [CALMS, 1., 7., 60.] {
            let now = mid_wave + later;
            let typing = typing.next(MessageBox::BeingFilled, now);
            assert_eq!(typing.lifts(now), AT_REST);
            assert_eq!(typing.redraw(now), Redraw::Never);
        }
        let emptied = typing.next(MessageBox::Empty, 60.);
        assert_eq!(emptied, Row::Waiting { since: 60. });
    }

    #[test]
    fn the_blocks_arrive_wait_and_become_the_icon() {
        let arriving = Row::Away.next(MessageBox::Empty, 0.);
        assert_eq!(arriving, Row::Arriving { since: 0. });
        assert_eq!(arriving.next(MessageBox::BeingFilled, 1.), arriving);
        let waits = arriving.next(MessageBox::Empty, ARRIVES);
        assert_eq!(waits, Row::Waiting { since: LOCKS });
        assert_eq!(waits.scene(ARRIVES + 0.01), arriving.scene(ARRIVES + 0.01));
        let from = point(px(0.), px(0.));
        let leaving = Row::BecomingIcon { since: 9., from };
        assert_eq!(leaving.next(MessageBox::OffScreen, 9.5), leaving);
        assert_eq!(leaving.next(MessageBox::OffScreen, 9. + JOINS), Row::Away);
    }

    #[test]
    fn the_row_ends_as_the_stack_of_the_working_icon() {
        let stack = joining(1., 0.3);
        assert_eq!(stack.scale, ICON_SCALE);
        for slab in &stack.slabs {
            let icon = twist(0.3, slab.of);
            assert_eq!((slab.block.aside, slab.block.angle), (0., icon.angle));
            assert!((slab.strength - icon.color).abs() < 1e-5);
        }
        let start = joining(0., 0.3);
        let row = standing(AT_REST, 0.);
        assert_eq!(start.scale, row.scale);
        for slab in start.slabs {
            assert_eq!(slab.block, row.slabs[slab.of].block);
        }
    }

    #[test]
    fn a_block_is_about_31_pixels_wide() {
        assert!((ACROSS * 2. * SCALE - 31.).abs() < 0.2);
    }

    fn redraws(row: &Entity<BlockRow>, cx: &mut VisualTestContext) -> usize {
        let seen = Rc::new(Cell::new(0));
        let counted = seen.clone();
        let watch = cx.update(|_, cx| cx.observe(row, move |_, _| counted.set(counted.get() + 1)));
        for _ in 0..30 {
            cx.executor().advance_clock(motion::EACH_BEAT);
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        drop(watch);
        seen.get()
    }

    #[gpui::test]
    fn someone_who_wants_less_motion_sees_the_row_stand_still(cx: &mut TestAppContext) {
        let open = |cx: &mut TestAppContext| {
            let (row, cx) = cx.add_window_view(|_, _| BlockRow::new(Spot::default()));
            let cx: &mut VisualTestContext = cx;
            row.update(cx, |row, cx| {
                row.follow(MessageBox::Empty, theme::text());
                cx.notify();
            });
            cx.run_until_parked();
            let moved = redraws(&row, cx);
            let scene = row.read_with(cx, |row, _| {
                row.drawn.as_ref().map(|drawn| drawn.scene.clone())
            });
            (moved, scene)
        };
        assert!(open(cx).0 > 0, "it opens with a move");
        cx.update(|cx| cx.set_reduce_motion(true));
        assert_eq!(open(cx), (0, Some(standing(AT_REST, 0.))));
    }
}
