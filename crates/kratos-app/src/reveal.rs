use std::time::Instant;

const CALM: f32 = 70.;
const CATCH_UP: f32 = 1.1;
const FASTEST: f32 = 1_500.;
const RAMP: f32 = 0.25;
const LONGEST_WORD: usize = 24;
const LONGEST_FRAME: f32 = 0.05;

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
}

impl Pen {
    fn starting(end: usize, at: Instant) -> Self {
        Self {
            at,
            speed: 0.,
            written: end as f32,
            end,
        }
    }

    fn moved(self, text: &str, now: Instant) -> Self {
        let total = text.len() as f32;
        let passed = now.saturating_duration_since(self.at).as_secs_f32();
        let passed = passed.min(LONGEST_FRAME);
        let aim = (CALM + (total - self.written).max(0.) / CATCH_UP).min(FASTEST);
        let speed = self.speed + (aim - self.speed) * (1. - (-passed / RAMP).exp());
        let written = (self.written + speed * passed).min(total);
        Self {
            at: now,
            speed,
            written,
            end: whole_words(text, written as usize).max(text.floor_char_boundary(self.end)),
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
            Self::Writing(_) | Self::Whole => Self::Writing(Pen::starting(before, now)),
        }
    }

    pub(crate) fn moved(self, text: &str, now: Instant) -> Self {
        match self {
            Self::Whole => Self::Whole,
            Self::Writing(pen) => Self::Writing(pen.moved(text, now)),
        }
    }

    pub(crate) fn is_behind(self, length: usize) -> bool {
        match self {
            Self::Whole => false,
            Self::Writing(pen) => pen.end < length,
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
}
