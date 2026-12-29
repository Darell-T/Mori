use std::{ops::Range, time::Instant};

const CALM: f32 = 70.;
const CATCH_UP: f32 = 1.1;
const FASTEST: f32 = 1_500.;
const RAMP: f32 = 0.25;
const LONGEST_WORD: usize = 24;
const LONGEST_FRAME: f32 = 0.05;
const EASE_IN: f32 = 0.42;
const MOST_FRESH: usize = 16;
const APART: f32 = EASE_IN / (MOST_FRESH - 1) as f32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Reveal {
    #[default]
    Whole,
    Writing(Pen),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pen {
    at: Instant,
    speed: f32,
    written: f32,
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
            speed: 0.,
            written: end as f32,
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
        let total = text.len() as f32;
        let passed = now.saturating_duration_since(self.at).as_secs_f32();
        let tail = self.tail.aged(passed);
        let passed = passed.min(LONGEST_FRAME);
        let aim = (CALM + (total - self.written).max(0.) / CATCH_UP).min(FASTEST);
        let speed = self.speed + (aim - self.speed) * (1. - (-passed / RAMP).exp());
        let written = (self.written + speed * passed).min(total);
        let end = whole_words(text, written as usize).max(text.floor_char_boundary(self.end));
        Self {
            at: now,
            speed,
            written,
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

impl Reveal {
    pub(crate) fn words_arrived(self, before: usize, now: Instant) -> Self {
        match self {
            Self::Writing(pen) if pen.end < before => self,
            Self::Writing(pen) => Self::Writing(pen.starting_again(before, now)),
            Self::Whole => Self::Writing(Pen::starting(before, now)),
        }
    }

    pub(crate) fn moved(self, text: &str, now: Instant) -> Self {
        match self {
            Self::Whole => Self::Whole,
            Self::Writing(pen) => {
                let pen = pen.moved(text, now);
                if pen.is_done(text.len()) {
                    Self::Whole
                } else {
                    Self::Writing(pen)
                }
            }
        }
    }

    pub(crate) fn is_moving(self, length: usize) -> bool {
        match self {
            Self::Whole => false,
            Self::Writing(pen) => !pen.is_done(length),
        }
    }

    pub(crate) fn is_before_first_word(self) -> bool {
        matches!(self, Self::Writing(pen) if pen.end == 0)
    }

    pub(crate) fn since_first_word(self) -> Option<f32> {
        match self {
            Self::Writing(pen) if pen.tail.from == 0 => {
                pen.tail.words().first().map(|first| first.age)
            }
            Self::Writing(_) | Self::Whole => None,
        }
    }

    pub(crate) fn fading(self) -> Option<Fading> {
        match self {
            Self::Whole => None,
            Self::Writing(pen) => Fading::of(&pen.tail),
        }
    }

    pub(crate) fn end_in(self, text: &str) -> usize {
        match self {
            Self::Whole => text.len(),
            Self::Writing(pen) => text.floor_char_boundary(pen.end),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    fn written(text: &str, frames: usize) -> Vec<usize> {
        let start = Instant::now();
        let mut reveal = Reveal::Whole.words_arrived(0, start);
        (1..=frames as u32)
            .map(|frame| {
                reveal = reveal.moved(text, start + FRAME * frame);
                reveal.end_in(text)
            })
            .collect()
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
        let reveal = (1..=60).fold(Reveal::Whole.words_arrived(0, start), |reveal, frame| {
            reveal.moved(first, start + FRAME * frame)
        });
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
        let reveal = (1..=60).fold(Reveal::Whole.words_arrived(0, start), |reveal, frame| {
            reveal.moved(&text, start + FRAME * frame)
        });
        let before = reveal.end_in(&text);
        let after = reveal.moved(&text, start + Duration::from_secs(5));
        assert!(after.end_in(&text) - before <= 80);
    }

    #[test]
    fn words_shown_whole_are_never_taken_back() {
        let start = Instant::now();
        let reveal = Reveal::Whole.words_arrived(9, start);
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
        let mut reveal = Reveal::Whole.words_arrived(0, start);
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
            if reveal == Reveal::Whole {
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
        let mut reveal = Reveal::Whole.words_arrived(0, start);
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
        let mut reveal = Reveal::Whole.words_arrived(0, start);
        for frame in 1..=400 {
            reveal = reveal.moved(&text, start + Duration::from_millis(4) * frame);
            let fading = faded(reveal);
            assert!(fading.len() <= MOST_FRESH);
            let end = fading.last().map(|(range, _)| range.end);
            assert!(end.is_none_or(|end| end == reveal.end_in(&text)));
        }
    }
}
