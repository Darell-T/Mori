use std::{f32::consts::PI, fmt::Write as _, mem::replace, sync::Arc};

use gpui::{App, RenderImage, Rgba, Window};

use crate::{compacting_blocks, project_block, theme};

const FRAMES_PER_SECOND: f32 = 60.;
pub(crate) const SIZE: (f32, f32) = (22.5, 27.5);
const LOOP: f32 = 1.2;
pub(crate) const BLOCKS: usize = 3;
const EACH_LATER: f32 = 0.1;
const TURNING: f32 = 0.8;
const ALONE_LOOP: f32 = 1.8;
const ALONE_TURNING: f32 = 0.7;
const ALONE_VIEW: f32 = 24.;
const ALONE: Block = Block {
    top: 8.5,
    tall: 8.,
    wide: 0.75,
    aside: 0.,
    angle: 0.,
};
pub(crate) const MIDDLE: f32 = 16.;
pub(crate) const ICON_SCALE: f32 = 0.625;
const ICON_CENTER: f32 = 20.;
pub(crate) const ACROSS: f32 = 13.5;
pub(crate) const DEEP: f32 = 6.4;
pub(crate) const TALL: f32 = 6.6;
pub(crate) const FIRST_TOP: f32 = 8.;
pub(crate) const APART: f32 = 7.7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Move {
    #[default]
    Working,
    Compacting,
    Alone,
}

impl Move {
    fn frames(self) -> usize {
        let seconds = match self {
            Self::Working => LOOP,
            Self::Compacting => compacting_blocks::LOOP,
            Self::Alone => ALONE_LOOP,
        };
        (seconds * FRAMES_PER_SECOND).round() as usize
    }

    fn frame_at(self, seconds: f32) -> usize {
        (seconds * FRAMES_PER_SECOND) as usize % self.frames()
    }

