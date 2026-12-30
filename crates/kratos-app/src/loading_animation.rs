use std::{f32::consts::PI, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Div, ElementId, Font, FontId, GlyphId, IntoElement, ParentElement,
    Pixels, Point, RenderOnce, Rgba, ShapedLine, SharedString, Styled, TextRun, Window, canvas,
    div, fill, point, px, size, transparent_black,
};

use crate::{lift::lift, motion, theme};

const SHEEN: f32 = 1.8;
const SHEEN_SWEEP: f32 = 0.6;
const SHEEN_DIM: f32 = 0.5;
const SHEEN_LAYERS: [(f32, f32); 4] = [(0.34, 0.2), (0.24, 0.35), (0.15, 0.6), (0.07, 1.)];
const SWEEP: f32 = 2.;
const BAND: f32 = 3.;

type DrawIcon = Rc<dyn Fn() -> AnyElement>;

#[derive(IntoElement)]
struct Sheen {
    icon: DrawIcon,
    side: f32,
}

pub(crate) fn sheen(icon: impl Fn() -> AnyElement + 'static, side: f32) -> impl IntoElement {
    let icon: DrawIcon = Rc::new(icon);
    lift(size(px(side), px(side)), move |_, _| {
        let icon = icon.clone();
        Sheen { icon, side }.into_any_element()
    })
}

impl RenderOnce for Sheen {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { icon, side } = self;
        let cycle = (motion::beat(window, cx) / SHEEN).fract();
        let reach = 1. + SHEEN_LAYERS[0].0 * 2.;
        let middle = (ease(cycle / SHEEN_SWEEP) * reach - SHEEN_LAYERS[0].0) * side;
        div()
            .relative()
            .size(px(side))
            .flex_none()
            .child(div().absolute().opacity(SHEEN_DIM).child(icon()))
            .children(SHEEN_LAYERS.iter().map(|&(half, strength)| {
                let left = middle - half * side;
                div()
                    .absolute()
                    .top_0()
                    .left(px(left))
                    .w(px(half * side * 2.))
                    .h(px(side))
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(-left))
                            .opacity(strength)
                            .child(icon()),
                    )
            }))
    }
}

const GRID_LAP: f32 = 0.8;
const GRID_TRAIL: f32 = 4.8;
const GRID_FLOOR: f32 = 0.2;
const GRID_DOT: f32 = 0.42;
const GRID_RING: [(usize, usize); 8] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (2, 1),
    (2, 2),
    (1, 2),
    (0, 2),
    (0, 1),
];

pub(crate) fn grid(color: Rgba, side: f32) -> impl IntoElement {
    lift(size(px(side), px(side)), move |_, _| {
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let time = motion::beat(window, cx);
                paint_grid((color, time), bounds, window);
            },
        )
        .size_full()
        .into_any_element()
    })
}

fn grid_glow(time: f32, index: usize) -> f32 {
    let laps = GRID_RING.len() as f32;
    let head = (time / GRID_LAP).rem_euclid(1.) * laps;
    let behind = (head - index as f32).rem_euclid(laps);
    GRID_FLOOR + (1. - GRID_FLOOR) * (1. - behind / GRID_TRAIL).max(0.)
}

fn paint_grid((color, time): (Rgba, f32), bounds: Bounds<Pixels>, window: &mut Window) {
    let cell = f32::from(bounds.size.width) / 3.;
    let dot = cell * GRID_DOT;
    let mut paint = |(column, row): (usize, usize), glow: f32| {
        let corner = point(
            px(cell * (column as f32 + 0.5) - dot / 2.),
            px(cell * (row as f32 + 0.5) - dot / 2.),
        );
        let tint = Rgba {
            a: color.a * glow,
            ..color
        };
        window.paint_quad(
            fill(
                Bounds::new(bounds.origin + corner, size(px(dot), px(dot))),
                tint,
            )
            .corner_radii(px(dot * 0.25)),
        );
    };
    paint((1, 1), GRID_FLOOR);
    for (index, &at) in GRID_RING.iter().enumerate() {
        paint(at, grid_glow(time, index));
    }
}

fn ease(share: f32) -> f32 {
    0.5 - 0.5 * (PI * share.clamp(0., 1.)).cos()
}

pub(crate) fn shimmer(words: impl Into<SharedString>, color: Rgba) -> Div {
    swept(words, color, |window, cx| motion::beat(window, cx))
}

pub(crate) fn shimmer_from(words: impl Into<SharedString>, colors: (Rgba, Rgba)) -> Div {
    swept_from(words, colors, |window, cx| motion::beat(window, cx))
}

pub(crate) fn swept(
    words: impl Into<SharedString>,
    color: Rgba,
    clock: fn(&mut Window, &mut App) -> f32,
) -> Div {
    swept_from(words, (theme::text_muted(), color), clock)
}

fn swept_from(
    words: impl Into<SharedString>,
    colors: (Rgba, Rgba),
    clock: fn(&mut Window, &mut App) -> f32,
) -> Div {
    let words = words.into();
    let painted = words.clone();
    div()
        .relative()
        .min_w_0()
        .truncate()
        .text_color(transparent_black())
        .child(words)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| {
                    let time = clock(window, cx);
                    paint_shimmer(&painted, (colors, time), bounds, window);
                },
            )
            .absolute()
            .inset_0(),
        )
}

#[derive(Clone, Debug, PartialEq)]
struct Fitting {
    words: SharedString,
    font: Font,
    size: Pixels,
    width: Pixels,
}

