use std::time::Instant;

use gpui::{
    BorderStyle, Bounds, PathBuilder, Pixels, Rgba, Window, fill, linear_color_stop,
    linear_gradient, point, px, quad, rgb, size,
};

use crate::{provider::Model, theme};

pub(crate) const METER_HEIGHT: f32 = 24.;
const STOP_INSET: f32 = 14.;
const STOP_DOT: f32 = 3.;
const STRANDS: usize = 7;
const STRAND_STEP: f32 = 4.;
const STRAND_SWING: f32 = 6.5;
const TOP_COLOR: u32 = 0xE8785A;
const GLIDE: f32 = 0.22;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Effort {
    Low,
    Medium,
    #[default]
    High,
    ExtraHigh,
    Max,
    Ultra,
    Ultrathink,
    Ultracode,
}

pub(crate) const UP_TO_XHIGH: &[Effort] =
    &[Effort::Low, Effort::Medium, Effort::High, Effort::ExtraHigh];

pub(crate) const UP_TO_MAX: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
];

pub(crate) const OPENAI_ULTRA: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
    Effort::Ultra,
];

pub(crate) const CLAUDE_ULTRA: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
    Effort::Ultrathink,
    Effort::Ultracode,
];

impl Effort {
    pub(crate) const ALL: [Self; 8] = [
        Self::Low,
        Self::Medium,
        Self::High,
        Self::ExtraHigh,
        Self::Max,
        Self::Ultra,
        Self::Ultrathink,
        Self::Ultracode,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::ExtraHigh => "Extra high",
            Self::Max => "Max",
            Self::Ultra => "Ultra",
            Self::Ultrathink => "Ultrathink",
            Self::Ultracode => "Ultracode",
        }
    }

    pub(crate) fn offered(model: Model) -> &'static [Self] {
        model.efforts
    }

    pub(crate) fn within(self, model: Model) -> Self {
        let offered = Self::offered(model);
        if offered.contains(&self) {
            self
        } else {
            offered.last().copied().unwrap_or(self)
        }
    }

    pub(crate) fn stop(self) -> f32 {
        match self {
            Self::Low => 1.,
            Self::Medium => 2.,
            Self::High => 3.,
            Self::ExtraHigh => 4.,
            Self::Max => 5.,
            Self::Ultra | Self::Ultrathink => 6.,
            Self::Ultracode => 7.,
        }
    }
}

pub(crate) fn nearest(levels: &[Effort], at: f32) -> Effort {
    levels
        .iter()
        .copied()
        .min_by(|a, b| (a.stop() - at).abs().total_cmp(&(b.stop() - at).abs()))
        .unwrap_or_default()
}

fn span(levels: &[Effort]) -> f32 {
    levels.last().map_or(1., |last| last.stop())
}

pub(crate) fn at_x(meter: Bounds<Pixels>, x: Pixels, levels: &[Effort]) -> f32 {
    let width = f32::from(meter.size.width);
    let span = span(levels);
    if width <= 0. || span <= 1. {
        return 1.;
    }
    ((f32::from(x - meter.origin.x) + STOP_INSET) / width * span).clamp(1., span)
}

fn stop_x(at: f32, span: f32, width: f32) -> f32 {
    width * at / span - STOP_INSET
}

fn fill_width(at: f32, span: f32, width: f32) -> f32 {
    let into_last_step = (at - (span - 1.)).clamp(0., 1.);
    stop_x(at, span, width) + STOP_INSET * into_last_step
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colors {
    pub(crate) levels: [u32; 4],
    pub(crate) spark: u32,
}

impl Default for Colors {
    fn default() -> Self {
        PRESETS[0].colors
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Level(usize),
    Spark,
}

impl Slot {
    pub(crate) const ALL: [Self; 5] = [
        Self::Level(0),
        Self::Level(1),
        Self::Level(2),
        Self::Level(3),
        Self::Spark,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Level(level) => Effort::ALL[level].name(),
            Self::Spark => "Lines",
        }
    }
}

impl Colors {
    pub(crate) fn get(&self, slot: Slot) -> u32 {
        match slot {
            Slot::Level(level) => self.levels[level],
            Slot::Spark => self.spark,
        }
    }

    pub(crate) fn set(&mut self, slot: Slot, color: u32) {
        match slot {
            Slot::Level(level) => self.levels[level] = color,
            Slot::Spark => self.spark = color,
        }
    }

    pub(crate) fn preset(&self) -> Option<&'static str> {
        PRESETS
            .iter()
            .find(|preset| preset.colors == *self)
            .map(|preset| preset.name)
    }

    fn tone(&self, level: f32) -> Rgba {
        let level = level.clamp(0., 3.);
        let low = (level.floor() as usize).min(2);
        mix(self.levels[low], self.levels[low + 1], level - low as f32)
    }

    fn glow(&self, at: f32) -> Rgba {
        let extra_high = Effort::ExtraHigh.stop();
        let beyond = (at - extra_high) / (Effort::Ultracode.stop() - extra_high);
        theme::blend(self.tone(at - 1.), rgb(TOP_COLOR), beyond.clamp(0., 1.))
    }
}

