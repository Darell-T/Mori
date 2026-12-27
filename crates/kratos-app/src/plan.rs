use std::ops::Range;

use gpui::SharedString;
use pulldown_cmark::{Event, Parser, Tag};

pub(crate) const BUILD: &str = "Build the plan.";
const FEWEST_STEPS: usize = 2;
const CHANGE_STARTS: &str = "Change this decision and update the plan.\n\nQuestion: ";
const NEW_ANSWER: &str = "\nNew answer: ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanStage {
    Proposed,
    Replaced,
    Started(StartedBy),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartedBy {
    You,
    ThreadPermission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanWork {
    WaitsForYou,
    BeingWritten,
    Building,
    BuildFailed,
    Started,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub(crate) title: String,
    pub(crate) detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Proposal {
    pub(crate) text: String,
    pub(crate) title: SharedString,
    pub(crate) lead: String,
    pub(crate) steps_heading: SharedString,
    pub(crate) steps: Vec<Step>,
    pub(crate) rest: String,
}

impl Proposal {
    pub(crate) fn read(text: String) -> Self {
        let blocks = blocks(&text);
        let title = blocks
            .first()
            .and_then(|block| heading(block, &text).map(|title| (title, block.range.end)));
        let after_title = title.as_ref().map_or(0, |(_, end)| *end);
        let title = title.map_or_else(|| "Plan".into(), |(title, _)| title);
        let Some(at) = steps_at(&blocks) else {
            return Self {
                title,
                lead: text[after_title..].trim().to_owned(),
                steps_heading: SharedString::default(),
                steps: Vec::new(),
                rest: String::new(),
                text,
            };
        };
        let above = at
            .checked_sub(1)
            .map(|above| &blocks[above])
            .filter(|above| above.range.start >= after_title)
            .and_then(|above| heading(above, &text).map(|label| (label, above.range.start)));
        let lead_ends = above
            .as_ref()
            .map_or(blocks[at].range.start, |(_, start)| *start);
        Self {
            title,
            lead: text[after_title..lead_ends].trim().to_owned(),
            steps_heading: above.map_or_else(|| "Steps".into(), |(label, _)| label),
            steps: blocks[at]
                .items
                .iter()
                .map(|item| step(&text[item.clone()]))
                .collect(),
            rest: text[blocks[at].range.end..].trim().to_owned(),
            text,
        }
    }

    pub(crate) fn size(&self) -> Option<String> {
        match self.steps.len() {
            0 => None,
            1 => Some("1 step".to_owned()),
            count => Some(format!("{count} steps")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Heading,
    NumberedList,
    Other,
}

struct Block {
    kind: BlockKind,
    range: Range<usize>,
    items: Vec<Range<usize>>,
}

fn blocks(text: &str) -> Vec<Block> {
    let mut found: Vec<Block> = Vec::new();
    let mut depth = 0;
    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    found.push(Block {
                        kind: kind_of(&tag),
                        range,
                        items: Vec::new(),
                    });
                } else if depth == 1
                    && matches!(tag, Tag::Item)
                    && let Some(list) = found.last_mut()
                {
                    list.items.push(range);
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    found
}

fn kind_of(tag: &Tag) -> BlockKind {
    match tag {
        Tag::Heading { .. } => BlockKind::Heading,
        Tag::List(Some(_)) => BlockKind::NumberedList,
        _ => BlockKind::Other,
    }
}

fn heading(block: &Block, text: &str) -> Option<SharedString> {
    if block.kind != BlockKind::Heading {
        return None;
    }
    let line = text[block.range.clone()].lines().next()?;
    let words = line.trim_matches(['#', ' ']).replace(['*', '`'], "");
    (!words.is_empty()).then(|| words.into())
}

fn steps_at(blocks: &[Block]) -> Option<usize> {
    let longest = blocks
        .iter()
        .filter(|block| block.kind == BlockKind::NumberedList)
        .map(|block| block.items.len())
        .max()
        .filter(|count| *count >= FEWEST_STEPS)?;
    blocks
        .iter()
        .position(|block| block.kind == BlockKind::NumberedList && block.items.len() == longest)
}

fn step(item: &str) -> Step {
    let words = item
        .trim()
        .trim_start_matches(|letter: char| letter.is_ascii_digit())
        .trim_start_matches(['.', ')'])
        .trim_start();
    let (first, below) = words.split_once('\n').unwrap_or((words, ""));
    let below = outdented(below);
    let (title, beside) = title_of_step(first);
    let detail = [beside, below.trim_end()]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    Step {
        title: title.replace("**", ""),
        detail,
    }
}

fn title_of_step(line: &str) -> (&str, &str) {
    line.strip_prefix("**")
        .and_then(|bold| bold.split_once("**"))
        .map_or((line.trim(), ""), |(title, beside)| {
            (
                title.trim_end_matches([':', '.']),
                beside.trim_start_matches([':', '.', '-', '–', '—', ' ']),
            )
        })
}

fn outdented(text: &str) -> String {
    let inset = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    text.lines()
        .map(|line| line.get(inset..).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn change_message(question: &str, answer: &str) -> String {
    format!("{CHANGE_STARTS}{question}{NEW_ANSWER}{answer}")
}

pub(crate) fn changed_decision(message: &str) -> Option<(&str, &str)> {
    message.strip_prefix(CHANGE_STARTS)?.split_once(NEW_ANSWER)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = "# Smaller panes\n\nMake room for the chat.\n\n## Implementation steps\n\n1. **Split the pane**: hold two tabs.\n   - Change `panes.rs`\n   - Keep the header\n2. Move the header\n\n## Risks\n\nNone.\n";

    #[test]
    fn a_plan_is_read_as_a_title_steps_and_the_words_around_them() {
        let plan = Proposal::read(PLAN.to_owned());
        assert_eq!(plan.title, "Smaller panes");
        assert_eq!(plan.lead, "Make room for the chat.");
        assert_eq!(plan.steps_heading, "Implementation steps");
        assert_eq!(
            plan.steps,
            [
                Step {
                    title: "Split the pane".into(),
                    detail: "hold two tabs.\n\n- Change `panes.rs`\n- Keep the header".into(),
                },
                Step {
                    title: "Move the header".into(),
                    detail: String::new(),
                },
            ]
        );
        assert_eq!(plan.rest, "## Risks\n\nNone.");
        assert_eq!(plan.size().as_deref(), Some("2 steps"));
    }

    #[test]
    fn a_plan_without_numbered_steps_keeps_every_word() {
        let plan = Proposal::read("Rename the file, then run the tests.".to_owned());
        assert_eq!(plan.title, "Plan");
        assert_eq!(plan.lead, "Rename the file, then run the tests.");
        assert!(plan.steps.is_empty());
        assert_eq!(plan.size(), None);
    }

    #[test]
    fn a_plan_that_opens_with_its_steps_heading_still_shows_the_steps() {
        let plan = Proposal::read("## Steps\n1. One\n2. Two".to_owned());
        assert_eq!(plan.title, "Steps");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps_heading, "Steps");
    }

    #[test]
    fn a_changed_decision_reads_back_from_its_own_message() {
        let message = change_message("Which pair?", "Files");
        assert_eq!(changed_decision(&message), Some(("Which pair?", "Files")));
        assert_eq!(changed_decision("Which pair?"), None);
    }
}
