use std::{ops::Range, time::Instant};

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

const CALM: f32 = 90.;
const FASTEST: f32 = 1_500.;
const RAMP: f32 = 0.25;
const LONGEST_WORD: usize = 24;
const LONGEST_FRAME: f32 = 0.05;
const EASE_IN: f32 = 0.42;
const MOST_FRESH: usize = 20;
const APART: f32 = EASE_IN / (MOST_FRESH - 1) as f32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reveal(Option<Pen>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pen {
    at: Instant,
    ramp: f32,
    credit: f32,
    written: usize,
    end: usize,
    tail: Tail,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fresh {
    end: u32,
    age: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tail {
    from: usize,
    count: usize,
    fresh: [Fresh; MOST_FRESH],
}

impl Tail {
    fn after(from: usize) -> Self {
        Self {
            from,
            ..Self::default()
        }
    }

    fn words(&self) -> &[Fresh] {
        &self.fresh[..self.count]
    }

    fn aged(mut self, by: f32) -> Self {
        for fresh in &mut self.fresh[..self.count] {
            fresh.age += by;
        }
        let settled = self.words().partition_point(|fresh| fresh.age >= EASE_IN);
        if settled > 0 {
            self.from = self.fresh[settled - 1].end as usize;
            self.fresh.copy_within(settled..self.count, 0);
            self.count -= settled;
        }
        self
    }

    fn grown(mut self, end: usize) -> Self {
        let last = self.words().last().copied();
        if end <= last.map_or(self.from, |last| last.end as usize) {
            return self;
        }
        let end = end as u32;
        match last {
            Some(last) if last.age < APART || self.count == MOST_FRESH => {
                self.fresh[self.count - 1].end = end;
            }
            Some(_) | None => {
                self.fresh[self.count] = Fresh { end, age: 0. };
                self.count += 1;
            }
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fading {
    from: usize,
    words: Vec<(usize, f32)>,
}

impl Fading {
    fn of(tail: &Tail) -> Option<Self> {
        let shown = |fresh: &Fresh| (fresh.end as usize, eased(fresh.age / EASE_IN));
        (tail.count > 0).then(|| Self {
            from: tail.from,
            words: tail.words().iter().map(shown).collect(),
        })
    }

    #[cfg(test)]
    pub(crate) fn sample(from: usize, words: &[(usize, f32)]) -> Self {
        Self {
            from,
            words: words.to_vec(),
        }
    }

    pub(crate) fn from(&self) -> usize {
        self.from
    }

    pub(crate) fn words(&self) -> impl Iterator<Item = (Range<usize>, f32)> {
        let starts = std::iter::once(self.from).chain(self.words.iter().map(|(end, _)| *end));
        starts
            .zip(&self.words)
            .map(|(start, &(end, shown))| (start..end, shown))
    }
}

fn eased(share: f32) -> f32 {
    1. - (1. - share.clamp(0., 1.)).powi(3)
}

impl Pen {
    fn starting(end: usize, at: Instant) -> Self {
        Self {
            at,
            ramp: 0.,
            credit: 0.,
            written: end,
            end,
            tail: Tail::after(end),
        }
    }

    fn starting_again(self, end: usize, at: Instant) -> Self {
        let tail = if end == 0 { Tail::default() } else { self.tail };
        Self {
            tail,
            ..Self::starting(end, at)
        }
    }

    fn is_done(&self, length: usize) -> bool {
        self.end >= length && self.tail.count == 0
    }

    fn moved(self, text: &str, now: Instant) -> Self {
        let passed = now.saturating_duration_since(self.at).as_secs_f32();
        let tail = self.tail.aged(passed);
        let passed = passed.min(LONGEST_FRAME);
        let ramp = 1. - (1. - self.ramp) * (-passed / RAMP).exp();
        let start = text.floor_char_boundary(self.written);
        let rest = &text[start..];
        let backlog = rest.chars().take(FASTEST as usize).count() as f32;
        let catch_up = backlog * ramp * (1. - (7_f32 / 8.).powf(passed * 30.));
        let floor = CALM * (0.5 + 0.5 * ramp) * passed;
        let credit = self.credit + catch_up.clamp(floor, FASTEST * passed);
        let written = rest
            .char_indices()
            .nth(credit as usize)
            .map_or(text.len(), |(i, _)| start + i);
        let cut = whole_words(text, written);
        let end = settle(text, cut).max(text.floor_char_boundary(self.end));
        Self {
            at: now,
            ramp,
            credit: credit.fract(),
            written: written.max(end),
            end,
            tail: tail.grown(end),
        }
    }
}

fn whole_words(text: &str, written: usize) -> usize {
    let end = text.floor_char_boundary(written);
    if end == text.len() {
        return end;
    }
    let word = text[..end].rfind(char::is_whitespace).unwrap_or(0);
    if end - word <= LONGEST_WORD {
        word
    } else {
        end
    }
}

fn settle(text: &str, cut: usize) -> usize {
    let start = text[..cut].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..cut].trim();
    if matches!(line, "-" | "*") || (!line.is_empty() && line.bytes().all(|b| b == b'`')) {
        return start;
    }
    if line.starts_with('|')
        && let Some(end) = table_end(&text[start..])
    {
        return start + end;
    }
    if cut == text.len() || cut == 0 {
        return cut;
    }
    let from = text[..cut].rfind("\n\n").map_or(0, |i| i + 2);
    from + inline_end(&text[from..], cut - from)
}

fn table_end(text: &str) -> Option<usize> {
    let (row, rest) = text.split_once('\n')?;
    if !row.trim_end().ends_with('|') {
        return None;
    }
    let end = row.len() + 1;
    let next = rest.split_inclusive('\n').next().unwrap_or_default();
    let cells = next.trim();
    let delimiter = cells.starts_with('|')
        && cells.ends_with('|')
        && cells.contains('-')
        && cells
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'));
    Some(if delimiter { end + next.len() } else { end })
}

fn inline_end(text: &str, cut: usize) -> usize {
    let before = &text[..cut];
    if !before.contains("](") && !before.contains('$') && !before.contains(r"\(") {
        return cut;
    }
    let end = text[cut..].find("\n\n").map_or(text.len(), |i| cut + i);
    let text = &text[..end];
    span_end(text, cut).unwrap_or(cut)
}

fn span_end(text: &str, cut: usize) -> Option<usize> {
    let events = Parser::new_ext(text, Options::ENABLE_MATH).into_offset_iter();
    for (event, span) in events {
        if span.start >= cut || span.end <= cut {
            continue;
        }
        match event {
            Event::Start(
                Tag::Link {
                    link_type: LinkType::Inline,
                    ..
                }
                | Tag::Image {
                    link_type: LinkType::Inline,
                    ..
                },
            ) if text[span.start..cut].contains("](") => return Some(span.end),
            Event::InlineMath(_) | Event::DisplayMath(_) => return Some(span.end),
            Event::Code(_) | Event::Start(Tag::CodeBlock(_)) => return None,
            _ => {}
        }
    }
    parenthesized_math(text, cut)
}

fn parenthesized_math(text: &str, cut: usize) -> Option<usize> {
    let open = text[..cut].rfind(r"\(")?;
    if text[..open].ends_with('\\') {
        return None;
    }
    let body = open + 2;
    let end = body + text[body..].find(r"\)")? + 2;
    (cut < end).then_some(end)
}

impl Reveal {
    pub(crate) fn words_arrived(self, before: usize, now: Instant) -> Self {
        let pen = match self.0 {
            Some(pen) if pen.end < before => return self,
            Some(pen) => pen.starting_again(before, now),
            None => Pen::starting(before, now),
        };
        Self(Some(pen))
    }

    pub(crate) fn moved(self, text: &str, now: Instant) -> Self {
        let moved = self.0.map(|pen| pen.moved(text, now));
        Self(moved.filter(|pen| !pen.is_done(text.len())))
    }

    pub(crate) fn is_moving(self, length: usize) -> bool {
        self.0
            .is_some_and(|pen| pen.written < length || pen.tail.count > 0)
    }

    pub(crate) fn is_before_first_word(self) -> bool {
        self.0.is_some_and(|pen| pen.end == 0)
    }

    pub(crate) fn fading(self) -> Option<Fading> {
        Fading::of(&self.0?.tail)
    }

    pub(crate) fn end_in(self, text: &str) -> usize {
        self.0
            .map_or(text.len(), |pen| text.floor_char_boundary(pen.end))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    fn written(text: &str, frames: usize) -> Vec<usize> {
        let start = Instant::now();
        let mut reveal = Reveal::default().words_arrived(0, start);
        (1..=frames as u32)
            .map(|frame| {
                reveal = reveal.moved(text, start + FRAME * frame);
                reveal.end_in(text)
            })
            .collect()
    }

    #[test]
    fn links_and_images_finish_the_destination_but_literals_do_not() {
        for prefix in ["[read]", "![picture]"] {
            let text = format!("{prefix}(https://example.org/a_(b)) more");
            let cut = text.find("example").unwrap();
            assert_eq!(&text[settle(&text, cut)..], " more");
        }
        for text in [
            r"\[read](example.org)",
            "`[read](example.org)`",
            "[read](example.org",
        ] {
            let cut = text.find(".org").unwrap();
            assert_eq!(settle(text, cut), cut);
        }
    }

    #[test]
    fn math_is_revealed_together_but_prices_are_plain_text() {
        for text in [
            "a $x + y$ more",
            "a $$x + y$$ more",
            "a $$\nx + y\n$$ more",
            r"a \(x + y\) more",
        ] {
            let cut = text.find('+').unwrap();
            assert_eq!(&text[settle(text, cut)..], " more", "{text}");
        }
        for text in ["pay $5", "pay $5 or $10", "`$x + y$`", r"\$x + y$"] {
            let cut = text.find('$').unwrap() + 1;
            assert_eq!(settle(text, cut), cut);
        }
    }

    #[test]
    fn opening_and_closing_ticks_and_empty_bullets_wait_for_content() {
        for marker in ["`", "``", "```", "  -", "- ", "*", "* "] {
            let text = format!("before\n{marker}");
            assert_eq!(settle(&text, text.len()), "before\n".len());
        }
        let text = "```rs\nwork\n```\nnext";
        let close = text.rfind("```").unwrap();
        assert_eq!(settle(text, close + 2), close);
        assert_eq!(settle(text, close + 4), close + 4);
        let text = "- first word";
        assert_eq!(settle(text, 7), 7);
    }

    #[test]
    fn a_held_marker_rests_until_the_next_chunk() {
        let start = Instant::now();
        let now = start + FRAME * 60;
        let reveal = Reveal::default().words_arrived(0, start).moved("- ", now);
        assert_eq!(reveal.end_in("- "), 0);
        assert!(!reveal.is_moving(2));
        let more = reveal.words_arrived(2, now).moved("- hi", now + FRAME * 3);
        assert_eq!(more.end_in("- hi"), 4);
    }

    #[test]
    fn a_table_header_brings_its_divider_and_rows_arrive_whole() {
        let text = "intro\n| a | b |\n| - | :-: |\n| c | d |\n| e | f |";
        for (at, rest) in [("a |", "| c"), ("c |", "| e")] {
            let cut = text.find(at).unwrap();
            assert!(text[settle(text, cut)..].starts_with(rest));
        }
        let cut = text.find("e |").unwrap();
        assert_eq!(settle(text, cut), cut);
    }

    #[test]
    fn a_typical_burst_catches_up_in_about_a_second() {
        let text = "short words ".repeat(20);
        let ends = written(&text, 80);
        assert!(ends[0] < 10);
        assert!(ends[30] > text.len() / 2);
        assert_eq!(ends.last(), Some(&text.len()));
    }

    #[test]
    fn a_big_burst_is_written_smoothly_and_never_dumped() {
        let text = "calm words ".repeat(400);
        let ends = written(&text, 600);
        let most = ends.windows(2).map(|pair| pair[1] - pair[0]).max();
        assert!(most.is_some_and(|most| most <= 40), "{most:?} in one frame");
        assert!(ends.is_sorted());
        assert_eq!(ends.last(), Some(&text.len()), "it catches up");
    }

    #[test]
    fn only_whole_words_are_shown_until_the_end() {
        let text = "Reading the panes of the café";
        for end in written(text, 120) {
            let is_whole = end == text.len() || text[end..].starts_with(' ');
            assert!(is_whole || end == 0, "{:?}", &text[..end]);
        }
    }

    #[test]
    fn a_word_without_an_end_and_wide_letters_still_appear() {
        let text = "語".repeat(200);
        let ends = written(&text, 300);
        assert!(ends[60] > 0 && ends[60] < text.len());
        assert_eq!(ends.last(), Some(&text.len()));
    }

    #[test]
    fn a_pause_in_the_stream_is_not_paid_back_in_one_frame() {
        let start = Instant::now();
        let first = "One. ";
        let reveal = (1..=60).fold(
            Reveal::default().words_arrived(0, start),
            |reveal, frame| reveal.moved(first, start + FRAME * frame),
        );
        assert_eq!(reveal.end_in(first), first.len());
        let more = format!("{first}{}", "two three ".repeat(100));
        let later = start + Duration::from_secs(60);
        let reveal = reveal
            .words_arrived(first.len(), later)
            .moved(&more, later + FRAME);
        assert!(reveal.end_in(&more) < first.len() + 20);
    }

    #[test]
    fn a_frame_that_took_too_long_does_not_dump_what_it_missed() {
        let text = "calm words ".repeat(400);
        let start = Instant::now();
        let reveal = (1..=60).fold(
            Reveal::default().words_arrived(0, start),
            |reveal, frame| reveal.moved(&text, start + FRAME * frame),
        );
        let before = reveal.end_in(&text);
        let after = reveal.moved(&text, start + Duration::from_secs(5));
        assert!(after.end_in(&text) - before <= 80);
    }

    #[test]
    fn words_shown_whole_are_never_taken_back() {
        let start = Instant::now();
        let reveal = Reveal::default().words_arrived(9, start);
        assert_eq!(reveal.moved("Reading t", start).end_in("Reading t"), 9);
        assert_eq!(
            reveal
                .moved("Reading the panes", start)
                .end_in("Reading the panes"),
            9
        );
    }

    fn faded(reveal: Reveal) -> Vec<(Range<usize>, f32)> {
        reveal
            .fading()
            .map(|fading| fading.words().collect())
            .unwrap_or_default()
    }

    #[test]
    fn new_words_ease_in_and_then_the_text_is_whole() {
        let text = "One two three four five six";
        let start = Instant::now();
        let mut reveal = Reveal::default().words_arrived(0, start);
        let mut before: Vec<(Range<usize>, f32)> = Vec::new();
        let mut caught_up = None;
        let mut whole = None;
        for frame in 1..=200 {
            reveal = reveal.moved(text, start + FRAME * frame);
            let now = faded(reveal);
            assert!(now.iter().all(|(_, shown)| (0. ..=1.).contains(shown)));
            assert!(now.is_sorted_by(|older, newer| older.1 >= newer.1));
            assert!(now.windows(2).all(|pair| pair[0].0.end == pair[1].0.start));
            for (word, shown) in &before {
                let later = now.iter().find(|(range, _)| range.end == word.end);
                assert!(later.is_none_or(|(_, later)| later > shown), "never dimmer");
            }
            if reveal.end_in(text) == text.len() {
                caught_up = caught_up.or(Some(frame));
            }
            if reveal == Reveal::default() {
                whole = whole.or(Some(frame));
            }
            before = now;
        }
        let (caught_up, whole) = (caught_up.expect("written"), whole.expect("it rests"));
        let took = FRAME.as_secs_f32() * (whole - caught_up) as f32;
        assert!((EASE_IN..EASE_IN + 0.05).contains(&took), "{took}s");
        assert!(!reveal.is_moving(text.len()));
    }

    #[test]
    fn words_that_arrive_while_others_ease_in_do_not_hurry_them() {
        let start = Instant::now();
        let first = "One. ";
        let mut reveal = Reveal::default().words_arrived(0, start);
        let mut now = start;
        while reveal.end_in(first) < first.len() {
            now += FRAME;
            reveal = reveal.moved(first, now);
        }
        let before = faded(reveal);
        assert!(!before.is_empty());
        let reveal = reveal.words_arrived(first.len(), now);
        assert_eq!(faded(reveal), before);
        let next_reply = reveal.words_arrived(0, now);
        assert_eq!(faded(next_reply), [], "a new reply starts afresh");
        assert!(next_reply.is_before_first_word());
    }

    #[test]
    fn a_fast_burst_never_has_more_fresh_words_than_it_keeps_track_of() {
        let text = "calm words ".repeat(900);
        let start = Instant::now();
        let mut reveal = Reveal::default().words_arrived(0, start);
        for frame in 1..=400 {
            reveal = reveal.moved(&text, start + Duration::from_millis(4) * frame);
            let fading = faded(reveal);
            assert!(fading.len() <= MOST_FRESH);
            let end = fading.last().map(|(range, _)| range.end);
            assert!(end.is_none_or(|end| end == reveal.end_in(&text)));
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        #[test]
        fn reveal_is_monotonic_valid_utf8_and_converges(
            chunks in proptest::collection::vec("\\PC{1,24}", 1..10),
            step_ms in proptest::collection::vec(1u64..80, 1..12),
        ) {
            let start = Instant::now();
            let mut now = start;
            let mut text = String::new();
            let mut reveal = Reveal::default();
            let mut last_end = 0usize;
            for (i, chunk) in chunks.iter().enumerate() {
                let before = text.len();
                text.push_str(chunk);
                reveal = reveal.words_arrived(before, now);
                let dt = Duration::from_millis(step_ms[i % step_ms.len()]);
                now += dt;
                reveal = reveal.moved(&text, now);
                let end = reveal.end_in(&text);
                proptest::prop_assert!(end >= last_end);
                proptest::prop_assert!(end <= text.len());
                proptest::prop_assert!(text.is_char_boundary(end));
                last_end = end;
            }
            for _ in 0..400 {
                now += Duration::from_millis(32);
                reveal = reveal.moved(&text, now);
                let end = reveal.end_in(&text);
                proptest::prop_assert!(end >= last_end);
                proptest::prop_assert!(text.is_char_boundary(end));
                last_end = end;
                if reveal == Reveal::default() {
                    break;
                }
            }
            proptest::prop_assert_eq!(reveal.end_in(&text), text.len());
        }
    }
}