pub(crate) struct Preset {
    pub(crate) name: &'static str,
    pub(crate) colors: Colors,
}

const fn preset(name: &'static str, levels: [u32; 4], spark: u32) -> Preset {
    Preset {
        name,
        colors: Colors { levels, spark },
    }
}

pub(crate) const PRESETS: [Preset; 9] = [
    preset(
        "Editor accents",
        [0x5C7A99, 0x56B6C2, 0x61AFEF, 0xC678DD],
        0xFFFFFF,
    ),
    preset(
        "Survey favorites",
        [0x6E87B0, 0x5FA8A8, 0x7FA4E8, 0xA68CE0],
        0xFFFFFF,
    ),
    preset(
        "Pastel editor",
        [0x7F849C, 0x89B4FA, 0xB4BEFE, 0xCBA6F7],
        0xFFFFFF,
    ),
    preset(
        "Anatomy chart",
        [0x8A9DC0, 0x8FB09A, 0xC98B8B, 0xA88FBF],
        0xF4F1EA,
    ),
    preset(
        "Deep water",
        [0x7F8FA6, 0x6FA3A0, 0x8CC7C0, 0xB9D9E6],
        0xF2F7FA,
    ),
    preset("Aurora", [0x6F86A8, 0x6FA8A0, 0x8F9EDB, 0xB08FD8], 0xFFFFFF),
    preset(
        "Phosphor green",
        [0x5E7D66, 0x6E9F78, 0x86C08F, 0xA8DDB0],
        0xE9FFE9,
    ),
    preset(
        "Wine and blush",
        [0xA08F8C, 0xB89497, 0xD08A8E, 0xC66A78],
        0xFFEDEA,
    ),
    preset(
        "Ink and bone",
        [0x6E6A62, 0x8F8A80, 0xB5AFA3, 0xD3CDBF],
        0xFFFFFF,
    ),
];

