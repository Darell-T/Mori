use std::collections::BTreeMap;

use gpui::SharedString;
use kratos_protocol::{AskedIn, QuestionItem};

const RECOMMENDED: &str = "(Recommended)";
const LEFT_TO_THE_AGENT: &str = "No preference. You decide.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Unanswered,
    Option(usize),
    Own(SharedString),
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SheetPlace {
    AtComposer,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Advance {
    NextQuestion,
    Finished,
    NeedsAnswer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) item: QuestionItem,
    pub(crate) answer: DecidedAnswer,
}

impl Decision {
    #[expect(dead_code, reason = "plan tab shows decision topics next")]
    pub(crate) fn topic(&self) -> SharedString {
        let words = if self.item.header.trim().is_empty() {
            &self.item.question
        } else {
            &self.item.header
        };
        words.clone().into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DecidedAnswer {
    Given(SharedString),
    Skipped,
    Secret,
    NotKept,
}

impl DecidedAnswer {
    pub(crate) fn label(&self) -> SharedString {
        match self {
            Self::Given(answer) => answer.clone(),
            Self::Skipped => "Skipped".into(),
            Self::Secret => "Hidden".into(),
            Self::NotKept => "Answered".into(),
        }
    }
}

pub(crate) struct OptionLabel<'a> {
    pub(crate) text: &'a str,
    pub(crate) recommended: bool,
}

pub(crate) fn option_label(label: &str) -> OptionLabel<'_> {
    match label.trim_end().strip_suffix(RECOMMENDED) {
        Some(text) => OptionLabel {
            text: text.trim_end(),
            recommended: true,
        },
        None => OptionLabel {
            text: label,
            recommended: false,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnsweredBy {
    Request,
    Message,
}

impl From<&AskedIn> for AnsweredBy {
    fn from(asked_in: &AskedIn) -> Self {
        match asked_in {
            AskedIn::Request => Self::Request,
            AskedIn::Reply { .. } => Self::Message,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AnswerSheet {
    items: Vec<QuestionItem>,
    choices: Vec<Choice>,
    at: usize,
    answered: AnsweredBy,
    pub(crate) place: SheetPlace,
}

impl AnswerSheet {
    pub(crate) fn new(items: Vec<QuestionItem>) -> Self {
        let choices = items.iter().map(starting_choice).collect();
        Self {
            items,
            choices,
            at: 0,
            answered: AnsweredBy::Request,
            place: SheetPlace::AtComposer,
        }
    }

    pub(crate) fn answered_by(self, answered: AnsweredBy) -> Self {
        Self { answered, ..self }
    }

    pub(crate) fn is_answered_by_message(&self) -> bool {
        self.answered == AnsweredBy::Message
    }

    pub(crate) fn skip_all(&mut self) {
        self.choices = vec![Choice::Skipped; self.items.len()];
    }

    pub(crate) fn is_untouched(&self) -> bool {
        self.at == 0
            && self
                .answered()
                .all(|(item, choice)| *choice == starting_choice(item))
    }

    pub(crate) fn is_all_skipped(&self) -> bool {
        self.choices.iter().all(|choice| *choice == Choice::Skipped)
    }

    #[expect(dead_code, reason = "plan tab reopens decisions next")]
    pub(crate) fn reopen(decision: &Decision) -> Self {
        let mut sheet = Self::new(vec![decision.item.clone()]);
        if let DecidedAnswer::Given(answer) = &decision.answer {
            let picked = decision
                .item
                .options
                .iter()
                .position(|option| option_label(&option.label).text == answer.as_ref());
            sheet.choose(picked.map_or_else(|| Choice::Own(answer.clone()), Choice::Option));
        }
        sheet
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn at(&self) -> usize {
        self.at
    }

    pub(crate) fn item(&self) -> Option<&QuestionItem> {
        self.items.get(self.at)
    }

    pub(crate) fn choice(&self) -> &Choice {
        self.choices.get(self.at).unwrap_or(&Choice::Unanswered)
    }

    pub(crate) fn takes_own_answer(&self) -> bool {
        self.item()
            .is_some_and(|item| item.allows_other || item.options.is_empty())
    }

    pub(crate) fn asks_for_a_secret(&self) -> bool {
        self.takes_own_answer() && self.item().is_some_and(|item| item.secret)
    }

    pub(crate) fn is_answered_in_the_message_box(&self) -> bool {
        self.takes_own_answer() && !self.asks_for_a_secret()
    }

    pub(crate) fn own_answer(&self) -> SharedString {
        match self.choice() {
            Choice::Own(text) => text.clone(),
            Choice::Unanswered | Choice::Option(_) | Choice::Skipped => SharedString::default(),
        }
    }

    pub(crate) fn headline(&self) -> SharedString {
        self.item()
            .map(|item| item.question.clone().into())
            .unwrap_or_default()
    }

    pub(crate) fn pick(&mut self, option: usize) {
        if self.item().is_some_and(|item| option < item.options.len()) {
            self.choose(Choice::Option(option));
        }
    }

    pub(crate) fn write(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.choose(Choice::Own(text.to_owned().into()));
        } else if matches!(self.choice(), Choice::Own(_)) {
            let starting = self.item().map_or(Choice::Unanswered, starting_choice);
            self.choose(starting);
        }
    }

    pub(crate) fn advance(&mut self) -> Advance {
        if *self.choice() == Choice::Unanswered {
            return Advance::NeedsAnswer;
        }
        if self.at + 1 < self.items.len() {
            self.at += 1;
            Advance::NextQuestion
        } else {
            Advance::Finished
        }
    }

    pub(crate) fn skip(&mut self) -> Advance {
        self.choose(Choice::Skipped);
        self.advance()
    }

    pub(crate) fn back(&mut self) {
        self.at = self.at.saturating_sub(1);
    }

    pub(crate) fn answer_all_with(&mut self, text: &str) {
        self.choices = vec![Choice::Own(text.to_owned().into()); self.items.len()];
    }

    fn choose(&mut self, choice: Choice) {
        if let Some(current) = self.choices.get_mut(self.at) {
            *current = choice;
        }
    }

    fn answered(&self) -> impl Iterator<Item = (&QuestionItem, &Choice)> {
        self.items.iter().zip(&self.choices)
    }

    pub(crate) fn answers(&self) -> BTreeMap<String, Vec<String>> {
        self.answered()
            .filter(|(_, choice)| !(self.is_answered_by_message() && **choice == Choice::Skipped))
            .filter_map(|(item, choice)| Some((item.id.clone(), vec![sent_answer(item, choice)?])))
            .collect()
    }

    pub(crate) fn decisions(&self) -> Vec<Decision> {
        self.answered()
            .map(|(item, choice)| Decision {
                item: item.clone(),
                answer: decided(item, choice),
            })
            .collect()
    }

    pub(crate) fn decided_elsewhere(&self) -> Vec<Decision> {
        self.items
            .iter()
            .map(|item| Decision {
                item: item.clone(),
                answer: DecidedAnswer::NotKept,
            })
            .collect()
    }
}

fn starting_choice(item: &QuestionItem) -> Choice {
    item.options
        .iter()
        .position(|option| option_label(&option.label).recommended)
        .map_or(Choice::Unanswered, Choice::Option)
}

fn sent_answer(item: &QuestionItem, choice: &Choice) -> Option<String> {
    match choice {
        Choice::Option(option) => item.options.get(*option).map(|option| option.label.clone()),
        Choice::Own(text) => Some(text.trim().to_owned()),
        Choice::Skipped if !item.options.is_empty() => Some(LEFT_TO_THE_AGENT.to_owned()),
        Choice::Skipped | Choice::Unanswered => None,
    }
}

fn decided(item: &QuestionItem, choice: &Choice) -> DecidedAnswer {
    match choice {
        Choice::Skipped | Choice::Unanswered => DecidedAnswer::Skipped,
        Choice::Option(_) | Choice::Own(_) if item.secret => DecidedAnswer::Secret,
        Choice::Own(text) => DecidedAnswer::Given(text.clone()),
        Choice::Option(option) => item
            .options
            .get(*option)
            .map_or(DecidedAnswer::Skipped, |option| {
                DecidedAnswer::Given(option_label(&option.label).text.to_owned().into())
            }),
    }
}

#[cfg(test)]
pub(crate) fn sample_item(id: &str, question: &str, options: &[&str]) -> QuestionItem {
    QuestionItem {
        id: id.to_owned(),
        header: "Panel".to_owned(),
        question: question.to_owned(),
        options: options
            .iter()
            .map(|label| kratos_protocol::QuestionOption {
                label: (*label).to_owned(),
                description: format!("What {label} does."),
            })
            .collect(),
        allows_other: true,
        secret: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet() -> AnswerSheet {
        AnswerSheet::new(vec![
            sample_item(
                "pair",
                "Which pair?",
                &["Files", "Plan + Changes (Recommended)"],
            ),
            sample_item("close", "When you close?", &["Ask first", "Save"]),
        ])
    }

    #[test]
    fn the_recommended_choice_starts_picked_and_nothing_is_picked_without_one() {
        let mut sheet = sheet();
        assert_eq!(*sheet.choice(), Choice::Option(1));
        assert_eq!(sheet.advance(), Advance::NextQuestion);
        assert_eq!(*sheet.choice(), Choice::Unanswered);
        assert_eq!(sheet.advance(), Advance::NeedsAnswer);
        assert_eq!(sheet.at(), 1);
    }

    #[test]
    fn the_agent_gets_its_own_label_back_and_the_chat_shows_it_without_the_mark() {
        let mut sheet = sheet();
        sheet.advance();
        sheet.pick(0);
        assert_eq!(sheet.advance(), Advance::Finished);
        assert_eq!(
            sheet.answers(),
            BTreeMap::from([
                (
                    "pair".to_owned(),
                    vec!["Plan + Changes (Recommended)".to_owned()]
                ),
                ("close".to_owned(), vec!["Ask first".to_owned()]),
            ])
        );
        let labels: Vec<_> = sheet
            .decisions()
            .iter()
            .map(|decision| decision.answer.label())
            .collect();
        assert_eq!(labels, ["Plan + Changes", "Ask first"]);
    }

    #[test]
    fn your_own_answer_replaces_the_picked_choice_until_you_clear_it() {
        let mut sheet = sheet();
        sheet.write("Files + Plan");
        assert_eq!(sheet.own_answer(), "Files + Plan");
        sheet.write(" ");
        assert_eq!(*sheet.choice(), Choice::Option(1));
        sheet.write("Both");
        sheet.pick(0);
        assert_eq!(sheet.own_answer(), "");
    }

    #[test]
    fn a_skipped_question_is_left_to_the_agent_and_back_returns_to_it() {
        let mut sheet = sheet();
        assert_eq!(sheet.skip(), Advance::NextQuestion);
        assert_eq!(sheet.answers()["pair"], [LEFT_TO_THE_AGENT]);
        assert_eq!(sheet.decisions()[0].answer, DecidedAnswer::Skipped);
        sheet.back();
        assert_eq!(sheet.at(), 0);
        sheet.back();
        assert_eq!(sheet.at(), 0);
    }

    #[test]
    fn a_question_without_choices_sends_nothing_when_skipped() {
        let mut sheet = AnswerSheet::new(vec![sample_item("name", "Your name?", &[])]);
        assert!(sheet.takes_own_answer());
        assert_eq!(sheet.skip(), Advance::Finished);
        assert!(sheet.answers().is_empty());
    }

    #[test]
    fn a_secret_answer_is_sent_but_never_shown() {
        let mut item = sample_item("key", "The key?", &[]);
        item.secret = true;
        let mut sheet = AnswerSheet::new(vec![item]);
        sheet.write("example value");
        assert_eq!(sheet.answers()["key"], ["example value"]);
        assert_eq!(sheet.decisions()[0].answer, DecidedAnswer::Secret);
    }
}
