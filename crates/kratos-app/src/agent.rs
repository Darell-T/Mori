use std::{cmp::Ordering, path::Path, rc::Rc, sync::Arc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, Div, ElementId, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Transformation,
    Window, div, percentage, px,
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
        End, Lines, Live, Moment, Note, Part, QuestionStage, StepFacts, StepState, Trouble,
        WorkClock,
    },
    markdown::{self, Passage, Scope},
    motion,
    plan::{PlanStage, Proposal, StartedBy},
    proof::CheckedWork,
    proof_line::ProofAct,
    review::{ReviewAct, ShownReview},
    text_size::scaled,
    theme,
    thinking::PastThought,
    ui::{self, Fold},
};

pub(crate) mod command_row;
mod now;
mod steps;
mod view;
pub(crate) use now::clock_words;
pub(crate) use steps::{in_two_units, lines_changed};
pub(crate) use view::*;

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
    fn counts_targets(self) -> bool {
        matches!(self, Self::Read | Self::Changed | Self::Page)
    }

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
    Thought {
        step: usize,
        past: PastThought,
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
    Text(SharedString),
    Trouble {
        step: usize,
        trouble: Trouble,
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
}

impl Shown {
    fn is_work(&self) -> bool {
        matches!(self, Self::Thought { .. } | Self::Call(_))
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
    let calls: Vec<_> = calls.filter(|call| happened(call.tool, call.end)).collect();
    let count = |tool: Tool| {
        let matching = calls.iter().filter(|call| call.tool == tool);
        if !tool.counts_targets() {
            return matching.count();
        }
        let mut targets: Vec<_> = matching.map(|call| &call.target).collect();
        targets.sort_unstable();
        targets.dedup();
        targets.len()
    };
    let phrase = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(one.to_owned()),
        _ => Some(many.replace('#', &count.to_string())),
    };
    let parts: Vec<String> = [
        phrase(count(Tool::Search), "searched once", "searched # times"),
        phrase(count(Tool::Read), "read 1 file", "read # files"),
        phrase(count(Tool::Changed), "edited 1 file", "edited # files"),
        phrase(count(Tool::Run), "ran 1 command", "ran # commands"),
        phrase(count(Tool::Other), "used 1 tool", "used # tools"),
        phrase(count(Tool::Page), "read 1 web page", "read # web pages"),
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
    pub(crate) live: Box<Live>,
    stop: StopAsk,
    open: Vec<usize>,
    steps: StepsFold,
    pub(crate) checked: Option<Box<CheckedWork>>,
    pub(crate) review: Option<Box<ShownReview>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StopAsk {
    #[default]
    NotAsked,
    Stopping,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StepsFold {
    #[default]
    Folded,
    Open,
    AlwaysOpen,
}

impl Turn {
    pub(crate) fn live() -> Self {
        Self {
            live: Box::new(Live::new()),
            stop: StopAsk::NotAsked,
            open: Vec::new(),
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

    fn fold_of(&self, step: usize) -> Fold {
        Fold::of(self.is_step_open(step))
    }

    pub(crate) fn is_step_open(&self, step: usize) -> bool {
        self.open.contains(&step)
    }

    fn progress(&self, folder: &Path) -> (Vec<Shown>, Status) {
        let status = self.status();
        (shown_parts(&self.live, status, folder), status)
    }

    fn hold_back_new_words(&self, shown: &mut [Shown]) {
        let newest = shown.iter_mut().rev().find_map(|shown| match shown {
            Shown::Text(text) => Some(text),
            _ => None,
        });
        if let Some(text) = newest {
            let end = self.live.shown_of(text);
            if end < text.len() {
                *text = text[..end].to_owned().into();
            }
        }
    }

    pub(crate) fn is_working(&self) -> bool {
        self.status() == Status::Working
    }

    pub(crate) fn is_thinking(&self) -> bool {
        self.is_working() && self.live.is_thinking()
    }

    fn holds_back_first_word(&self) -> bool {
        self.is_working() && self.live.is_before_first_word()
    }

    pub(crate) fn status(&self) -> Status {
        match &self.live.end {
            Some(End::Done | End::Failed | End::NotSent) => Status::Done,
            Some(End::Stopped) => Status::Stopped,
            None if self.stop != StopAsk::NotAsked => Status::Stopped,
            None if self.live.waiting() => Status::Waiting,
            None => Status::Working,
        }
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
        if self.stop != StopAsk::NotAsked {
            return None;
        }
        self.live.open_question()
    }

    pub(crate) fn stop(&mut self) {
        if matches!(self.status(), Status::Working | Status::Waiting) {
            self.stop = StopAsk::Stopping;
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stop == StopAsk::Stopping && self.live.end.is_none()
    }

    pub(crate) fn nothing_left_to_stop(&mut self) {
        if self.is_stopping() {
            self.stop = StopAsk::Stopped;
        }
    }

    pub(crate) fn could_not_stop(&mut self) -> bool {
        let is_still_working = self.is_stopping();
        if is_still_working {
            self.stop = StopAsk::NotAsked;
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
        let from = &mut self.live.plan_step_from;
        *from += usize::from(*from >= at);
    }

    pub(crate) fn put_answer_last(&mut self, id: &QuestionId) {
        let Some(from) = self
            .live
            .parts
            .iter()
            .position(|part| {
                matches!(part, Part::Questions { id: own, stage: QuestionStage::Asking(_) } if own == id)
            })
        else {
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
        if self.live.plan_step_from > from {
            self.live.plan_step_from -= 1;
        }
    }

    pub(crate) fn toggle(&mut self, step: usize) {
        crate::ui::toggle_item(&mut self.open, step);
    }

    pub(crate) fn fold_or_unfold(&mut self) {
        self.steps = match self.steps {
            StepsFold::Folded => StepsFold::Open,
            StepsFold::Open => StepsFold::Folded,
            StepsFold::AlwaysOpen => StepsFold::AlwaysOpen,
        };
    }

    fn running_call(&self, folder: &Path) -> Option<Call> {
        if self.status() != Status::Working {
            return None;
        }
        let step = self.live.step_on_now()?;
        let part = &self.live.parts[step];
        let call = call_of(&self.live, step, (part.step_id()?, part), folder)?;
        Some(Call {
            end: StepEnd::Running,
            ..call
        })
    }

    fn long_thought(&self) -> Option<std::time::Duration> {
        let thought = self.live.thinking.thought.worth_a_line();
        thought.filter(|_| !self.live.has_named_thoughts())
    }

    fn steps_are_open(&self) -> bool {
        matches!(self.steps, StepsFold::Open | StepsFold::AlwaysOpen)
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
            icon: Some(step.tool.icon()),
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

    pub(crate) fn live_step(&self, folder: &Path) -> Option<LiveStep> {
        let (words, pace) = match (self.status(), self.now(folder)) {
            _ if self.is_stopping() => ("Stopping…".to_owned(), Pace::Stopping),
            (Status::Done | Status::Stopped, _) => return None,
            (_, Some(now)) => (format!("{} {}", now.words, now.target), now.pace),
            (_, None) => (String::new(), Pace::Working),
        };
        Some(LiveStep {
            words: words.trim().to_owned().into(),
            pace,
            clock: self.live.clock,
            todos: self.live.todos.clone(),
        })
    }

    pub(crate) fn doing(&self, folder: &Path) -> SharedString {
        let words = self.live_step(folder).map(|step| step.words);
        words.filter(|words| !words.is_empty()).unwrap_or_else(|| {
            let has_worked = self.live.parts.iter().any(|part| part.step_id().is_some());
            if has_worked {
                "Finishing up…".into()
            } else {
                "Thinking".into()
            }
        })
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

    pub(crate) fn passages(
        &self,
        entry: usize,
        files: &ProjectFileLinks,
        folder: &Path,
    ) -> Vec<Passage> {
        self.progress(folder)
            .0
            .into_iter()
            .enumerate()
            .flat_map(|(index, shown)| match shown {
                Shown::Text(text) => markdown::replied(&text, (entry, index), files),
                Shown::Said { note, .. } => {
                    markdown::typed_words(&note.text, (entry, index), files)
                }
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
                    .words(Fold::of(self.is_step_open(step)), (entry, index))
                    .into_iter()
                    .map(|(id, words)| Passage::plain(id, words.as_ref()))
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StepWords {
    pub(crate) now: SharedString,
    pub(crate) before: SharedString,
    pub(crate) target: SharedString,
    pub(crate) icon: Option<Icon>,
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
    Stopping,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Now {
    words: SharedString,
    target: SharedString,
    pace: Pace,
}

impl Now {
    fn working(words: SharedString, target: SharedString) -> Self {
        Self {
            words,
            target,
            pace: Pace::Working,
        }
    }
}

fn working_line(live: &Live, folder: &Path) -> Option<Now> {
    match live.moment_now() {
        Moment::Replying => None,
        Moment::Starting if !live.has_only_heard() && live.step_on_now().is_none() => None,
        Moment::Thinking {
            heading: Some(words),
        }
        | Moment::OnHook { label: words } => Some(Now::working(words, SharedString::default())),
        Moment::Compacting => Some(Now {
            words: "Compacting".into(),
            target: SharedString::default(),
            pace: Pace::Compacting,
        }),
        Moment::Starting | Moment::Thinking { heading: None } | Moment::OnStep { .. } => {
            Some(step_line(live, folder))
        }
    }
}

fn step_line(live: &Live, folder: &Path) -> Now {
    let step = live.step_on_now();
    if let Some(reason) = step.and_then(|step| reason_for(live, step)) {
        return Now::working(reason, SharedString::default());
    }
    let waits_for = step
        .filter(|&step| is_told_by_a_message(live, step))
        .and_then(|_| unanswered(live));
    if let Some(helpers) = waits_for {
        return Now::working("Waiting for".into(), helpers);
    }
    match step.and_then(|step| step_of(&live.parts[step], folder)) {
        Some(step) => Now::working(step.tool.running().into(), step.target),
        None => Now::working("Thinking".into(), SharedString::default()),
    }
}

fn reason_for(live: &Live, step: usize) -> Option<SharedString> {
    let id = live.parts[step].step_id()?;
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

fn shown_parts(live: &Live, status: Status, folder: &Path) -> Vec<Shown> {
    let on_now = (status == Status::Working)
        .then(|| live.step_on_now())
        .flatten();
    live.parts
        .iter()
        .enumerate()
        .filter(|&(step, _)| on_now != Some(step))
        .filter_map(|(step, part)| part_row(live, step, part, folder))
        .map(|shown| settled(shown, status))
        .collect()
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
            return call_of(live, step, (id, part), folder).map(Shown::Call);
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
        Part::Thought(past) => Shown::Thought {
            step,
            past: past.clone(),
        },
    })
}

fn call_of(live: &Live, step: usize, (id, part): (&str, &Part), folder: &Path) -> Option<Call> {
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
    Some(Call {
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
    })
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

    fn a_thought() -> Shown {
        Shown::Thought {
            step: 0,
            past: PastThought {
                words: "Comparing the two".into(),
                took: std::time::Duration::from_secs(2),
            },
        }
    }

    fn said_of(run: &[Shown]) -> String {
        counted(run.iter().filter_map(|step| match step {
            Shown::Call(call) => Some(call),
            _ => None,
        }))
    }

    #[test]
    fn thinking_and_tool_calls_in_a_row_make_one_run() {
        let grouped = runs(vec![
            a_thought(),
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
    fn a_run_heading_counts_its_calls_in_words() {
        let run = [a_thought(), call(Tool::Run, "cargo test", 1)];
        assert_eq!(said_of(&run), "ran 1 command");
    }

    #[test]
    fn a_run_heading_counts_each_file_once() {
        let run = [
            call(Tool::Read, "main.rs", 0),
            call(Tool::Read, "main.rs", 1),
            call(Tool::Read, "lib.rs", 2),
        ];
        assert_eq!(said_of(&run), "read 2 files");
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
        assert!(shown.is_empty(), "{shown:?}");
        let step = Turn::live().live_step(Path::new(""));
        assert_eq!(step.expect("it works").words, "Thinking");
    }

    mod steps {
        use kratos_api_client::Followed;
        use kratos_protocol::{
            ActiveHook, AgentItem, ApprovalId, CappedText, FileChange, FileChangeKind, HookId,
            HookState, ItemStatus, LiveUpdate, ReplySoFar, ThreadEventBody, TurnId, TurnOutcome,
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
                thought_ms: 0,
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
                .filter(|shown| !matches!(shown, Shown::Thought { .. }))
                .map(described)
                .collect()
        }

        #[test]
        fn what_it_is_doing_always_has_words() {
            let mut turn = Turn::live();
            let writes = || {
                Followed::Live(LiveUpdate::ReplyDelta {
                    turn_id: turn_id(),
                    item_id: "reply".into(),
                    delta: "All done".into(),
                })
            };
            turn.live.apply(writes());
            assert_eq!(turn.doing(folder()), "Thinking");
            let mut turn = Turn::live();
            turn.live.apply(started(run("c1", ItemStatus::InProgress)));
            assert_eq!(turn.doing(folder()), "Running python -m unittest");
            turn.live.apply(finished(run("c1", ItemStatus::Completed)));
            turn.live.apply(writes());
            assert_eq!(turn.doing(folder()), "Finishing up…");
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

        const STOP_HOOK: &str = "Running your stop hook…";
        const LINT: &str = "Running your lint…";

        fn hook_of(turn: &str, id: &str, state: HookState) -> Followed {
            Followed::Live(LiveUpdate::Hook {
                turn_id: TurnId::new(turn.into()),
                hook_id: HookId::new(id.into()),
                state,
            })
        }

        fn hook_runs(id: &str, label: &str) -> Followed {
            let label = label.into();
            hook_of("turn", id, HookState::Running { label })
        }

        fn hook_ends(id: &str) -> Followed {
            hook_of("turn", id, HookState::Finished)
        }

        fn replies(text: &str) -> Followed {
            Followed::Live(LiveUpdate::ReplyDelta {
                turn_id: turn_id(),
                item_id: "m1".into(),
                delta: text.into(),
            })
        }

        fn missed(hooks: Vec<ActiveHook>) -> Followed {
            Followed::Live(LiveUpdate::Snapshot {
                turn_id: turn_id(),
                replies: vec![ReplySoFar {
                    item_id: "m1".into(),
                    text: "Done.".into(),
                }],
                hooks,
            })
        }

        #[test]
        fn a_running_hook_is_work_until_it_or_the_turn_ends() {
            for ends in [hook_ends("h1"), ended()] {
                let mut turn = after(vec![replies("Done."), hook_runs("h1", STOP_HOOK)]);
                let step = turn.live_step(folder()).expect("the hook runs");
                assert_eq!((step.words.as_ref(), step.pace), (STOP_HOOK, Pace::Working));
                assert!(turn.live.apply(ends));
                assert_eq!(line(&turn), "");
            }
        }

        #[test]
        fn hooks_side_by_side_stay_shown_until_the_last_one_ends() {
            let mut turn = after(vec![
                started(run("c1", ItemStatus::InProgress)),
                hook_runs("h1", STOP_HOOK),
                hook_runs("h2", LINT),
            ]);
            assert_eq!(line(&turn), LINT);
            turn.live.apply(hook_ends("h2"));
            assert_eq!(line(&turn), STOP_HOOK);
            assert!(!turn.live.apply(hook_ends("h2")), "it ended already");
            turn.live.apply(hook_ends("h1"));
            assert_eq!(line(&turn), "Running python -m unittest");
        }

        #[test]
        fn new_words_and_a_reconnect_drop_hooks_that_are_over() {
            let hooks = || vec![hook_runs("h1", STOP_HOOK), hook_runs("h2", LINT)];
            let mut turn = after(hooks());
            turn.live.apply(replies("One more thing"));
            assert_eq!(line(&turn), "");

            let mut turn = after(hooks());
            turn.live.apply(missed(vec![ActiveHook {
                hook_id: HookId::new("h1".into()),
                label: STOP_HOOK.into(),
            }]));
            assert_eq!(line(&turn), STOP_HOOK);
            turn.live.apply(Followed::Live(LiveUpdate::Snapshot {
                turn_id: turn_id(),
                replies: Vec::new(),
                hooks: Vec::new(),
            }));
            assert_eq!(line(&turn), "");
        }

        #[test]
        fn a_hook_of_another_turn_is_not_shown() {
            let mut turn = Turn::live();
            turn.live.turn = Some(turn_id());
            let label = STOP_HOOK.into();
            let late = hook_of("before", "h1", HookState::Running { label });
            assert!(!turn.live.apply(late));
            assert_eq!(line(&turn), "Thinking");
        }

        #[test]
        fn a_stop_shows_at_once_and_a_failed_one_gives_the_line_back() {
            let mut turn = after(vec![hook_runs("h1", STOP_HOOK)]);
            turn.stop();
            let step = turn.live_step(folder()).expect("it is still stopping");
            assert_eq!(
                (step.words.as_ref(), step.pace),
                ("Stopping…", Pace::Stopping)
            );
            assert!(turn.could_not_stop());
            assert_eq!(line(&turn), STOP_HOOK);
            turn.stop();
            turn.live.apply(ended());
            assert_eq!(turn.live_step(folder()), None);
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
                    thought_ms: 0,
                }),
            ]);
            let (shown, _) = turn.progress(folder());
            let trouble = Trouble::of_the_agent(error.into());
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