#[derive(Clone, Copy)]
struct Letter {
    number: usize,
    font: FontId,
    glyph: GlyphId,
    at: Point<Pixels>,
    look: LetterLook,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LetterLook {
    Tinted,
    OwnColors,
}

struct Fitted {
    of: Fitting,
    letters: Vec<Letter>,
    count: usize,
    ascent: Pixels,
    height: Pixels,
}

impl Fitted {
    fn shape(of: Fitting, window: &Window) -> Self {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::ShimmerShaped);
        let line = fitted_line(&of, window);
        let number_of = |index: usize| line.text[..index].chars().count();
        let letters = line
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(move |glyph| (run.font_id, glyph)))
            .map(|(font, glyph)| Letter {
                number: number_of(glyph.index),
                font,
                glyph: glyph.id,
                at: glyph.position,
                look: if glyph.is_emoji {
                    LetterLook::OwnColors
                } else {
                    LetterLook::Tinted
                },
            })
            .collect();
        Self {
            letters,
            count: line.text.chars().count(),
            ascent: line.ascent,
            height: line.ascent + line.descent,
            of,
        }
    }
}

fn kept_fitting(of: Fitting, window: &mut Window) -> Rc<Fitted> {
    let id = ElementId::Name(of.words.clone());
    window.with_global_id(id, |id, window| {
        window.with_element_state(id, |known: Option<Rc<Fitted>>, window| {
            let fitted = known
                .filter(|known| known.of == of)
                .unwrap_or_else(|| Rc::new(Fitted::shape(of, window)));
            (fitted.clone(), fitted)
        })
    })
}

fn paint_shimmer(
    words: &SharedString,
    ((muted, color), time): ((Rgba, Rgba), f32),
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let fitting = Fitting {
        words: words.clone(),
        font: style.font(),
        size,
        width: bounds.size.width,
    };
    let fitted = kept_fitting(fitting, window);
    let above = (bounds.size.height - fitted.height) / 2. + fitted.ascent;
    let start = bounds.origin + point(px(0.), above);
    window.paint_layer(bounds, |window| {
        for letter in &fitted.letters {
            let at = start + letter.at;
            let painted = match letter.look {
                LetterLook::OwnColors => window.paint_emoji(at, letter.font, letter.glyph, size),
                LetterLook::Tinted => {
                    let lit = glow(letter.number, fitted.count, time);
                    let tint = theme::blend(muted, color, lit).into();
                    window.paint_glyph(at, letter.font, letter.glyph, size, tint)
                }
            };
            painted.ok();
        }
    });
}

fn fitted_line(of: &Fitting, window: &Window) -> ShapedLine {
    let shape = |words: SharedString| {
        let run = TextRun {
            len: words.len(),
            font: of.font.clone(),
            color: transparent_black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(words, of.size, &[run], None)
    };
    let whole = shape(of.words.clone());
    if whole.width <= of.width + px(1.) {
        return whole;
    }
    let room = of.width - shape("…".into()).width;
    let cut = whole.index_for_x(room).unwrap_or_default();
    shape(format!("{}…", of.words[..cut].trim_end()).into())
}

fn glow(index: usize, letters: usize, time: f32) -> f32 {
    let travel = letters as f32 + BAND * 2.;
    let middle = time.rem_euclid(SWEEP) / SWEEP * travel - BAND;
    let away = (index as f32 - middle) / BAND;
    (-away * away).exp()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_grid_lights_one_dot_fully_and_fades_the_trail_behind_it() {
        let time = GRID_LAP * 3. / 8.;
        let glows: Vec<f32> = (0..GRID_RING.len()).map(|at| grid_glow(time, at)).collect();
        assert!(
            (glows[3] - 1.).abs() < 1e-4,
            "the head dot is fully lit: {glows:?}"
        );
        assert!(
            glows[2] < glows[3] && glows[1] < glows[2],
            "the trail fades: {glows:?}"
        );
        assert!(
            (glows[4] - GRID_FLOOR).abs() < 1e-4,
            "the dot ahead rests: {glows:?}"
        );
    }

    use super::*;

    struct Installing;

    impl gpui::Render for Installing {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
                .w(px(90.))
                .child(shimmer("Installing the newest version", theme::text()))
        }
    }

    #[gpui::test]
    fn a_shimmer_shapes_its_words_once_and_keeps_moving(cx: &mut gpui::TestAppContext) {
        use crate::perf::{Counted, work_done_by};
        let _clock = motion::hold_clock();
        let mut shown = None;
        let first = work_done_by(|| {
            let (view, cx) = cx.add_window_view(|_, _| Installing);
            cx.run_until_parked();
            shown = Some((view, cx));
        });
        assert!((1..=2).contains(&first.of(Counted::ShimmerShaped)));
        let (view, cx) = shown.expect("the window");
        let redraws = Rc::new(std::cell::Cell::new(0));
        let seen = redraws.clone();
        let _watch = cx.update(|_, cx| cx.observe(&view, move |_, _| seen.set(seen.get() + 1)));
        let moving = work_done_by(|| {
            for _ in 0..30 {
                motion::let_a_beat_pass(cx);
            }
        });
        assert!(redraws.get() >= 29, "it moves on every frame");
        assert_eq!(moving.of(Counted::ShimmerShaped), 0);
    }

    #[test]
    fn the_band_lights_the_letter_it_is_over_and_leaves_the_far_ones_muted() {
        let letters = 8;
        let travel = letters as f32 + BAND * 2.;
        let over_fourth = (4. + BAND) / travel * SWEEP;
        assert!(
            glow(4, letters, over_fourth) > 0.99,
            "the letter under the band glows"
        );
        assert!(
            glow(0, letters, over_fourth) < 0.2,
            "a letter four away barely does"
        );
        assert!(
            glow(0, letters, 0.) < 0.4 && glow(letters - 1, letters, 0.) < 0.01,
            "the band starts before the first letter"
        );
    }
}
