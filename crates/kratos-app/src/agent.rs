use std::{cmp::Ordering, path::Path, rc::Rc, sync::Arc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Transformation, Window, div,
    percentage, px,
};

use kratos_protocol::{Approval, ApprovalDecision, CommandPurpose, HelperId, QuestionId, Todo};

use crate::{
    answers::{AnswerSheet, DecidedAnswer, Decision},
    approval_box, as_shown,
    assets::Icon,
    compacted::CompactEnd,
    file_link::{FileLink, ProjectFileLinks},
    helpers::{Talk, TalkKind},
    live::{
        End, Lines, Live, Moment, Note, Part, QuestionStage, StepFacts, StepState, WorkClock,
        part_id,
    },
    markdown::{self, Passage, Scope},
    motion,
    plan::{PlanStage, Proposal, StartedBy},
    proof::CheckedWork,
    proof_line::ProofAct,
    review::{ReviewAct, ShownReview},
    text_size::scaled,
    theme,
};

mod steps;
mod view;
pub(crate) use steps::{in_two_units, lines_changed, newest_lines};
pub(crate) use view::*;

const OUTPUT_HEIGHT: f32 = 220.;
const OUTPUT_LINE: f32 = 19.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Search,
    Read,
    Page,
    Changed,
    Run,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepEnd {
    Running,
    CutShort,
    Done,
    Failed,
    Refused,
}

impl Tool {
    fn running(self) -> &'static str {
        match self {
            Self::Search => "Searching for",
            Self::Read | Self::Page => "Reading",
            Self::Changed => "Editing",
            Self::Run => "Running",
            Self::Other => "Using",
        }
    }

    fn verb(self, end: StepEnd) -> &'static str {
        match (end, self) {
            (StepEnd::Running, _) => self.running(),
            (StepEnd::CutShort, _) => "Did not finish",
            (StepEnd::Refused, _) => "Not allowed:",
            (StepEnd::Failed, Self::Changed) => "Could not edit",
            (StepEnd::Failed, Self::Read | Self::Page) => "Could not read",
            (StepEnd::Done | StepEnd::Failed, Self::Search) => "Searched for",
            (StepEnd::Done, Self::Read | Self::Page) => "Read",
            (StepEnd::Done, Self::Changed) => "Edited",
            (StepEnd::Done | StepEnd::Failed, Self::Run) => "Ran",
            (StepEnd::Done | StepEnd::Failed, Self::Other) => "Used",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Search => Icon::SEARCH,
            Self::Read | Self::Page => Icon::FILE,
            Self::Changed => Icon::PEN,
            Self::Run => Icon::TERMINAL,
            Self::Other => Icon::SETTINGS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Allow,
    AlwaysAllow,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WaitingFor {
    Permission(SharedString),
    Answer(SharedString),
    PlanApproval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undo {
    Offered,
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Working,
    Waiting,
    Done,
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
struct Call {
    step: usize,
    tool: Tool,
    target: SharedString,
    end: StepEnd,
    allowed: Option<Answer>,
    facts: StepFacts,
    lines: Lines,
}

#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Thinking {
        seconds: u32,
        done: bool,
    },
    Call(Call),
    Answered {
        summary: SharedString,
        answer: Answer,
    },
    Decided {
        step: usize,
        question: QuestionId,
        decisions: Vec<Decision>,
        undo: Undo,
    },
    Unanswered,
    Plan {
        plan: Box<Proposal>,
        stage: PlanStage,
    },
    Trouble {
        step: usize,
        trouble: crate::trouble::Trouble,
    },
    Compacted {
        step: usize,
        end: CompactEnd,
    },
    Said {
        part: usize,
        note: Note,
    },
    Talk {
        step: usize,
        talk: Talk,
    },
    Text(SharedString),
}

impl Shown {
    fn is_work(&self) -> bool {
        matches!(self, Self::Thinking { .. } | Self::Call(_))
    }
}

const FILE_SLOTS: [usize; 3] = [1, 2, 5];

fn tool_slot(tool: Tool) -> usize {
    match tool {
        Tool::Search => 0,
        Tool::Read => 1,
        Tool::Changed => 2,
        Tool::Run => 3,
        Tool::Other => 4,
        Tool::Page => 5,
    }
}

fn happened(tool: Tool, end: StepEnd) -> bool {
    match end {
        StepEnd::Done => true,
        StepEnd::Failed => tool == Tool::Run,
        StepEnd::Running | StepEnd::CutShort | StepEnd::Refused => false,
    }
}

fn counted<'a>(calls: impl Iterator<Item = &'a Call>) -> String {
    let calls: Vec<(usize, &str)> = calls
        .filter(|call| happened(call.tool, call.end))
        .map(|call| (tool_slot(call.tool), call.target.as_ref()))
        .collect();
    let counts: [usize; 6] = std::array::from_fn(|slot| {
        let mut targets: Vec<&str> = calls
            .iter()
            .filter(|&&(each, _)| each == slot)
            .map(|&(_, target)| target)
            .collect();
        if FILE_SLOTS.contains(&slot) {
            targets.sort_unstable();
            targets.dedup();
        }
        targets.len()
    });
    let phrase = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(one.to_owned()),
        _ => Some(many.replace('#', &count.to_string())),
    };
    let parts: Vec<String> = [
        phrase(counts[0], "searched once", "searched # times"),
        phrase(counts[1], "read 1 file", "read # files"),
        phrase(counts[2], "edited 1 file", "edited # files"),
        phrase(counts[3], "ran 1 command", "ran # commands"),
        phrase(counts[4], "used 1 tool", "used # tools"),
        phrase(counts[5], "read 1 web page", "read # web pages"),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join(", ")
}

