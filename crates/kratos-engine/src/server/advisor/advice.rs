use std::collections::HashSet;

use kratos_protocol::AdviceWeight;

pub(super) fn how_to_answer(max_notes: u8) -> String {
    let lines = if max_notes == 1 { "line" } else { "lines" };
    format!(
        "Answer with one line for each thing you have to say, and \
nothing else. Use one of these, exactly like this:\n\
NOTE | something small worth doing better\n\
CONCERN | the work goes the wrong way or misses something that matters\n\
STOP | going on does harm, or clearly goes against what the user said\n\
At most {max_notes} {lines}. If the work is on track, answer with this line alone:\n\
ON TRACK"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Advice {
    pub(super) weight: AdviceWeight,
    pub(super) text: String,
}

pub(super) fn read_advice(answer: &str, max_notes: u8) -> Vec<Advice> {
    answer
        .lines()
        .filter_map(advice_in)
        .take(usize::from(max_notes.clamp(1, 5)))
        .collect()
}

fn advice_in(line: &str) -> Option<Advice> {
    let (mark, text) = line.split_once('|')?;
    let weight = match mark.trim_matches(|c: char| !c.is_alphabetic()) {
        "NOTE" => AdviceWeight::Note,
        "CONCERN" => AdviceWeight::Concern,
        "STOP" => AdviceWeight::Stop,
        _ => return None,
    };
    let text = text.trim().trim_end_matches("**").to_owned();
    (!text.is_empty()).then_some(Advice { weight, text })
}

#[derive(Default)]
pub(super) struct AlreadySaid(HashSet<String>);

impl AlreadySaid {
    pub(super) fn only_new(&self, mut advice: Vec<Advice>) -> Vec<Advice> {
        let mut in_this_answer = HashSet::new();
        advice.retain(|advice| {
            let text = advice.text.to_lowercase();
            !self.0.contains(&text) && in_this_answer.insert(text)
        });
        advice
    }

    pub(super) fn remember(&mut self, advice: &[Advice]) {
        self.0
            .extend(advice.iter().map(|advice| advice.text.to_lowercase()));
    }
}

pub(super) fn heaviest(advice: &[Advice]) -> Option<AdviceWeight> {
    advice.iter().map(|advice| advice.weight).max()
}

pub(super) fn as_message(advice: &[Advice]) -> String {
    let texts: Vec<&str> = advice.iter().map(|advice| advice.text.as_str()).collect();
    texts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_marked_lines_are_advice() {
        let answer = "Let me look.\nNOTE | Reuse `width`\n- CONCERN | The user asked for two\n\
            **STOP | This deletes their data**\nON TRACK\nMAYBE | no";
        let read: Vec<(AdviceWeight, String)> = read_advice(answer, 4)
            .into_iter()
            .map(|advice| (advice.weight, advice.text))
            .collect();
        assert_eq!(
            read,
            [
                (AdviceWeight::Note, "Reuse `width`".to_owned()),
                (AdviceWeight::Concern, "The user asked for two".to_owned()),
                (AdviceWeight::Stop, "This deletes their data".to_owned()),
            ]
        );
        assert!(read_advice("ON TRACK", 4).is_empty());
    }

    #[test]
    fn it_says_no_more_than_the_user_allows() {
        let answer = "NOTE | one\nNOTE | two\nSTOP | three\nNOTE | four\nNOTE | five\nNOTE | six";
        for (max_notes, read) in [(1, 1), (2, 2), (5, 5)] {
            assert_eq!(read_advice(answer, max_notes).len(), read);
        }
        assert!(how_to_answer(1).contains("At most 1 line."));
        assert!(how_to_answer(2).contains("At most 2 lines."));
    }

    #[test]
    fn the_same_advice_is_said_once() {
        let mut said = AlreadySaid::default();
        let first = said.only_new(read_advice("NOTE | Reuse it\nNOTE | reuse it", 4));
        assert_eq!(first.len(), 1);
        assert_eq!(said.only_new(read_advice("NOTE | Reuse it", 4)).len(), 1);
        said.remember(&first);
        assert!(
            said.only_new(read_advice("CONCERN | reuse it", 4))
                .is_empty()
        );
    }
}