pub(crate) fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn mix(from: u32, to: u32, amount: f32) -> Rgba {
    theme::blend(rgb(from), rgb(to), amount)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ThumbState {
    Gliding { from: f32, to: f32 },
    Held(f32),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Thumb {
    since: Instant,
    state: ThumbState,
}

impl Thumb {
    pub(crate) fn new(effort: Effort) -> Self {
        let stop = effort.stop();
        Self {
            since: Instant::now(),
            state: ThumbState::Gliding {
                from: stop,
                to: stop,
            },
        }
    }

    pub(crate) fn held(self) -> Option<f32> {
        match self.state {
            ThumbState::Held(at) => Some(at),
            ThumbState::Gliding { .. } => None,
        }
    }

    pub(crate) fn hold(&mut self, at: f32) {
        self.state = ThumbState::Held(at);
    }

    fn at(self, now: Instant) -> f32 {
        match self.state {
            ThumbState::Held(at) => at,
            ThumbState::Gliding { from, to } => {
                let done = (now.duration_since(self.since).as_secs_f32() / GLIDE).min(1.);
                from + (to - from) * ease_out(done)
            }
        }
    }

    pub(crate) fn glide_to(&mut self, effort: Effort) {
        let next = effort.stop();
        if matches!(self.state, ThumbState::Gliding { to, .. } if to == next) {
            return;
        }
        let now = Instant::now();
        *self = Self {
            since: now,
            state: ThumbState::Gliding {
                from: self.at(now),
                to: next,
            },
        };
    }
}

fn ease_out(done: f32) -> f32 {
    1. - (1. - done).powi(3)
}

#[derive(Clone, Copy)]
pub(crate) struct Meter {
    pub(crate) thumb: Thumb,
    pub(crate) levels: &'static [Effort],
    pub(crate) colors: Colors,
}

pub(crate) fn paint_meter(bounds: Bounds<Pixels>, meter: &Meter, time: f32, window: &mut Window) {
    let at = meter.thumb.at(Instant::now());
    let width = f32::from(bounds.size.width);
    let span = span(meter.levels);
    window.paint_quad(quad(
        bounds,
        bounds.size.height / 2.,
        theme::on_glass(),
        px(1.),
        theme::divider(),
        BorderStyle::default(),
    ));
    let filled = fill_width(at, span, width).clamp(METER_HEIGHT, width.max(METER_HEIGHT));
    for stop in meter.levels.iter().map(|level| level.stop()) {
        let x = stop_x(stop, span, width);
        if x > filled + STOP_DOT * 2. {
            let dot = Bounds::centered_at(
                point(bounds.origin.x + px(x), bounds.center().y),
                size(px(STOP_DOT), px(STOP_DOT)),
            );
            window.paint_quad(fill(dot, theme::text_faint()).corner_radii(px(STOP_DOT / 2.)));
        }
    }
    let filled = Bounds::new(bounds.origin, size(px(filled), bounds.size.height));
    paint_glow(filled, &meter.colors, at, time, window);
}

fn paint_glow(bounds: Bounds<Pixels>, colors: &Colors, at: f32, time: f32, window: &mut Window) {
    let gradient = linear_gradient(
        90.,
        linear_color_stop(colors.glow(at - 2.), 0.),
        linear_color_stop(colors.glow(at), 1.),
    );
    window.paint_quad(fill(bounds, gradient).corner_radii(bounds.size.height / 2.));
    let heat = (at - 1.) / (Effort::Ultracode.stop() - 1.);
    for index in 0..STRANDS {
        let strand = Strand { index, heat, time };
        let shown = (at - index as f32).clamp(0., 1.);
        if shown > 0. {
            strand.paint(
                bounds,
                theme::with_alpha(rgb(colors.spark), strand.strength() * shown),
                window,
            );
        }
    }
}

struct Strand {
    index: usize,
    heat: f32,
    time: f32,
}

impl Strand {
    fn is_bold(&self) -> bool {
        self.index % 2 == 1
    }

    fn strength(&self) -> f32 {
        0.1 + 0.42 * self.heat * if self.is_bold() { 1. } else { 0.6 }
    }

    fn sway(&self, x: f32, width: f32) -> f32 {
        let phase = self.index as f32;
        let wave = (x * 0.024 * (1. + phase * 0.13) - self.time * (0.5 + self.heat * 1.6)
            + phase * 1.9)
            .sin();
        let swell = (x * 0.009 + phase + self.time * 0.3).cos();
        let inside_the_round_ends = (x.min(width - x) / (METER_HEIGHT / 2.)).clamp(0., 1.);
        STRAND_SWING * wave * swell * inside_the_round_ends
    }

    fn paint(&self, bounds: Bounds<Pixels>, color: Rgba, window: &mut Window) {
        let width = f32::from(bounds.size.width);
        let middle = point(bounds.origin.x, bounds.center().y);
        let mut line = PathBuilder::stroke(px(if self.is_bold() { 1.3 } else { 0.8 }));
        line.move_to(middle);
        for step in 1..=(width / STRAND_STEP) as usize {
            let x = step as f32 * STRAND_STEP;
            line.line_to(middle + point(px(x), px(self.sway(x, width))));
        }
        if let Ok(line) = line.build() {
            window.paint_path(line, color);
        }
    }
}

pub(crate) fn paint_levels(bounds: Bounds<Pixels>, colors: &Colors, window: &mut Window) {
    const GUTTER: f32 = 3.;
    let levels = &Effort::ALL[..5];
    let step = f32::from(bounds.size.width) / levels.len() as f32;
    for (index, &effort) in levels.iter().enumerate() {
        let pill = Bounds::new(
            point(
                bounds.origin.x + px(step * index as f32 + GUTTER),
                bounds.center().y - px(METER_HEIGHT / 2.),
            ),
            size(px(step - GUTTER * 2.), px(METER_HEIGHT)),
        );
        paint_glow(pill, colors, effort.stop(), 0., window);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::provider::Provider;

    #[test]
    fn each_level_sits_one_even_step_past_the_one_before() {
        for levels in [CLAUDE_ULTRA, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH] {
            let stops: Vec<f32> = levels.iter().copied().map(Effort::stop).collect();
            assert!(stops.windows(2).all(|pair| pair[1] - pair[0] == 1.));
            for &level in levels {
                assert_eq!(nearest(levels, level.stop()), level);
            }
        }
    }

    #[test]
    fn each_model_clamps_effort_to_its_own_highest_level() {
        for provider in Provider::ALL {
            for &model in provider.models() {
                let top = model.efforts.last().copied();
                assert_eq!(
                    Effort::Ultracode.within(model),
                    top.unwrap_or(Effort::Ultracode),
                    "{}",
                    model.name
                );
            }
        }
        let grok = Provider::GrokBuild.default_model();
        assert_eq!(Effort::Low.within(grok), Effort::Low);
    }

    #[test]
    fn the_pointer_maps_to_a_stop_within_the_offered_levels() {
        let meter = Bounds::new(point(px(100.), px(0.)), size(px(232.), px(METER_HEIGHT)));
        let five = &Effort::ALL[..5];
        assert_eq!(at_x(meter, px(0.), five), 1., "past the start is Low");
        assert_eq!(at_x(meter, px(1000.), five), Effort::Max.stop());
        assert_eq!(
            at_x(meter, px(1000.), &Effort::ALL),
            Effort::Ultracode.stop()
        );
        assert_eq!(
            nearest(five, at_x(meter, px(226.), five)),
            Effort::High,
            "the middle is High"
        );
    }

    #[test]
    fn the_colors_run_through_the_levels_and_hold_from_extra_high() {
        let colors = Colors::default();
        let same = |a: Rgba, b: u32| {
            let b = rgb(b);
            [a.r - b.r, a.g - b.g, a.b - b.b]
                .iter()
                .all(|gap| gap.abs() < 1e-4)
        };
        assert!(same(colors.tone(0.), colors.levels[0]));
        assert!(same(colors.tone(3.), colors.levels[3]));
        assert!(same(colors.tone(4.), colors.levels[3]));
        assert!(
            !same(colors.tone(1.5), colors.levels[1]),
            "between levels it blends"
        );
    }

    #[test]
    fn the_presets_have_distinct_names_and_colors() {
        let mut names: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        names.dedup();
        assert_eq!(names.len(), PRESETS.len());
        for (index, preset) in PRESETS.iter().enumerate() {
            assert_eq!(preset.colors.preset(), Some(PRESETS[index].name));
        }
        assert_eq!(Colors::default().preset(), Some("Editor accents"));
    }

    #[test]
    fn the_fill_follows_the_pointer_and_glides_to_the_level_on_release() {
        let mut thumb = Thumb::new(Effort::High);
        thumb.hold(2.6);
        assert_eq!(thumb.held(), Some(2.6));
        assert_eq!(thumb.at(Instant::now()), 2.6);
        thumb.glide_to(Effort::High);
        assert_eq!(thumb.held(), None);
        assert!(thumb.at(Instant::now()) < Effort::High.stop());
        let landed = Instant::now() + Duration::from_secs(1);
        assert_eq!(thumb.at(landed), Effort::High.stop());
    }

    #[test]
    fn the_fill_grows_with_each_level_and_only_the_last_one_fills_the_pill() {
        for levels in [CLAUDE_ULTRA, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH] {
            let widths: Vec<f32> = levels
                .iter()
                .map(|level| fill_width(level.stop(), span(levels), 380.))
                .collect();
            assert!(
                widths.windows(2).all(|pair| pair[0] < pair[1]),
                "{widths:?}"
            );
            assert!(widths[0] >= METER_HEIGHT, "{widths:?}");
            assert!((widths[widths.len() - 1] - 380.).abs() < 0.01, "{widths:?}");
        }
    }

    #[test]
    fn the_levels_past_extra_high_keep_getting_warmer() {
        let colors = Colors::default();
        let warmth = |effort: Effort| {
            let color = colors.glow(effort.stop());
            color.r - color.b
        };
        let past = [
            Effort::ExtraHigh,
            Effort::Max,
            Effort::Ultrathink,
            Effort::Ultracode,
        ];
        assert!(
            past.windows(2)
                .all(|pair| warmth(pair[0]) < warmth(pair[1]))
        );
    }

    #[test]
    fn the_lines_stay_inside_the_pill() {
        for index in 0..STRANDS {
            let strand = Strand {
                index,
                heat: 1.,
                time: 3.7,
            };
            assert_eq!(strand.sway(0., 200.), 0.);
            assert_eq!(strand.sway(200., 200.), 0.);
            assert!((0..200).all(|x| strand.sway(x as f32, 200.).abs() < METER_HEIGHT / 2.));
        }
    }

    #[test]
    fn the_last_level_reaches_the_end_of_the_track() {
        let meter = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(METER_HEIGHT)));
        assert_eq!(
            at_x(meter, px(300. - STOP_INSET), &Effort::ALL),
            Effort::Ultracode.stop()
        );
        assert_eq!(
            at_x(meter, px(STOP_INSET), &Effort::ALL),
            Effort::Low.stop()
        );
    }

    #[test]
    fn a_typed_color_needs_six_hex_digits() {
        assert_eq!(parse_hex("#61AFEF"), Some(0x61AFEF));
        assert_eq!(parse_hex(" c678dd "), Some(0xC678DD));
        assert_eq!(parse_hex("#61AFE"), None);
        assert_eq!(parse_hex("#61AFEG"), None);
        assert_eq!(parse_hex("+61AFEF"), None);
    }

    #[test]
    fn at_x_guards_zero_width_and_single_level_against_nan() {
        let collapsed = Bounds::new(point(px(0.), px(0.)), size(px(0.), px(METER_HEIGHT)));
        assert_eq!(at_x(collapsed, px(50.), &Effort::ALL), 1.);
        let wide = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(METER_HEIGHT)));
        assert_eq!(at_x(wide, px(100.), &[Effort::Low]), 1.);
        assert_eq!(at_x(wide, px(100.), &[]), 1.);
    }
}