fn capitalized(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

#[cfg(test)]
fn run_summary(run: &[Shown]) -> (&'static str, String) {
    let thought = run
        .iter()
        .any(|step| matches!(step, Shown::Thinking { .. }));
    let title = if thought { "Thought process" } else { "Worked" };
    (title, tests::said_of(run))
}

fn runs(shown: Vec<Shown>) -> Vec<(usize, Vec<Shown>)> {
    let mut runs: Vec<(usize, Vec<Shown>)> = Vec::new();
    for (index, step) in shown.into_iter().enumerate() {
        match runs.last_mut() {
            Some((_, run)) if step.is_work() && run.last().is_some_and(Shown::is_work) => {
                run.push(step);
            }
            _ => runs.push((index, vec![step])),
        }
    }
    runs
}

pub(crate) struct Turn {
    pub(crate) live: Live,
    stopped: bool,
    open: Vec<usize>,
    folds: Vec<(usize, bool)>,
    steps: StepsFold,
    pub(crate) checked: Option<Box<CheckedWork>>,
    pub(crate) review: Option<Box<ShownReview>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StepsFold {
    #[default]
    Folded,
    AlwaysOpen,
}

impl Turn {
    pub(crate) fn live() -> Self {
        Self {
            live: Live::new(),
            stopped: false,
            open: Vec::new(),
            folds: Vec::new(),
            steps: StepsFold::Folded,
            checked: None,
            review: None,
        }
    }

    pub(crate) fn of_a_helper() -> Self {
        Self {
            steps: StepsFold::AlwaysOpen,
            ..Self::live()
        }
    }

    pub(crate) fn could_not_stop(&mut self) -> bool {
        let is_still_working = self.stopped && self.live.end.is_none();
        if is_still_working {
            self.stopped = false;
            self.live.report(crate::live::Trouble::new(
                "The agent could not be stopped",
                "It is still working. Press Stop to try again.",
            ));
        }
        is_still_working
    }

    pub(crate) fn say(&mut self, at: usize, note: Note) {
        let already_said = self
            .live
            .parts
            .iter()
            .skip(at)
            .take_while(|part| matches!(part, Part::Said(_)))
            .count();
        let at = (at + already_said).min(self.live.parts.len());
        self.live.parts.insert(at, Part::Said(note));
        for open in &mut self.open {
            *open += usize::from(*open >= at);
        }
    }

    pub(crate) fn is_step_open(&self, step: usize) -> bool {
        self.open.contains(&step)
    }

    fn progress(&self, folder: &Path) -> (Vec<Shown>, Status) {
        let status = self.status();
        (shown_parts(&self.live, status, folder), status)
    }

    pub(crate) fn is_working(&self) -> bool {
        self.status() == Status::Working
    }

    pub(crate) fn status(&self) -> Status {
        live_status(&self.live, self.stopped)
    }

    fn now(&self, folder: &Path) -> Option<Now> {
        match self.status() {
            Status::Done | Status::Stopped => None,
            Status::Waiting => Some(self.waiting_line(folder)),
            Status::Working => working_line(&self.live, folder),
        }
    }

    fn waiting_line(&self, folder: &Path) -> Now {
        let words = match self.waiting_for(folder) {
            Some(WaitingFor::Permission(_)) => "Waiting for your approval",
            Some(WaitingFor::Answer(_) | WaitingFor::PlanApproval) | None => {
                "Waiting for your answer"
            }
        };
        Now {
            words: words.into(),
            target: SharedString::default(),
            pace: Pace::Waiting,
        }
    }

    pub(crate) fn live_step(&self, folder: &Path) -> Option<LiveStep> {
        let status = self.status();
        if matches!(status, Status::Done | Status::Stopped) {
            return None;
        }
        let (words, pace) = match self.now(folder) {
            Some(now) => (format!("{} {}", now.words, now.target), now.pace),
            None => (String::new(), Pace::Working),
        };
        Some(LiveStep {
            words: words.trim().to_owned().into(),
            pace,
            clock: self.live.clock,
            todos: self.live.todos.clone(),
        })
    }

    pub(crate) fn waiting_for(&self, folder: &Path) -> Option<WaitingFor> {
        if self.status() != Status::Waiting {
            return None;
        }
        let permission = self
            .undecided()
            .next()
            .map(|approval| approval_box::summary(&approval.request, folder));
        permission.map(WaitingFor::Permission).or_else(|| {
            self.open_question()
                .map(|(_, sheet)| WaitingFor::Answer(sheet.headline()))
        })
    }

    pub(crate) fn open_question(&self) -> Option<(&QuestionId, &AnswerSheet)> {
        if self.stopped {
            return None;
        }
        self.live.open_question()
    }

    pub(crate) fn put_answer_last(&mut self, id: &QuestionId) {
        let Some(from) = self.live.parts.iter().position(|part| {
            matches!(part, Part::Questions { id: own, stage: QuestionStage::Asking(_) } if own == id)
        }) else {
            return;
        };
        let answered = self.live.parts.remove(from);
        self.live.parts.push(answered);
        let last = self.live.parts.len() - 1;
        for open in &mut self.open {
            *open = match (*open).cmp(&from) {
                Ordering::Less => *open,
                Ordering::Equal => last,
                Ordering::Greater => *open - 1,
            };
        }
    }

    pub(crate) fn stop(&mut self) {
        if matches!(self.status(), Status::Working | Status::Waiting) {
            self.stopped = true;
        }
    }

    pub(crate) fn toggle(&mut self, step: usize) {
        match self.open.iter().position(|&open| open == step) {
            Some(at) => {
                self.open.remove(at);
            }
            None => self.open.push(step),
        }
    }

    pub(crate) fn set_open(&mut self, run: usize, open: bool) {
        self.folds.retain(|&(each, _)| each != run);
        self.folds.push((run, open));
    }

    pub(crate) fn run_is_open(&self, run: usize, live: bool) -> bool {
        self.folds
            .iter()
            .find(|&&(each, _)| each == run)
            .map_or(live, |&(_, open)| open)
    }

    pub(crate) fn fold_or_unfold(&mut self) {
        self.set_open(0, !self.steps_are_open());
    }

    fn is_step_shown_elsewhere(&self, step: usize) -> bool {
        let has_test_row = self.steps != StepsFold::AlwaysOpen;
        is_told_by_a_message(&self.live, step)
            || has_test_row && self.live.running_test(&self.live.parts[step]).is_some()
    }

    fn steps_are_open(&self) -> bool {
        self.steps == StepsFold::AlwaysOpen || self.run_is_open(0, false)
    }

    pub(crate) fn step_words(&self, id: &str, folder: &Path) -> StepWords {
        let part = self.live.part_with_id(id);
        let Some((part, step)) = part.and_then(|part| Some((part, step_of(part, folder)?))) else {
            return StepWords::default();
        };
        let reason = self
            .live
            .steps
            .get(id)
            .map(|facts| facts.reason.clone())
            .filter(|reason| !reason.is_empty());
        let end = part_end(part).unwrap_or(StepEnd::Done);
        let target = match step.tool {
            Tool::Read | Tool::Changed => file_names(&step.target),
            Tool::Search | Tool::Page | Tool::Run | Tool::Other => step.target,
        };
        let said = |verb: &str| {
            reason
                .clone()
                .unwrap_or_else(|| format!("{verb} {target}").into())
        };
        StepWords {
            now: said(step.tool.running()),
            before: said(step.tool.verb(end)),
            target: reason.clone().unwrap_or_else(|| target.clone()),
        }
    }

    pub(crate) fn lines_changed(&self) -> Option<Lines> {
        let edits = self.live.parts.iter().filter_map(|part| match part {
            Part::Changes {
                edits,
                state: StepState::Done,
                ..
            } => Some(edits.lines),
            _ => None,
        });
        edits.reduce(Lines::and)
    }

    pub(crate) fn passages(&self, entry: usize, files: &ProjectFileLinks) -> Vec<Passage> {
        self.progress(Path::new(""))
            .0
            .into_iter()
            .enumerate()
            .flat_map(|(index, shown)| match shown {
                Shown::Said { note, .. } => {
                    markdown::typed_words(&note.text, (entry, index), files)
                }
                Shown::Text(text) => markdown::replied(&text, (entry, index), files),
                Shown::Compacted { step, end } if self.is_step_open(step) => end
                    .summary()
                    .map(|summary| markdown::replied(summary, (entry, index), files))
                    .unwrap_or_default(),
                Shown::Talk { talk, .. } if talk.kind.is_a_bubble() => {
                    markdown::typed_words(&talk.text, (entry, index), files)
                }
                Shown::Talk { step, talk } if self.is_step_open(step) => {
                    markdown::replied(&talk.text, (entry, index), files)
                }
                Shown::Trouble { step, trouble } => trouble
                    .words(
                        crate::trouble::Fold::of(self.is_step_open(step)),
                        (entry, index),
                    )
                    .into_iter()
                    .map(|(id, words)| Passage::plain(id, words.as_ref()))
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    pub(crate) fn text(&self) -> String {
        let said: Vec<SharedString> = self
            .progress(Path::new(""))
            .0
            .into_iter()
            .filter_map(|shown| match shown {
                Shown::Text(text) => Some(text),
                Shown::Trouble { trouble, .. } => Some(trouble.in_full()),
                Shown::Plan { plan, .. } => Some(plan.text.into()),
                _ => None,
            })
            .collect();
        said.join("\n\n")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StepWords {
    pub(crate) now: SharedString,
    pub(crate) before: SharedString,
    pub(crate) target: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveStep {
    pub(crate) words: SharedString,
    pub(crate) pace: Pace,
    pub(crate) clock: WorkClock,
    pub(crate) todos: Arc<[Todo]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    Working,
    Compacting,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Now {
    words: SharedString,
    target: SharedString,
    pace: Pace,
}

fn working_line(live: &Live, folder: &Path) -> Option<Now> {
    let (words, target) = match &live.moment {
        Moment::Replying => return None,
        Moment::Starting if !live.parts.is_empty() && step_on_now(live).is_none() => return None,
        Moment::Thinking {
            heading: Some(heading),
        } => (heading.clone(), SharedString::default()),
        Moment::Compacting => {
            return Some(Now {
                words: "Compacting".into(),
                target: SharedString::default(),
                pace: Pace::Compacting,
            });
        }
        Moment::Starting | Moment::Thinking { heading: None } | Moment::OnStep { .. } => {
            let step = step_on_now(live);
            if let Some(reason) = step.and_then(|step| reason_for(live, step)) {
                return Some(Now {
                    words: reason,
                    target: SharedString::default(),
                    pace: Pace::Working,
                });
            }
            let waits_for = step
                .filter(|&step| is_told_by_a_message(live, step))
                .and_then(|_| unanswered(live));
            if let Some(helpers) = waits_for {
                return Some(Now {
                    words: "Waiting for".into(),
                    target: helpers,
                    pace: Pace::Working,
                });
            }
            match step.and_then(|step| step_of(&live.parts[step], folder)) {
                Some(step) => (step.tool.running().into(), step.target),
                None => ("Thinking".into(), SharedString::default()),
            }
        }
    };
    Some(Now {
        words,
        target,
        pace: Pace::Working,
    })
}

fn reason_for(live: &Live, step: usize) -> Option<SharedString> {
    let id = part_id(&live.parts[step])?;
    let reason = &live.steps.get(id)?.reason;
    (!reason.is_empty()).then(|| reason.clone())
}

const LAUNCHES_A_HELPER: [&str; 2] = ["Agent", "Task"];
const KRATOS_HELPER: &str = "start_helper";

fn is_helper_tool(name: &str) -> bool {
    LAUNCHES_A_HELPER.contains(&name) || name.ends_with(KRATOS_HELPER)
}

fn launches_a_helper(part: &Part) -> bool {
    matches!(part, Part::Used { tool, .. } if is_helper_tool(tool))
}

fn is_told_by_a_message(live: &Live, step: usize) -> bool {
    if !launches_a_helper(&live.parts[step]) {
        return false;
    }
    let before = live.parts[..step]
        .iter()
        .filter(|part| launches_a_helper(part))
        .count();
    let asked = live
        .parts
        .iter()
        .filter(|part| matches!(part, Part::Talk(talk) if talk.kind == TalkKind::Asked))
        .count();
    before < asked
}

fn unanswered(live: &Live) -> Option<SharedString> {
    let mut waiting: Vec<&Talk> = Vec::new();
    for part in &live.parts {
        let Part::Talk(talk) = part else { continue };
        match talk.kind {
            TalkKind::Asked | TalkKind::Told => {
                if waiting.iter().all(|other| other.helper != talk.helper) {
                    waiting.push(talk);
                }
            }
            TalkKind::Replied | TalkKind::Finished | TalkKind::Failed => {
                waiting.retain(|other| other.helper != talk.helper)
            }
            TalkKind::Wondered | TalkKind::Heard | TalkKind::Advised(_) => {}
        }
    }
    match waiting.as_slice() {
        [] => None,
        [only] => Some(only.name.clone()),
        many => Some(format!("{} helpers", many.len()).into()),
    }
}

fn live_status(live: &Live, stopped: bool) -> Status {
    match &live.end {
        Some(End::Done | End::Failed | End::NotSent) => Status::Done,
        Some(End::Stopped) => Status::Stopped,
        None if stopped => Status::Stopped,
        None if live.waiting() => Status::Waiting,
        None => Status::Working,
    }
}

fn step_on_now(live: &Live) -> Option<usize> {
    match live.moment {
        Moment::OnStep { .. } => live.step_on_now(),
        Moment::Starting => live
            .parts
            .iter()
            .rposition(|part| part_end(part) == Some(StepEnd::Running)),
        Moment::Thinking { .. } | Moment::Compacting | Moment::Replying => None,
    }
}

fn shown_parts(live: &Live, status: Status, folder: &Path) -> Vec<Shown> {
    let on_now = (status == Status::Working)
        .then(|| step_on_now(live))
        .flatten();
    let shown: Vec<Shown> = live
        .parts
        .iter()
        .enumerate()
        .filter(|&(step, _)| on_now != Some(step))
        .filter_map(|(step, part)| part_row(live, step, part, folder))
        .map(|shown| settled(shown, status))
        .collect();
    if shown.is_empty() && on_now.is_none() && status == Status::Working {
        let seconds = live
            .clock
            .so_far(std::time::SystemTime::now())
            .unwrap_or_else(|| live.started.elapsed())
            .as_secs()
            .max(1);
        return vec![Shown::Thinking {
            seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
            done: false,
        }];
    }
    shown
}

fn settled(mut shown: Shown, status: Status) -> Shown {
    if let Shown::Call(Call { end, .. }) = &mut shown
        && *end == StepEnd::Running
        && matches!(status, Status::Done | Status::Stopped)
    {
        *end = StepEnd::CutShort;
    }
    shown
}

struct Step {
    tool: Tool,
    target: SharedString,
}

fn step_of(part: &Part, folder: &Path) -> Option<Step> {
    Some(match part {
        Part::Command {
            command, purpose, ..
        } => {
            let (tool, target) = match purpose {
                CommandPurpose::Run => (Tool::Run, as_shown::short_command(command)),
                CommandPurpose::Read { path } => (Tool::Read, as_shown::path(path, folder)),
                CommandPurpose::Search { query } => (Tool::Search, as_shown::one_line(query)),
            };
            Step { tool, target }
        }
        Part::Changes { edits, .. } => Step {
            tool: Tool::Changed,
            target: edits
                .files
                .iter()
                .map(|file| as_shown::path(file, folder))
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
        },
        Part::Used { tool, target, .. } => used_step(tool, target.as_deref(), folder),
        _ => return None,
    })
}

fn file_names(paths: &str) -> SharedString {
    paths
        .split(", ")
        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path))
        .collect::<Vec<_>>()
        .join(", ")
        .into()
}

fn used_step(name: &str, target: Option<&str>, folder: &Path) -> Step {
    let tool = tool_named(name);
    let shown = match (tool, target) {
        (Tool::Read | Tool::Changed, Some(file)) => as_shown::path(file, folder),
        (Tool::Run, Some(command)) => as_shown::short_command(command),
        (Tool::Search, Some(query)) => as_shown::one_line(query),
        (Tool::Read | Tool::Changed, None) => "a file".into(),
        (Tool::Page, address) => address.unwrap_or("a web page").to_owned().into(),
        (Tool::Search, None) => "something".into(),
        (Tool::Run, None) => "a command".into(),
        (Tool::Other, _) if is_helper_tool(name) => "a helper".into(),
        (Tool::Other, _) => name.rsplit("__").next().unwrap_or(name).to_owned().into(),
    };
    Step {
        tool,
        target: shown,
    }
}

fn part_end(part: &Part) -> Option<StepEnd> {
    match part {
        Part::Command { state, .. } | Part::Changes { state, .. } => Some(match state {
            StepState::Running => StepEnd::Running,
            StepState::Done => StepEnd::Done,
            StepState::Failed => StepEnd::Failed,
            StepState::Refused => StepEnd::Refused,
        }),
        Part::Used { .. } => Some(StepEnd::Done),
        _ => None,
    }
}

enum Said {
    NotAsked,
    Waiting,
    Decided(ApprovalDecision),
}

fn said_about(live: &Live, step: &str) -> Said {
    live.parts
        .iter()
        .rev()
        .find_map(|part| match part {
            Part::Ask { approval, decided } if approval.item_id.as_deref() == Some(step) => {
                Some(decided.map_or(Said::Waiting, Said::Decided))
            }
            _ => None,
        })
        .unwrap_or(Said::NotAsked)
}

fn part_row(live: &Live, step: usize, part: &Part, folder: &Path) -> Option<Shown> {
    Some(match part {
        Part::Said(note) => Shown::Said {
            part: step,
            note: note.clone(),
        },
        Part::Reply { text, .. } => Shown::Text(text.clone().into()),
        Part::Command { id, .. } | Part::Changes { id, .. } | Part::Used { id, .. } => {
            return call_row(live, step, (id, part), folder);
        }
        Part::Ask { approval, decided } => return ask_row(live, approval, *decided, folder),
        Part::Questions { id, stage } => return question_row(step, id, stage),
        Part::Plan { plan, stage, .. } => Shown::Plan {
            plan: plan.clone(),
            stage: *stage,
        },
        Part::Trouble(trouble) => Shown::Trouble {
            step,
            trouble: trouble.clone(),
        },
        Part::Compacted(end) => Shown::Compacted {
            step,
            end: end.clone(),
        },
        Part::Talk(talk) => Shown::Talk {
            step,
            talk: talk.clone(),
        },
    })
}

fn call_row(live: &Live, step: usize, (id, part): (&str, &Part), folder: &Path) -> Option<Shown> {
    let allowed = match said_about(live, id) {
        Said::NotAsked => None,
        Said::Decided(
            decision @ (ApprovalDecision::Accept | ApprovalDecision::AcceptForSession),
        ) => Some(decision.into()),
        Said::Waiting | Said::Decided(ApprovalDecision::Decline | ApprovalDecision::Cancel) => {
            return None;
        }
    };
    if matches!(part, Part::Used { tool, .. } if tool == ASKS_A_QUESTION)
        || is_told_by_a_message(live, step)
    {
        return None;
    }
    let Step { tool, target } = step_of(part, folder)?;
    Some(Shown::Call(Call {
        step,
        tool,
        target,
        end: part_end(part)?,
        allowed,
        facts: live.steps.get(id).cloned().unwrap_or_default(),
        lines: match part {
            Part::Changes { edits, .. } => edits.lines,
            _ => Lines::Unknown,
        },
    }))
}

fn ask_row(
    live: &Live,
    approval: &Approval,
    decided: Option<ApprovalDecision>,
    folder: &Path,
) -> Option<Shown> {
    let answer = Answer::from(decided?);
    let step = approval.item_id.as_deref();
    if answer != Answer::Deny && step.is_some_and(|step| live.part_with_id(step).is_some()) {
        return None;
    }
    Some(Shown::Answered {
        summary: approval_box::summary(&approval.request, folder),
        answer,
    })
}

const ASKS_A_QUESTION: &str = "AskUserQuestion";

fn question_row(step: usize, id: &QuestionId, stage: &QuestionStage) -> Option<Shown> {
    let decided = |decisions, undo| Shown::Decided {
        step,
        question: id.clone(),
        decisions,
        undo,
    };
    Some(match stage {
        QuestionStage::Asking(_)
        | QuestionStage::AnsweredInMessage(_)
        | QuestionStage::Replaced(_) => return None,
        QuestionStage::SendingSoon(sheet) => decided(sheet.decisions(), Undo::Offered),
        QuestionStage::Answered(decisions) => decided(decisions.clone(), Undo::Over),
        QuestionStage::Withdrawn => Shown::Unanswered,
    })
}

impl Answer {
    fn said(self) -> &'static str {
        match self {
            Self::Allow => "Allowed",
            Self::AlwaysAllow => "Always allowed",
            Self::Deny => "Denied",
        }
    }
}

impl From<ApprovalDecision> for Answer {
    fn from(decision: ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::Accept => Self::Allow,
            ApprovalDecision::AcceptForSession => Self::AlwaysAllow,
            ApprovalDecision::Decline | ApprovalDecision::Cancel => Self::Deny,
        }
    }
}

fn tool_named(name: &str) -> Tool {
    match name {
        "Read" | "NotebookRead" | "imageView" => Tool::Read,
        "Grep" | "Glob" | "WebSearch" | "webSearch" => Tool::Search,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Tool::Changed,
        "Bash" | "PowerShell" => Tool::Run,
        "WebFetch" => Tool::Page,
        _ => Tool::Other,
    }
}

impl Turn {
    pub(crate) fn live_request(&self) -> Option<kratos_protocol::ApprovalId> {
        self.undecided().next().map(|approval| approval.id.clone())
    }

    pub(crate) fn waiting_approvals(&self) -> Vec<&Approval> {
        match self.status() {
            Status::Waiting => self.undecided().collect(),
            Status::Working | Status::Done | Status::Stopped => Vec::new(),
        }
    }

    fn undecided(&self) -> impl Iterator<Item = &Approval> {
        self.live.parts.iter().filter_map(|part| match part {
            Part::Ask {
                approval,
                decided: None,
            } => Some(approval),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: Tool, target: &'static str, step: usize) -> Shown {
        Shown::Call(Call {
            step,
            tool,
            target: target.into(),
            end: StepEnd::Done,
            allowed: None,
            facts: StepFacts::default(),
            lines: Lines::Unknown,
        })
    }

    pub(super) fn said_of(run: &[Shown]) -> String {
        counted(run.iter().filter_map(|step| match step {
            Shown::Call(call) => Some(call),
            _ => None,
        }))
    }

    #[test]
    fn steps_rest_folded_and_a_click_opens_and_folds_them() {
        let mut turn = Turn::live();
        assert!(!turn.steps_are_open());
        turn.fold_or_unfold();
        assert!(turn.steps_are_open());
        turn.live.end = Some(End::Done);
        assert!(turn.steps_are_open(), "what you opened stays open");
        turn.fold_or_unfold();
        assert!(!turn.steps_are_open());
    }

    #[test]
    fn thinking_and_tool_calls_in_a_row_make_one_run() {
        let grouped = runs(vec![
            Shown::Thinking {
                seconds: 2,
                done: true,
            },
            call(Tool::Run, "cargo test", 1),
            Shown::Text("Tests pass.".into()),
            call(Tool::Changed, "sidebar.rs", 3),
        ]);
        let starts: Vec<_> = grouped
            .iter()
            .map(|(start, run)| (*start, run.len()))
            .collect();
        assert_eq!(starts, [(0, 2), (2, 1), (3, 1)]);
    }

    #[test]
    fn a_finished_run_rests_folded_and_a_click_opens_it() {
        let mut turn = Turn::live();
        turn.live.end = Some(End::Done);
        assert!(!turn.run_is_open(0, false));
        turn.set_open(0, true);
        assert!(turn.run_is_open(0, false));
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, false));
    }

    #[test]
    fn the_live_run_rests_open_and_a_click_folds_it() {
        let mut turn = Turn::live();
        assert!(turn.run_is_open(0, true));
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, true));
    }

    #[test]
    fn a_run_folded_while_live_stays_folded_once_it_finishes() {
        let mut turn = Turn::live();
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, false));
    }

    #[test]
    fn a_run_heading_counts_its_calls_in_words() {
        let run = [
            Shown::Thinking {
                seconds: 2,
                done: true,
            },
            call(Tool::Run, "cargo test", 1),
        ];
        let (title, detail) = run_summary(&run);
        assert_eq!(title, "Thought process");
        assert_eq!(detail, "ran 1 command");
    }

    #[test]
    fn a_run_heading_counts_each_file_once() {
        let run = [
            call(Tool::Read, "main.rs", 0),
            call(Tool::Read, "main.rs", 1),
            call(Tool::Read, "lib.rs", 2),
        ];
        assert_eq!(run_summary(&run).1, "read 2 files");
    }

    #[test]
    fn a_stopped_live_turn_becomes_stopped_and_asks_nothing() {
        let mut turn = Turn::live();
        turn.live.parts.push(Part::Ask {
            approval: approval_box::sample_command("rm -rf target"),
            decided: None,
        });
        assert_eq!(turn.status(), Status::Waiting);
        assert_eq!(
            turn.waiting_for(Path::new("")),
            Some(WaitingFor::Permission("rm -rf target".into()))
        );
        turn.stop();
        assert_eq!(turn.status(), Status::Stopped);
        assert_eq!(turn.waiting_for(Path::new("")), None);
    }

    #[test]
    fn a_live_turn_with_nothing_reported_yet_is_thinking() {
        let (shown, status) = Turn::live().progress(Path::new(""));
        assert_eq!(status, Status::Working);
        assert!(
            matches!(shown[..], [Shown::Thinking { done: false, .. }]),
            "{shown:?}"
        );
    }

    mod steps {
        use kratos_api_client::Followed;
        use kratos_protocol::{
            AgentItem, ApprovalId, CappedText, FileChange, FileChangeKind, ItemStatus, LiveUpdate,
            ThreadEventBody, TurnId, TurnOutcome,
        };

        use super::*;
        use crate::live::sample_event;

        const SHELL: &str = r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command 'python -m unittest'"#;

        fn turn_id() -> TurnId {
            TurnId::new("turn".into())
        }

        fn run(id: &str, status: ItemStatus) -> AgentItem {
            AgentItem::Command {
                id: id.into(),
                command: SHELL.into(),
                purpose: CommandPurpose::Run,
                cwd: None,
                status,
                exit_code: None,
                output: CappedText::new("", 0),
                tests: None,
            }
        }

        fn edit(id: &str, status: ItemStatus) -> AgentItem {
            AgentItem::FileChanges {
                id: id.into(),
                status,
                changes: vec![FileChange {
                    path: "/work/src/convert.py".into(),
                    kind: FileChangeKind::Update { move_path: None },
                    diff: CappedText::new("", 0),
                }],
            }
        }

        fn started(item: AgentItem) -> Followed {
            Followed::Live(LiveUpdate::ItemStarted {
                turn_id: turn_id(),
                item,
                reason: None,
            })
        }

        fn finished(item: AgentItem) -> Followed {
            sample_event(ThreadEventBody::ItemCompleted {
                turn_id: turn_id(),
                item,
                reason: None,
            })
        }

        fn asks_for(id: &str) -> Followed {
            let mut approval = approval_box::sample_command(SHELL);
            approval.item_id = Some(id.into());
            sample_event(ThreadEventBody::ApprovalRequested { approval })
        }

        fn decided(decision: ApprovalDecision) -> Followed {
            sample_event(ThreadEventBody::ApprovalDecided {
                approval_id: ApprovalId::new("a1".into()),
                decision,
            })
        }

        fn thinks(heading: Option<&str>) -> Followed {
            Followed::Live(LiveUpdate::Thinking {
                turn_id: turn_id(),
                heading: heading.map(str::to_owned),
            })
        }

        fn ended() -> Followed {
            sample_event(ThreadEventBody::TurnCompleted {
                turn_id: turn_id(),
                outcome: TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
            })
        }

        fn after(happened: Vec<Followed>) -> Turn {
            let mut turn = Turn::live();
            for followed in happened {
                turn.live.apply(followed);
            }
            turn
        }

        fn folder() -> &'static Path {
            Path::new("/work")
        }

        fn line(turn: &Turn) -> String {
            turn.now(folder()).map_or_else(String::new, |now| {
                format!("{} {}", now.words, now.target).trim().to_owned()
            })
        }

        fn rows(turn: &Turn) -> Vec<String> {
            let described = |shown: &Shown| match shown {
                Shown::Call(Call {
                    tool,
                    target,
                    end,
                    allowed,
                    ..
                }) => {
                    let allowed = allowed.map_or("", Answer::said);
                    format!("{} {target} {allowed}", tool.verb(*end))
                        .trim()
                        .to_owned()
                }
                Shown::Answered { summary, answer } => format!("{} {summary}", answer.said()),
                other => format!("{other:?}"),
            };
            let (shown, _) = turn.progress(folder());
            shown
                .iter()
                .filter(|shown| !matches!(shown, Shown::Thinking { .. }))
                .map(described)
                .collect()
        }

        #[test]
        fn the_line_follows_the_step_the_agent_is_on() {
            let mut turn = Turn::live();
            let mut said = vec![line(&turn)];
            for happens in [
                thinks(Some("Reading the parser")),
                started(run("c1", ItemStatus::InProgress)),
                finished(run("c1", ItemStatus::Completed)),
                started(edit("e1", ItemStatus::InProgress)),
                thinks(None),
                finished(edit("e1", ItemStatus::Completed)),
                ended(),
            ] {
                turn.live.apply(happens);
                said.push(line(&turn));
            }
            assert_eq!(
                said,
                [
                    "Thinking",
                    "Reading the parser",
                    "Running python -m unittest",
                    "Thinking",
                    "Editing src/convert.py",
                    "Thinking",
                    "Thinking",
                    "",
                ]
            );
            assert_eq!(
                rows(&turn),
                ["Ran python -m unittest", "Edited src/convert.py"]
            );
        }

        fn because(item: AgentItem, reason: &str) -> Followed {
            Followed::Live(LiveUpdate::ItemStarted {
                turn_id: turn_id(),
                item,
                reason: Some(reason.into()),
            })
        }

        #[test]
        fn the_live_line_says_why_and_what_is_left_to_do() {
            let todo = |text: &str, status| Todo {
                text: text.into(),
                status,
            };
            let mut turn = after(vec![
                because(run("c1", ItemStatus::InProgress), "Check that it works"),
                Followed::Live(LiveUpdate::Todos {
                    turn_id: turn_id(),
                    todos: vec![
                        todo("Find it", kratos_protocol::TodoStatus::Completed),
                        todo("Fix it", kratos_protocol::TodoStatus::InProgress),
                        todo("Say so", kratos_protocol::TodoStatus::Pending),
                    ],
                }),
            ]);
            let step = turn.live_step(folder()).expect("the agent works");
            assert_eq!(step.words, "Check that it works");
            assert_eq!(step.todos.len(), 3);
            assert_eq!(step.todos[1].text, "Fix it");
            turn.live.apply(ended());
            assert_eq!(turn.live_step(folder()), None);
        }

        #[test]
        fn a_finished_step_keeps_its_reason_and_its_time() {
            let turn = after(vec![
                because(run("c1", ItemStatus::InProgress), "Check that it works"),
                finished(run("c1", ItemStatus::Completed)),
            ]);
            let facts = &turn.live.steps["c1"];
            assert_eq!(facts.reason, "Check that it works");
            assert!(facts.took().is_some());
        }

        #[test]
        fn a_running_command_s_output_grows_and_keeps_its_newest_part() {
            let grew = |more: String| {
                Followed::Live(LiveUpdate::OutputDelta {
                    turn_id: turn_id(),
                    item_id: "c1".into(),
                    delta: more,
                })
            };
            let output = |turn: &Turn| match &turn.live.parts[0] {
                Part::Command { output, .. } => output.clone(),
                other => panic!("not a command: {other:?}"),
            };
            let mut turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                grew("one ".into()),
                grew("two".into()),
            ]);
            assert_eq!(output(&turn), "one two");
            turn.live.apply(grew("é".repeat(40_000)));
            turn.live.apply(grew("the end".into()));
            assert!(output(&turn).len() < 40_000 && output(&turn).ends_with("the end"));
        }

        #[test]
        fn changed_lines_are_counted_only_when_the_whole_diff_is_known() {
            let edited = |text: &str, whole: usize| {
                let item = AgentItem::FileChanges {
                    id: "e1".into(),
                    status: ItemStatus::Completed,
                    changes: vec![FileChange {
                        path: "/work/a.rs".into(),
                        kind: FileChangeKind::Update { move_path: None },
                        diff: CappedText::new(text, whole),
                    }],
                };
                match &after(vec![finished(item)]).live.parts[0] {
                    Part::Changes { edits, .. } => edits.lines,
                    other => panic!("not an edit: {other:?}"),
                }
            };
            let diff = "@@ -1,2 +1,3 @@\n same\n-old\n+new\n+more\n";
            let counted = Lines::Counted {
                added: 2,
                removed: 1,
            };
            assert_eq!(edited(diff, 4_000), counted);
            assert_eq!(edited(diff, 20), Lines::Unknown);
            assert_eq!(edited("", 4_000), Lines::Unknown);
        }

        #[test]
        fn a_heading_stays_when_the_step_before_it_is_written_down_late() {
            let turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                thinks(Some("Planning the fix")),
                finished(run("c1", ItemStatus::Completed)),
            ]);
            assert_eq!(line(&turn), "Planning the fix");
        }

        #[test]
        fn a_step_that_waits_is_not_counted_as_done() {
            let turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                asks_for("c1"),
            ]);
            assert_eq!(line(&turn), "Waiting for your approval");
            assert!(rows(&turn).is_empty());
            assert_eq!(turn.waiting_approvals().len(), 1);
        }

        #[test]
        fn the_request_that_is_named_is_the_one_that_gets_the_answer() {
            let asks = |id: &str, command: &str| {
                let mut approval = approval_box::sample_command(command);
                approval.id = ApprovalId::new(id.into());
                sample_event(ThreadEventBody::ApprovalRequested { approval })
            };
            let turn = after(vec![asks("a1", "cargo test"), asks("a2", "cargo doc")]);
            assert_eq!(turn.live_request(), Some(ApprovalId::new("a1".into())));
            assert_eq!(
                turn.waiting_for(folder()),
                Some(WaitingFor::Permission("cargo test".into()))
            );
        }

        #[test]
        fn an_allowed_step_is_shown_once() {
            let mut turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                asks_for("c1"),
                decided(ApprovalDecision::AcceptForSession),
            ]);
            assert_eq!(line(&turn), "Running python -m unittest");
            assert!(rows(&turn).is_empty());
            turn.live.apply(finished(run("c1", ItemStatus::Completed)));
            turn.live.apply(ended());
            assert_eq!(rows(&turn), ["Ran python -m unittest Always allowed"]);
        }

        #[test]
        fn an_allowed_step_read_back_later_is_shown_once_too() {
            let turn = after(vec![
                asks_for("c1"),
                decided(ApprovalDecision::Accept),
                finished(run("c1", ItemStatus::Completed)),
                ended(),
            ]);
            assert_eq!(rows(&turn), ["Ran python -m unittest Allowed"]);
        }

        #[test]
        fn an_error_that_ends_the_turn_is_shown_once_and_not_as_a_quote() {
            let error = "windows sandbox failed: setup refresh had errors";
            let turn = after(vec![
                sample_event(ThreadEventBody::ProviderError {
                    turn_id: turn_id(),
                    message: error.into(),
                    will_retry: false,
                }),
                sample_event(ThreadEventBody::TurnCompleted {
                    turn_id: turn_id(),
                    outcome: TurnOutcome::Failed {
                        error: error.into(),
                    },
                    changes: kratos_protocol::TurnChanges::default(),
                    context: None,
                }),
            ]);
            let (shown, _) = turn.progress(folder());
            let trouble = crate::trouble::Trouble::of_the_agent(error.into());
            assert_eq!(shown, [Shown::Trouble { step: 0, trouble }]);
        }

        #[test]
        fn a_denied_step_never_says_it_ran() {
            let turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                asks_for("c1"),
                decided(ApprovalDecision::Decline),
                finished(run("c1", ItemStatus::Declined)),
                ended(),
            ]);
            assert_eq!(rows(&turn), ["Denied python -m unittest"]);
        }

        #[test]
        fn only_steps_that_happened_are_counted() {
            let turn = after(vec![
                finished(run("c1", ItemStatus::Failed)),
                finished(run("c2", ItemStatus::Declined)),
                finished(edit("e1", ItemStatus::Failed)),
                started(run("c3", ItemStatus::InProgress)),
                ended(),
            ]);
            assert_eq!(
                rows(&turn),
                [
                    "Ran python -m unittest",
                    "Not allowed: python -m unittest",
                    "Could not edit src/convert.py",
                    "Did not finish python -m unittest",
                ]
            );
            let (shown, _) = turn.progress(folder());
            assert_eq!(said_of(&shown), "ran 1 command");
        }

        #[test]
        fn a_step_claude_announces_is_the_step_it_is_on_until_it_thinks_again() {
            let read = AgentItem::Other {
                id: "t1".into(),
                provider_type: "tool_use:Read".into(),
                target: Some("/work/src/convert.py".into()),
            };
            let mut turn = after(vec![finished(read)]);
            assert_eq!(line(&turn), "Reading src/convert.py");
            assert!(rows(&turn).is_empty());
            turn.live.apply(thinks(None));
            assert_eq!(line(&turn), "Thinking");
            assert_eq!(rows(&turn), ["Read src/convert.py"]);
        }
    }
}