    fn draw(self, frame: usize, paint: &Paint, cx: &App) -> Option<Arc<RenderImage>> {
        let seconds = frame as f32 / FRAMES_PER_SECOND;
        let picture = match self {
            Self::Working => svg(seconds, paint),
            Self::Compacting => compacting_blocks::svg(seconds, paint),
            Self::Alone => alone_svg(seconds, paint),
        };
        paint.picture_of(&picture, cx)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Paint {
    pub(crate) agent: Rgba,
    pub(crate) rest: Rgba,
    pub(crate) scale: f32,
}

impl Paint {
    pub(crate) fn of(agent: Rgba, window: &Window) -> Self {
        Self {
            agent,
            rest: theme::text_muted(),
            scale: window.scale_factor(),
        }
    }

    pub(crate) fn picture_of(&self, svg: &str, cx: &App) -> Option<Arc<RenderImage>> {
        cx.svg_renderer()
            .render_single_frame(svg.as_bytes(), self.scale)
            .ok()
    }

    pub(crate) fn blocks(&self) -> [Rgba; BLOCKS] {
        let toward = |color: u32, amount: f32| theme::mix(self.agent, theme::hex(color), amount);
        [self.agent, toward(0xD6_5CC0, 0.38), toward(0xA4_5CE6, 0.75)]
    }
}

#[derive(Default)]
pub(crate) struct Reel {
    of: (Move, Paint),
    pictures: Vec<Option<Arc<RenderImage>>>,
}

impl Reel {
    pub(crate) fn picture(
        &mut self,
        (moves, paint): (Move, Paint),
        seconds: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        if self.of != (moves, paint) || self.pictures.is_empty() {
            self.of = (moves, paint);
            for old in replace(&mut self.pictures, vec![None; moves.frames()])
                .into_iter()
                .flatten()
            {
                cx.drop_image(old, Some(window));
            }
        }
        let frame = moves.frame_at(seconds);
        let picture = &mut self.pictures[frame];
        if picture.is_none() {
            *picture = moves.draw(frame, &paint, cx);
        }
        picture.clone()
    }

    #[cfg(test)]
    pub(crate) fn rest(&self) -> Rgba {
        self.of.1.rest
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Twist {
    pub(crate) angle: f32,
    pub(crate) color: f32,
}

pub(crate) fn feet_below_icon_center() -> f32 {
    let feet = FIRST_TOP + (BLOCKS - 1) as f32 * APART + DEEP + TALL;
    (feet - ICON_CENTER) * ICON_SCALE
}

pub(crate) fn twist(seconds: f32, block: usize) -> Twist {
    let along = (seconds / LOOP - block as f32 * EACH_LATER).rem_euclid(1.);
    turned_by((along / TURNING).min(1.))
}

fn twist_alone(seconds: f32) -> Twist {
    let along = (seconds / ALONE_LOOP).rem_euclid(1.);
    turned_by((along / ALONE_TURNING).min(1.))
}

fn turned_by(turned: f32) -> Twist {
    Twist {
        angle: turned * turned * (3. - 2. * turned) * PI / 2.,
        color: (turned * PI).sin(),
    }
}

pub(crate) fn open_svg() -> String {
    let (width, height) = SIZE;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="-2 -2 36 44">"#
    )
}

fn svg(seconds: f32, paint: &Paint) -> String {
    let mut svg = open_svg();
    for (block, color) in paint.blocks().into_iter().enumerate().rev() {
        let Twist {
            angle,
            color: strength,
        } = twist(seconds, block);
        let tint = theme::mix(paint.rest, color, strength);
        let block = Block {
            top: FIRST_TOP + block as f32 * APART,
            tall: TALL,
            wide: 1.,
            aside: 0.,
            angle,
        };
        push_block(&mut svg, block, tint);
    }
    svg.push_str("</svg>");
    svg
}

fn alone_svg(seconds: f32, paint: &Paint) -> String {
    let Twist { angle, color } = twist_alone(seconds);
    let left = MIDDLE - ALONE_VIEW / 2.;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}" viewBox="{left} 0 {ALONE_VIEW} {ALONE_VIEW}">"#,
        side = project_block::SIDE,
    );
    let tint = theme::mix(paint.rest, paint.agent, color);
    push_block(&mut svg, Block { angle, ..ALONE }, tint);
    svg.push_str("</svg>");
    svg
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Block {
    pub(crate) top: f32,
    pub(crate) tall: f32,
    pub(crate) wide: f32,
    pub(crate) aside: f32,
    pub(crate) angle: f32,
}

pub(crate) fn push_block(svg: &mut String, block: Block, tint: Rgba) {
    let Block {
        top,
        tall,
        wide,
        aside,
        angle,
    } = block;
    let corner = |side: usize, below: f32| {
        let around = angle + side as f32 * PI / 2.;
        let (x, y) = (
            MIDDLE + aside + ACROSS * wide * around.cos(),
            top + DEEP * wide * around.sin() + below,
        );
        format!("{x:.2} {y:.2}")
    };
    for side in 0..4 {
        let facing = angle + (side as f32 + 0.5) * PI / 2.;
        if facing.sin() > 0.01 {
            let shade = 0.18 + 0.22 * (1. + facing.cos());
            let wall = [
                corner(side, 0.),
                corner(side + 1, 0.),
                corner(side + 1, tall),
                corner(side, tall),
            ];
            push_face(svg, &wall, theme::mix(tint, theme::hex(0), shade));
        }
    }
    push_face(svg, &[0, 1, 2, 3].map(|side| corner(side, 0.)), tint);
}

fn push_face(svg: &mut String, corners: &[String; 4], color: Rgba) {
    let color = u32::from(color) >> 8;
    write!(
        svg,
        r##"<path d="M{}Z" fill="#{color:06x}"/>"##,
        corners.join("L")
    )
    .expect("a string takes any text");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocks_turn_from_the_top_down_and_end_where_they_began() {
        let angles = |seconds: f32| [0, 1, 2].map(|block| twist(seconds, block).angle);
        let [top, middle, bottom] = angles(0.4);
        assert!(top > middle && middle > bottom, "{top} {middle} {bottom}");
        assert_eq!(angles(0.), angles(LOOP));
    }

    #[test]
    fn a_block_at_rest_is_grey_and_a_turning_one_has_its_color() {
        assert!(twist(LOOP * 0.9, 0).color.abs() < 1e-3);
        assert!(twist(LOOP * 0.4, 0).color > 0.99);
    }

    #[test]
    fn a_block_alone_turns_a_quarter_then_rests_in_grey() {
        assert!(twist_alone(0.).angle.abs() < 1e-3 && twist_alone(0.).color.abs() < 1e-3);
        let halfway = twist_alone(ALONE_LOOP * ALONE_TURNING / 2.);
        assert!((halfway.angle - PI / 4.).abs() < 1e-3 && halfway.color > 0.99);
        let resting = twist_alone(ALONE_LOOP * 0.9);
        assert!((resting.angle - PI / 2.).abs() < 1e-3 && resting.color.abs() < 1e-3);
        const { assert!(ACROSS * ALONE.wide <= ALONE_VIEW / 2.) };
    }

    #[test]
    fn the_loop_replays_its_frames_sixty_times_a_second() {
        assert_eq!(Move::Working.frame_at(0.), 0);
        assert_eq!(Move::Working.frame_at(0.51), 30);
        assert_eq!(Move::Working.frame_at(LOOP + 0.01), 0);
        assert_eq!(
            [Move::Working, Move::Compacting, Move::Alone].map(Move::frames),
            [72, 168, 108]
        );
    }

    #[gpui::test]
    fn every_frame_of_the_loop_is_drawn(cx: &mut gpui::TestAppContext) {
        let paint = Paint {
            agent: theme::hex(0xD9_7757),
            rest: theme::hex(0x80_8080),
            scale: 1.,
        };
        for moves in [Move::Working, Move::Compacting, Move::Alone] {
            let mut frames = 0..moves.frames();
            assert!(cx.update(|cx| frames.all(|at| moves.draw(at, &paint, cx).is_some())));
        }
    }
}