#[cfg(test)]
mod math {
    use std::sync::LazyLock;

    use super::Effort;

    const DRIFT: f32 = 2.2;
    const WIDEST_GAP: usize = 34;

    const POOLS: [&[&str]; 7] = [
        &["dx"],
        &["∂f", "λ", "dx"],
        &["∫f dx", "Av=λv", "∂f"],
        &["∂f/∂x", "∑λ", "[::]", "∫f dx"],
        &["∇·F", "det A", "∫∫f", "[::]", "Av=λv"],
        &["∇×F", "∑∞", "Av=λv", "∫∫f dx", "[::]"],
        &["∇·F", "∫∫f dx", "[::][::]", "∂f/∂x", "Av=λv", "∑∞"],
    ];

    static TAPES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
        POOLS
            .iter()
            .enumerate()
            .map(|(level, pool)| tape(pool, WIDEST_GAP - 3 * level))
            .collect()
    });

    fn tier(effort: Effort) -> usize {
        match effort {
            Effort::Low => 0,
            Effort::Medium => 1,
            Effort::High => 2,
            Effort::ExtraHigh => 3,
            Effort::Max => 4,
            Effort::Ultra | Effort::Ultrathink => 5,
            Effort::Ultracode => 6,
        }
    }

    pub(super) fn etched(effort: Effort, column: usize, row: usize, time: f32) -> bool {
        let tape = &TAPES[tier(effort)];
        let at = (column + (time * DRIFT) as usize) % tape.len();
        row < 8 && tape[at] & (1 << row) != 0
    }

    fn tape(pool: &[&str], gap: usize) -> Vec<u8> {
        let mut columns = Vec::new();
        for expression in pool {
            for symbol in expression.chars() {
                columns.extend(glyph(symbol).map_or(vec![0], |rows| strokes(&rows)));
                columns.push(0);
            }
            columns.extend(std::iter::repeat_n(0, gap));
        }
        columns
    }

    fn strokes(rows: &[&str; 5]) -> Vec<u8> {
        (0..rows[0].len())
            .map(|column| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, line)| line.as_bytes()[column] == b'#')
                    .fold(0, |mask, (row, _)| mask | 1 << row)
            })
            .collect()
    }

    fn glyph(symbol: char) -> Option<[&'static str; 5]> {
        Some(match symbol {
            '∫' => ["..#", ".#.", ".#.", ".#.", "#.."],
            '∂' => [".##.", "...#", ".###", "#..#", ".##."],
            '∑' => ["####", "#...", ".#..", "#...", "####"],
            '∇' => ["#####", "#...#", ".#.#.", ".#.#.", "..#.."],
            'λ' => ["#...", ".#..", ".##.", "#..#", "#..#"],
            '∞' => [".....", ".#.#.", "#.#.#", ".#.#.", "....."],
            '[' => ["##", "#.", "#.", "#.", "##"],
            ']' => ["##", ".#", ".#", ".#", "##"],
            ':' => [".", "#", ".", "#", "."],
            'd' => ["..#", "..#", ".##", "#.#", ".##"],
            'x' => ["...", "#.#", ".#.", "#.#", "..."],
            'f' => [".##", "#..", "###", "#..", "#.."],
            '=' => ["...", "###", "...", "###", "..."],
            'v' => ["...", "#.#", "#.#", ".#.", "..."],
            'A' => [".#.", "#.#", "###", "#.#", "#.#"],
            'F' => ["###", "#..", "##.", "#..", "#.."],
            'e' => [".#.", "#.#", "###", "#..", ".##"],
            't' => [".#.", "###", ".#.", ".#.", ".##"],
            '/' => ["..#", "..#", ".#.", "#..", "#.."],
            '·' => [".", ".", "#", ".", "."],
            '×' => ["...", "#.#", ".#.", "#.#", "..."],
            _ => return None,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn etched_share(effort: Effort) -> f32 {
            let tape = &TAPES[tier(effort)];
            tape.iter().filter(|&&column| column != 0).count() as f32 / tape.len() as f32
        }

        #[test]
        fn every_symbol_in_the_pools_has_a_glyph_five_rows_tall() {
            for symbol in POOLS
                .iter()
                .flat_map(|pool| pool.iter())
                .flat_map(|text| text.chars())
            {
                if symbol == ' ' {
                    continue;
                }
                let rows = glyph(symbol).unwrap_or_else(|| panic!("no glyph for {symbol}"));
                assert!(
                    rows.iter().all(|line| line.len() == rows[0].len()),
                    "{symbol}"
                );
            }
        }

        #[test]
        fn higher_effort_carries_more_math_through_the_fill() {
            let shares: Vec<f32> = Effort::ALL.into_iter().map(etched_share).collect();
            assert!(
                shares.windows(2).all(|pair| pair[0] <= pair[1]),
                "{shares:?}"
            );
            assert!(shares[0] < 0.2, "Low stays sparse: {}", shares[0]);
        }

        #[test]
        fn the_symbols_drift_along_the_fill_over_time() {
            let cut = |time: f32| -> Vec<bool> {
                (0..60)
                    .flat_map(|column| (0..5).map(move |row| (column, row)))
                    .map(|(column, row)| etched(Effort::Max, column, row, time))
                    .collect()
            };
            assert!(cut(0.).iter().any(|&gone| gone));
            assert_ne!(cut(0.), cut(1.));
            assert_eq!(cut(0.), cut(0.2), "it moves slowly, not every frame");
        }
    }
}
#[cfg(test)]
mod previous_meter {
    use super::*;
    use std::time::Duration;
    const BLOCK_WIDTH: f32 = 9.;
    const BAR_WIDTH: f32 = 3.;
    const GRIP_CHANGE: f32 = 0.14;
    const ULTRA_GAP: f32 = 0.4;
    pub(crate) const BAYER: [[u8; 4]; 4] =
        [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    fn inked(column: usize, row: usize, density: f32) -> bool {
        (f32::from(BAYER[row % 4][column % 4]) + 0.5) / 16. < density
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum GlideKind {
        Steady,
        Landing,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum ThumbState {
        Gliding { from: f32, to: f32, kind: GlideKind },
        Held(f32),
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Thumb {
        since: Instant,
        state: ThumbState,
    }

    impl Thumb {
        pub(crate) fn new(effort: Effort) -> Self {
            let stop = effort.stop();
            Self {
                since: Instant::now(),
                state: ThumbState::Gliding {
                    from: stop,
                    to: stop,
                    kind: GlideKind::Steady,
                },
            }
        }

        pub(crate) fn held(self) -> Option<f32> {
            match self.state {
                ThumbState::Held(at) => Some(at),
                ThumbState::Gliding { .. } => None,
            }
        }

        pub(crate) fn hold(&mut self, at: f32) {
            if !matches!(self.state, ThumbState::Held(_)) {
                self.since = Instant::now();
            }
            self.state = ThumbState::Held(at);
        }

        fn at(self, now: Instant) -> f32 {
            match self.state {
                ThumbState::Held(at) => at,
                ThumbState::Gliding { from, to, .. } => {
                    let done = (now.duration_since(self.since).as_secs_f32() / GLIDE).min(1.);
                    from + (to - from) * ease_out(done)
                }
            }
        }

        fn width(self, now: Instant) -> f32 {
            let done =
                ease_out((now.duration_since(self.since).as_secs_f32() / GRIP_CHANGE).min(1.));
            match self.state {
                ThumbState::Gliding {
                    kind: GlideKind::Steady,
                    ..
                } => BLOCK_WIDTH,
                ThumbState::Held(_) => BLOCK_WIDTH + (BAR_WIDTH - BLOCK_WIDTH) * done,
                ThumbState::Gliding {
                    kind: GlideKind::Landing,
                    ..
                } => BAR_WIDTH + (BLOCK_WIDTH - BAR_WIDTH) * done,
            }
        }

        pub(crate) fn glide_to(&mut self, effort: Effort) {
            let next = effort.stop();
            let kind = match self.state {
                ThumbState::Gliding { to, .. } if to == next => return,
                ThumbState::Gliding { .. } => GlideKind::Steady,
                ThumbState::Held(_) => GlideKind::Landing,
            };
            let now = Instant::now();
            *self = Self {
                since: now,
                state: ThumbState::Gliding {
                    from: self.at(now),
                    to: next,
                    kind,
                },
            };
        }
    }

    fn stop(level: Effort) -> f32 {
        match level {
            Effort::Low => 1.,
            Effort::Medium => 2.,
            Effort::High => 3.,
            Effort::ExtraHigh => 4.,
            Effort::Max => 5.,
            Effort::Ultra | Effort::Ultrathink => 6. + ULTRA_GAP,
            Effort::Ultracode => 7. + ULTRA_GAP,
        }
    }
    pub(crate) fn nearest(levels: &[Effort], at: f32) -> Effort {
        levels
            .iter()
            .copied()
            .min_by(|a, b| (stop(*a) - at).abs().total_cmp(&(stop(*b) - at).abs()))
            .unwrap_or_default()
    }

    fn dots_at(density: f32) -> usize {
        (0..4)
            .flat_map(|row| (0..4).map(move |column| (column, row)))
            .filter(|&(column, row)| inked(column, row, density))
            .count()
    }

    #[test]
    fn the_dither_inks_more_dots_as_the_density_grows() {
        assert_eq!(dots_at(0.), 0, "no density inks nothing");
        assert_eq!(dots_at(0.5), 8, "half inks half the dots");
        assert_eq!(dots_at(1.), 16, "full density is solid");
        assert!(
            (1..=16).all(|step| { dots_at(step as f32 / 16.) >= dots_at((step - 1) as f32 / 16.) })
        );
    }

    #[test]
    fn each_level_sits_further_along_with_a_gap_before_the_ultra_levels() {
        for levels in [CLAUDE_ULTRA, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH] {
            let stops: Vec<f32> = levels.iter().copied().map(stop).collect();
            assert!(stops.windows(2).all(|pair| pair[0] < pair[1]));
            for &level in levels {
                assert_eq!(nearest(levels, stop(level)), level);
            }
        }
        let step = stop(Effort::Max) - stop(Effort::ExtraHigh);
        assert!(stop(Effort::Ultra) - stop(Effort::Max) > step);
        assert!(stop(Effort::Ultrathink) - stop(Effort::Max) > step);
    }

    #[test]
    fn the_block_thins_to_a_bar_while_held_and_widens_back_when_it_lands() {
        let later = |thumb: Thumb| thumb.width(Instant::now() + Duration::from_secs(1));
        let mut thumb = Thumb::new(Effort::High);
        assert_eq!(thumb.width(Instant::now()), BLOCK_WIDTH);
        thumb.hold(2.6);
        assert_eq!(thumb.held(), Some(2.6));
        assert_eq!(later(thumb), BAR_WIDTH);
        thumb.glide_to(Effort::High);
        assert_eq!(thumb.held(), None);
        assert!(thumb.width(Instant::now()) < BLOCK_WIDTH);
        assert_eq!(later(thumb), BLOCK_WIDTH);
    }
}
