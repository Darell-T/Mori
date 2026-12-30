use std::{
    cell::Cell,
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui::SharedString;
use kratos_api_client::Followed;
use kratos_protocol::{
    ActiveHook, AgentItem, Approval, ApprovalDecision, ApprovalId, AskedIn, CommandPurpose,
    FileChange, HelperId, HookId, HookState, ItemStatus, LiveUpdate, MessageStatus, PauseReason,
    QuestionId, ReplySoFar, ThreadEvent, ThreadEventBody, Todo, TodoStatus, TurnId, TurnOutcome,
};
use kratos_test_runs::ProgressCounter;

pub(crate) use crate::trouble::Trouble;
use crate::{
    answers::{AnswerSheet, AnsweredBy, Decision},
    compacted::{CompactEnd, ContextSize},
    diff::{Diff, Line},
    helpers::{Receipt, Talk, TalkKind},
    motion,
    plan::{PlanStage, Proposal},
    provider::{Model, Provider},
    reveal::{Fading, Reveal},
    test_runs::{AgentsTests, keep_end},
    thinking::{PastThought, Thinking},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuestionStage {
    Asking(AnswerSheet),
    SendingSoon(AnswerSheet),
    Answered(Vec<Decision>),
    AnsweredInMessage(Vec<Decision>),
    Withdrawn,
    Replaced(AnswerSheet),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepState {
    Running,
    Done,
    Failed,
    Refused,
}

impl From<ItemStatus> for StepState {
    fn from(status: ItemStatus) -> Self {
        match status {
            ItemStatus::InProgress => Self::Running,
            ItemStatus::Completed => Self::Done,
            ItemStatus::Failed => Self::Failed,
            ItemStatus::Declined => Self::Refused,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Moment {
    Starting,
    Thinking { heading: Option<SharedString> },
    Compacting,
    OnStep { id: String },
    OnHook { label: SharedString },
    Replying,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub(crate) text: SharedString,
    pub(crate) files: Vec<SharedString>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lines {
    #[default]
    Unknown,
    Counted {
        added: usize,
        removed: usize,
    },
}

impl Lines {
    pub(crate) fn and(self, more: Self) -> Self {
        match (self, more) {
            (
                Self::Counted { added, removed },
                Self::Counted {
                    added: more_added,
                    removed: more_removed,
                },
            ) => Self::Counted {
                added: added + more_added,
                removed: removed + more_removed,
            },
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Edits {
    pub(crate) files: Vec<String>,
    pub(crate) diff: SharedString,
    pub(crate) lines: Lines,
}

impl Edits {
    fn read(changes: &[FileChange]) -> Self {
        let diffs: Vec<Diff> = changes.iter().map(Diff::of).collect();
        let is_whole = |change: &FileChange| {
            change.diff.omitted_bytes == 0 && !change.diff.text.trim().is_empty()
        };
        let (added, removed) = diffs.iter().map(Diff::counts).fold(
            (0, 0),
            |(added, removed), (more_added, more_removed)| {
                (added + more_added, removed + more_removed)
            },
        );
        Self {
            files: changes.iter().map(|change| change.path.clone()).collect(),
            diff: diffs
                .iter()
                .map(shown_diff)
                .collect::<Vec<_>>()
                .join("\n…\n")
                .into(),
            lines: if changes.iter().all(is_whole) {
                Lines::Counted { added, removed }
            } else {
                Lines::Unknown
            },
        }
    }
}

fn shown_diff(diff: &Diff) -> String {
    let hunks = diff.hunks.iter().map(|hunk| {
        let lines = hunk.lines.iter().map(|line| match line {
            Line::Same(text) => format!(" {text}"),
            Line::Removed(text) => format!("-{text}"),
            Line::Added(text) => format!("+{text}"),
        });
        lines.collect::<Vec<_>>().join("\n")
    });
    hunks.collect::<Vec<_>>().join("\n…\n")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StepTime {
    #[default]
    Unknown,
    Since(SystemTime),
    Took(Duration),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StepFacts {
    pub(crate) reason: SharedString,
    pub(crate) time: StepTime,
}

impl StepFacts {
    pub(crate) fn took(&self) -> Option<Duration> {
        match self.time {
            StepTime::Took(took) => Some(took),
            StepTime::Unknown | StepTime::Since(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Said(Note),
    Reply {
        id: String,
        text: String,
    },
    Command {
        id: String,
        command: String,
        purpose: CommandPurpose,
        output: String,
        exit_code: Option<i32>,
        state: StepState,
    },
    Changes {
        id: String,
        edits: Edits,
        state: StepState,
    },
    Ask {
        approval: Approval,
        decided: Option<ApprovalDecision>,
    },
    Questions {
        id: QuestionId,
        stage: QuestionStage,
    },
    Used {
        id: String,
        tool: SharedString,
        target: Option<String>,
    },
    Plan {
        id: String,
        plan: Box<Proposal>,
        stage: PlanStage,
    },
    Trouble(Trouble),
    Compacted(CompactEnd),
    Talk(Talk),
    Thought(PastThought),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    Stopped,
    Failed,
    NotSent,
}

pub(crate) fn context_used(followed: &Followed) -> Option<ContextSize> {
    let usage = match followed {
        Followed::Live(LiveUpdate::Context { usage, .. }) => usage,
        Followed::Event(event) => match &event.event {
            ThreadEventBody::TurnCompleted {
                context: Some(usage),
                ..
            } => usage,
            _ => return None,
        },
        Followed::Live(_) => return None,
    };
    ContextSize::of(usage)
}

pub(crate) fn turn_of(followed: &Followed) -> Option<&TurnId> {
    match followed {
        Followed::Live(
            LiveUpdate::ReplyDelta { turn_id, .. }
            | LiveUpdate::Snapshot { turn_id, .. }
            | LiveUpdate::ItemStarted { turn_id, .. }
            | LiveUpdate::Thinking { turn_id, .. }
            | LiveUpdate::OutputDelta { turn_id, .. }
            | LiveUpdate::Todos { turn_id, .. }
            | LiveUpdate::Compacting { turn_id }
            | LiveUpdate::Hook { turn_id, .. },
        ) => Some(turn_id),
        Followed::Event(event) => match &event.event {
            ThreadEventBody::ItemCompleted { turn_id, .. }
            | ThreadEventBody::TurnCompleted { turn_id, .. }
            | ThreadEventBody::ProviderError { turn_id, .. } => Some(turn_id),
            _ => None,
        },
        Followed::Live(_) => None,
    }
}

pub(crate) fn edited_file(followed: &Followed) -> Option<&str> {
    let Followed::Event(event) = followed else {
        return None;
    };
    match &event.event {
        ThreadEventBody::ItemCompleted {
            item:
                AgentItem::FileChanges {
                    changes,
                    status: ItemStatus::Completed,
                    ..
                },
            ..
        } => changes.last().map(|change| change.path.as_str()),
        _ => None,
    }
}

pub(crate) fn may_change_files(followed: &Followed) -> bool {
    let ends_a_turn = matches!(
        followed,
        Followed::Event(event) if matches!(event.event, ThreadEventBody::TurnCompleted { .. })
    );
    ends_a_turn || edited_file(followed).is_some()
}

pub(crate) fn finishes_a_plan(followed: &Followed) -> bool {
    matches!(
        followed,
        Followed::Event(event) if matches!(
            event.event,
            ThreadEventBody::ItemCompleted {
                item: AgentItem::Plan { .. },
                ..
            }
        )
    )
}

pub(crate) fn plan_as_reply(followed: Followed) -> Followed {
    match followed {
        Followed::Event(ThreadEvent {
            event:
                ThreadEventBody::ItemCompleted {
                    turn_id,
                    item: AgentItem::Plan { id, text },
                    ..
                },
            thread_id,
            seq,
            at,
        }) => Followed::Event(ThreadEvent {
            event: ThreadEventBody::ItemCompleted {
                turn_id,
                item: AgentItem::Message { id, text },
                reason: None,
            },
            thread_id,
            seq,
            at,
        }),
        other => other,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Replies {
    count: usize,
    last: usize,
}

pub(crate) struct Live {
    pub(crate) clock: WorkClock,
    pub(crate) turn: Option<TurnId>,
    pub(crate) moment: Moment,
    pub(crate) parts: Vec<Part>,
    pub(crate) steps: HashMap<String, StepFacts>,
    pub(crate) todos: Arc<[Todo]>,
    pub(crate) plan_step_from: usize,
    pub(crate) end: Option<End>,
    pub(crate) thinking: Thinking,
    reveal: Cell<Reveal>,
    hooks: Vec<ActiveHook>,
    tests: Box<AgentsTests>,
}

impl Live {
    pub(crate) fn new() -> Self {
        Self {
            clock: WorkClock::default(),
            turn: None,
            moment: Moment::Starting,
            parts: Vec::new(),
            steps: HashMap::new(),
            todos: Arc::default(),
            plan_step_from: 0,
            end: None,
            thinking: Thinking::starting(),
            reveal: Cell::default(),
            hooks: Vec::new(),
            tests: Box::default(),
        }
    }

    pub(crate) fn apply(&mut self, followed: Followed) -> bool {
        if self.end.is_some() {
            if let Followed::Event(event) = &followed
                && matches!(event.event, ThreadEventBody::ThreadResumed)
                && self.end == Some(End::Failed)
            {
                self.end = None;
                return true;
            }
            return false;
        }
        self.note_step(&followed);
        self.note_first_output(&followed);
        match followed {
            Followed::Live(update) => self.update(update),
            Followed::Event(event) => {
                let at = event.at.instant();
                let changed = self.event(event.event);
                if self.waiting() {
                    self.clock.pause(at);
                } else {
                    self.clock.go_on(at);
                }
                if self.end.is_some() {
                    self.clock.stop(at);
                }
                changed
            }
        }
    }

    fn note_step(&mut self, followed: &Followed) {
        let (item, reason, finished, at) = match followed {
            Followed::Live(LiveUpdate::ItemStarted { item, reason, .. }) => {
                (item, reason, false, SystemTime::now())
            }
            Followed::Event(event) => match &event.event {
                ThreadEventBody::ItemCompleted { item, reason, .. } => {
                    (item, reason, true, event.at.instant())
                }
                ThreadEventBody::ApprovalDecided { approval_id, .. } => {
                    self.time_step_from(approval_id, event.at.instant());
                    return;
                }
                _ => return,
            },
            Followed::Live(_) => return,
        };
        self.time_step(item, reason.as_deref(), finished, at);
    }

    fn note_first_output(&mut self, followed: &Followed) {
        let thought = &mut self.thinking.thought;
        match followed {
            Followed::Live(LiveUpdate::ReplyDelta { delta, .. }) if delta.is_empty() => {}
            Followed::Live(LiveUpdate::ReplyDelta { .. } | LiveUpdate::ItemStarted { .. }) => {
                thought.ended(SystemTime::now());
            }
            Followed::Live(LiveUpdate::Snapshot { replies, .. }) if !replies.is_empty() => {
                thought.missed();
            }
            Followed::Live(_) => {}
            Followed::Event(event) => match &event.event {
                ThreadEventBody::ItemCompleted { item, .. } => match moment_of(item, true) {
                    Some(StepMove::Began(_)) => thought.ended(event.at.instant()),
                    Some(StepMove::Ended(_)) | None => thought.missed(),
                },
                ThreadEventBody::TurnCompleted { thought_ms, .. } => thought.recorded(*thought_ms),
                _ => {}
            },
        }
    }

    pub(crate) fn began(&mut self, at: SystemTime) {
        self.clock.start(at);
        self.thinking.thought.began(at);
    }

    fn keep_thought(&mut self, next: Option<&SharedString>) {
        let past = self.thinking.past(next, SystemTime::now());
        self.parts.extend(past.map(Part::Thought));
    }

    pub(crate) fn has_named_thoughts(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Thought(_)))
    }

    fn think(&mut self, heading: Option<SharedString>) {
        self.keep_thought(heading.as_ref());
        if !matches!(self.moment, Moment::Starting | Moment::Thinking { .. }) {
            self.thinking.again();
        }
        self.thinking.about(heading.clone(), SystemTime::now());
        self.moment = Moment::Thinking { heading };
    }

    pub(crate) fn has_only_heard(&self) -> bool {
        self.parts
            .iter()
            .all(|part| matches!(part, Part::Said(_) | Part::Talk(_)))
    }

    pub(crate) fn is_thinking(&self) -> bool {
        match self.moment_now() {
            Moment::Thinking { .. } => true,
            Moment::Starting => self.has_only_heard(),
            Moment::Compacting
            | Moment::OnStep { .. }
            | Moment::OnHook { .. }
            | Moment::Replying => false,
        }
    }

    pub(crate) fn step(
        &mut self,
        item: AgentItem,
        reason: Option<String>,
        at: SystemTime,
    ) -> Option<String> {
        self.time_step(&item, reason.as_deref(), true, at);
        let id = match moment_of(&item, true) {
            Some(StepMove::Began(id) | StepMove::Ended(id)) => Some(id),
            None => None,
        };
        self.item(item, true);
        id
    }

    pub(crate) fn helper_runs_on(
        &mut self,
        id: &HelperId,
        (agent, model): (Provider, Option<Model>),
    ) {
        for part in &mut self.parts {
            if let Part::Talk(talk) = part
                && talk.helper == *id
                && talk.kind != TalkKind::Heard
            {
                talk.agent = agent;
                talk.model = model;
            }
        }
    }

    pub(crate) fn helper_finished(&mut self, id: &HelperId, receipt: Receipt) -> bool {
        let reply = self.parts.iter_mut().rev().find_map(|part| match part {
            Part::Talk(talk) if talk.helper == *id && talk.kind == TalkKind::Replied => Some(talk),
            _ => None,
        });
        let Some(reply) = reply else {
            return false;
        };
        reply.kind = TalkKind::Finished;
        reply.receipt = receipt;
        true
    }

    pub(crate) fn steps_done(&self) -> usize {
        self.parts
            .iter()
            .filter(|part| part.step_id().is_some() && !part.is_running())
            .count()
    }

    pub(crate) fn talk(&mut self, talk: Talk) {
        let unworded = self.parts.iter_mut().rev().find_map(|part| match part {
            Part::Talk(asked)
                if asked.helper == talk.helper
                    && asked.kind == TalkKind::Asked
                    && asked.text.is_empty() =>
            {
                Some(asked)
            }
            _ => None,
        });
        match unworded {
            Some(asked) if talk.kind == TalkKind::Asked => asked.text = talk.text,
            _ => self.parts.push(Part::Talk(talk)),
        }
    }

    fn time_step(
        &mut self,
        item: &AgentItem,
        reason: Option<&str>,
        finished: bool,
        at: SystemTime,
    ) {
        let (id, has_ended) = match moment_of(item, finished) {
            Some(StepMove::Began(id)) => (id, false),
            Some(StepMove::Ended(id)) => (id, true),
            None => return,
        };
        let facts = self.steps.entry(id).or_default();
        if let Some(reason) = reason {
            facts.reason = reason.to_owned().into();
        }
        facts.time = match (facts.time, has_ended) {
            (StepTime::Unknown, false) => StepTime::Since(at),
            (StepTime::Since(began), true) => {
                StepTime::Took(at.duration_since(began).unwrap_or_default())
            }
            (time, _) => time,
        };
    }

    fn time_step_from(&mut self, answered: &ApprovalId, at: SystemTime) {
        let step = self.parts.iter().find_map(|part| match part {
            Part::Ask { approval, .. } if approval.id == *answered => approval.item_id.clone(),
            _ => None,
        });
        if let Some(step) = step {
            self.steps.entry(step).or_default().time = StepTime::Since(at);
        }
    }

    fn output_grew(&mut self, step: &str, more: &str) -> bool {
        let Some(Part::Command { output, .. }) =
            self.parts.iter_mut().find(|part| part.id() == Some(step))
        else {
            return false;
        };
        output.push_str(more);
        keep_end(output);
        true
    }

    pub(crate) fn tests_of(&self, step: &str) -> Option<&ProgressCounter> {
        self.tests.counter_of(step)
    }

    fn todos_are(&mut self, todos: Arc<[Todo]>) {
        if step_of_the_plan(&self.todos) != step_of_the_plan(&todos) {
            self.plan_step_from = self.parts.len();
        }
        self.todos = todos;
    }

    pub(crate) fn moment_now(&self) -> Moment {
        self.hooks.last().map_or_else(
            || self.moment.clone(),
            |hook| Moment::OnHook {
                label: hook.label.clone().into(),
            },
        )
    }

    fn is_about(&self, turn: &TurnId) -> bool {
        self.turn.as_ref().is_none_or(|own| own == turn)
    }

    fn hook_moved_on(&mut self, turn: &TurnId, hook_id: HookId, state: HookState) -> bool {
        if !self.is_about(turn) {
            return false;
        }
        let before = self.hooks.len();
        self.hooks.retain(|hook| hook.hook_id != hook_id);
        match state {
            HookState::Running { label } => {
                self.hooks.push(ActiveHook { hook_id, label });
                true
            }
            HookState::Finished => self.hooks.len() != before,
        }
    }

    pub(crate) fn step_on_now(&self) -> Option<usize> {
        match &self.moment {
            Moment::OnStep { id } => self
                .parts
                .iter()
                .position(|part| part.id() == Some(id.as_str())),
            Moment::Starting => self.parts.iter().rposition(Part::is_running),
            Moment::Thinking { .. }
            | Moment::Compacting
            | Moment::OnHook { .. }
            | Moment::Replying => None,
        }
    }

    pub(crate) fn part_with_id(&self, wanted: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.id() == Some(wanted))
    }

    fn step_began(&mut self, id: String) {
        self.moment = Moment::OnStep { id };
    }

    fn step_ended(&mut self, ended: &str) {
        if !matches!(&self.moment, Moment::OnStep { id } if id == ended) {
            return;
        }
        let still_running = self
            .parts
            .iter()
            .rev()
            .find(|part| part.is_running())
            .and_then(Part::step_id)
            .map(str::to_owned);
        match still_running {
            Some(id) => self.step_began(id),
            None => self.think(None),
        }
    }

    pub(crate) fn fail(&mut self, trouble: Trouble) {
        self.hooks.clear();
        self.keep_thought(None);
        self.report(trouble);
        self.end = Some(End::Failed);
    }

    pub(crate) fn not_sent(&mut self, trouble: Trouble) {
        self.report(trouble);
        self.end = Some(End::NotSent);
    }

    pub(crate) fn report(&mut self, trouble: Trouble) {
        let is_known = self.parts.iter().any(|part| match part {
            Part::Trouble(known) => *known == trouble,
            Part::Compacted(CompactEnd::Failed(reason)) => {
                !reason.is_empty() && *reason == trouble.said
            }
            _ => false,
        });
        if !is_known {
            self.parts.push(Part::Trouble(trouble));
        }
    }

    pub(crate) fn compact_ended(&mut self, end: CompactEnd) {
        if let CompactEnd::Failed(reason) = &end {
            self.parts
                .retain(|part| !matches!(part, Part::Trouble(known) if known.said == *reason));
        }
        self.parts.push(Part::Compacted(end));
        if matches!(self.moment, Moment::Compacting | Moment::Starting) {
            self.think(None);
        }
    }

    pub(crate) fn failed_to_compact(&self, reason: &SharedString) -> bool {
        self.end.is_some()
            && self
                .parts
                .iter()
                .all(|part| matches!(part, Part::Trouble(known) if known.said == *reason))
    }

    pub(crate) fn only_compacted(&self) -> bool {
        !self.parts.is_empty()
            && self
                .parts
                .iter()
                .all(|part| matches!(part, Part::Compacted(_)))
    }

    pub(crate) fn waiting(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Ask { decided: None, .. }))
            || self
                .open_question()
                .is_some_and(|(_, sheet)| !sheet.is_answered_by_message())
    }

    pub(crate) fn open_question(&self) -> Option<(&QuestionId, &AnswerSheet)> {
        self.open_question_at().map(|(_, id, sheet)| (id, sheet))
    }

    fn open_question_at(&self) -> Option<(usize, &QuestionId, &AnswerSheet)> {
        self.parts
            .iter()
            .enumerate()
            .find_map(|(index, part)| match part {
                Part::Questions {
                    id,
                    stage: QuestionStage::Asking(sheet),
                } if self.end.is_none() || sheet.is_answered_by_message() => {
                    Some((index, id, sheet))
                }
                _ => None,
            })
    }

    pub(crate) fn last_reply(&self) -> Option<&str> {
        self.parts.iter().rev().find_map(|part| match part {
            Part::Reply { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }

    pub(crate) fn last_trouble(&self) -> Option<SharedString> {
        self.parts.iter().rev().find_map(|part| match part {
            Part::Trouble(trouble) => Some(trouble.in_short()),
            _ => None,
        })
    }

    pub(crate) fn plan(&self) -> Option<(&Proposal, PlanStage)> {
        self.parts.iter().rev().find_map(|part| match part {
            Part::Plan { plan, stage, .. } => Some((plan.as_ref(), *stage)),
            _ => None,
        })
    }

    pub(crate) fn settle_open_plan(&mut self, settled: PlanStage) {
        for part in &mut self.parts {
            if let Part::Plan { stage, .. } = part
                && *stage == PlanStage::Proposed
            {
                *stage = settled;
            }
        }
    }

    pub(crate) fn open_sheet_mut(&mut self) -> Option<&mut AnswerSheet> {
        let (index, _, _) = self.open_question_at()?;
        match &mut self.parts[index] {
            Part::Questions {
                stage: QuestionStage::Asking(sheet),
                ..
            } => Some(sheet),
            _ => None,
        }
    }

    pub(crate) fn question_stage_mut(&mut self, wanted: &QuestionId) -> Option<&mut QuestionStage> {
        self.parts.iter_mut().find_map(|part| match part {
            Part::Questions { id, stage } if id == wanted => Some(stage),
            _ => None,
        })
    }

    fn settle_question(&mut self, id: &QuestionId, settle: impl Fn(&AnswerSheet) -> QuestionStage) {
        if let Some(stage) = self.question_stage_mut(id)
            && let QuestionStage::Asking(sheet)
            | QuestionStage::SendingSoon(sheet)
            | QuestionStage::Replaced(sheet) = stage
        {
            *stage = settle(sheet);
        }
    }

    fn reply_grew(&mut self, item_id: String, delta: &str) {
        self.keep_thought(None);
        if !self.is_thinking() && self.part_with_id(&item_id).is_none() {
            self.thinking.again();
        }
        self.moment = Moment::Replying;
        self.hooks.clear();
        self.push_reply_delta(item_id, delta);
    }

    fn update(&mut self, update: LiveUpdate) -> bool {
        match update {
            LiveUpdate::ReplyDelta { item_id, delta, .. } => {
                self.reply_grew(item_id, &delta);
                true
            }
            LiveUpdate::Snapshot {
                turn_id,
                replies,
                hooks,
            } => self.catch_up(&turn_id, replies, hooks),
            LiveUpdate::ItemStarted { item, .. } => {
                self.tests.step_began(&item);
                self.item(item, false)
            }
            LiveUpdate::Thinking { heading, .. } => {
                self.think(heading.map(SharedString::from));
                true
            }
            LiveUpdate::OutputDelta { item_id, delta, .. } => {
                self.tests.output_grew(&item_id, &delta);
                self.output_grew(&item_id, &delta)
            }
            LiveUpdate::Todos { todos, .. } => {
                self.todos_are(todos.into());
                true
            }
            LiveUpdate::Compacting { .. } => {
                self.keep_thought(None);
                self.moment = Moment::Compacting;
                true
            }
            LiveUpdate::Hook {
                turn_id,
                hook_id,
                state,
            } => self.hook_moved_on(&turn_id, hook_id, state),
            LiveUpdate::Context { .. }
            | LiveUpdate::Waiting { .. }
            | LiveUpdate::TestsStarted { .. }
            | LiveUpdate::TestOutput { .. }
            | LiveUpdate::TestsEnded { .. } => false,
        }
    }

    fn catch_up(
        &mut self,
        turn: &TurnId,
        replies: Vec<ReplySoFar>,
        hooks: Vec<ActiveHook>,
    ) -> bool {
        self.hooks = if self.is_about(turn) {
            hooks
        } else {
            Vec::new()
        };
        for reply in replies {
            self.put_reply(reply.item_id, reply.text);
        }
        true
    }

    fn event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::ItemCompleted { item, .. } => self.item(item, true),
            ThreadEventBody::TurnCompleted { outcome, .. } => {
                self.finish(outcome);
                true
            }
            ThreadEventBody::ApprovalRequested { approval } => {
                self.keep_thought(None);
                self.parts.push(Part::Ask {
                    approval,
                    decided: None,
                });
                true
            }
            ThreadEventBody::ApprovalDecided {
                approval_id,
                decision,
            } => self.decide(&approval_id, decision),
            ThreadEventBody::ApprovalClosed { approval_id, .. } => {
                self.decide(&approval_id, ApprovalDecision::Cancel)
            }
            other => self.lifecycle_event(other),
        }
    }

    fn finish(&mut self, outcome: TurnOutcome) {
        self.hooks.clear();
        self.keep_thought(None);
        match outcome {
            TurnOutcome::Completed => self.end = Some(End::Done),
            TurnOutcome::Interrupted => self.end = Some(End::Stopped),
            TurnOutcome::Failed { error } => self.fail(Trouble::of_the_agent(error)),
        }
    }

    fn lifecycle_event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::ProviderError {
                message,
                will_retry: false,
                ..
            } => self.report(Trouble::of_the_agent(message)),
            ThreadEventBody::MessageStatusChanged {
                status: MessageStatus::Failed { error } | MessageStatus::Unknown { error },
                ..
            } => self.fail(Trouble::of_the_agent(error)),
            ThreadEventBody::ThreadPaused {
                reason: reason @ PauseReason::UsageLimit { .. },
            } => self.report(paused(reason)),
            ThreadEventBody::ThreadPaused { reason } => self.fail(paused(reason)),
            ThreadEventBody::ThreadResumed => self.end = None,
            other => return self.question_event(other),
        }
        true
    }

    pub(crate) fn question_event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::QuestionAsked { question } => {
                if let AskedIn::Reply { item_id } = &question.asked_in {
                    self.parts
                        .retain(|part| !matches!(part, Part::Reply { id, .. } if id == item_id));
                    self.replace_untouched_questions();
                }
                let answered_by = AnsweredBy::from(&question.asked_in);
                let sheet = AnswerSheet::new(question.items).answered_by(answered_by);
                self.parts.push(Part::Questions {
                    id: question.id,
                    stage: QuestionStage::Asking(sheet),
                });
            }
            ThreadEventBody::QuestionAnswered { question_id } => {
                self.settle_question(&question_id, |sheet| {
                    let decisions = sheet.decided_elsewhere();
                    if sheet.is_answered_by_message() {
                        QuestionStage::AnsweredInMessage(decisions)
                    } else {
                        QuestionStage::Answered(decisions)
                    }
                });
            }
            ThreadEventBody::QuestionClosed { question_id, .. } => {
                self.parts.retain(|part| {
                    !matches!(
                        part,
                        Part::Questions { id, stage: QuestionStage::Replaced(_) }
                            if *id == question_id
                    )
                });
                self.settle_question(&question_id, |_| QuestionStage::Withdrawn);
            }
            _ => return false,
        }
        true
    }

    fn replace_untouched_questions(&mut self) {
        for part in &mut self.parts {
            if let Part::Questions { stage, .. } = part
                && let QuestionStage::Asking(sheet) = stage
                && sheet.is_answered_by_message()
                && sheet.is_untouched()
            {
                *stage = QuestionStage::Replaced(sheet.clone());
            }
        }
    }

    pub(crate) fn replaced_questions(&self) -> impl Iterator<Item = &QuestionId> {
        self.parts.iter().filter_map(|part| match part {
            Part::Questions {
                id,
                stage: QuestionStage::Replaced(_),
            } => Some(id),
            _ => None,
        })
    }

    pub(crate) fn replies(&self) -> Replies {
        let texts = self.parts.iter().filter_map(|part| match part {
            Part::Reply { text, .. } => Some(text.len()),
            _ => None,
        });
        texts.fold(Replies::default(), |before, length| Replies {
            count: before.count + 1,
            last: length,
        })
    }

    pub(crate) fn reveal_from(&self, before: Replies) {
        let now = self.replies();
        let shown = if now.count == before.count {
            before.last
        } else {
            0
        };
        if self.end.is_none() && now != before {
            let reveal = self.reveal.get().words_arrived(shown, motion::instant());
            self.reveal.set(reveal);
        }
    }

    pub(crate) fn show_every_word(&self) {
        self.reveal.take();
    }

    pub(crate) fn is_revealing(&self) -> bool {
        self.end.is_none() && self.reveal.get().is_moving(self.replies().last)
    }

    pub(crate) fn is_before_first_word(&self) -> bool {
        self.moment_now() == Moment::Replying && self.reveal.get().is_before_first_word()
    }

    pub(crate) fn fading(&self) -> Option<Fading> {
        self.reveal.get().fading()
    }

    pub(crate) fn shown_of(&self, text: &str) -> usize {
        if self.end.is_some() {
            self.reveal.take();
            return text.len();
        }
        let reveal = self.reveal.get().moved(text, motion::instant());
        self.reveal.set(reveal);
        reveal.end_in(text)
    }

    fn push_reply_delta(&mut self, id: String, delta: &str) {
        if let Some(Part::Reply { text, .. }) = self
            .parts
            .iter_mut()
            .find(|part| matches!(part, Part::Reply { id: own, .. } if own == &id))
        {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Reply {
                id,
                text: delta.to_owned(),
            });
        }
    }

    fn put_reply(&mut self, id: String, text: String) {
        self.put(Part::Reply { id, text });
    }

    fn put(&mut self, part: Part) {
        let same = part
            .id()
            .and_then(|id| self.parts.iter_mut().find(|old| old.id() == Some(id)));
        match same {
            Some(old) => *old = part,
            None => self.parts.push(part),
        }
    }

    fn item(&mut self, item: AgentItem, finished: bool) -> bool {
        let moves_to = moment_of(&item, finished);
        if self.part_with_id(id_of(&item)).is_none() {
            self.keep_thought(None);
        }
        if !self.put_item(item, finished) {
            return false;
        }
        match moves_to {
            Some(StepMove::Began(id)) => self.step_began(id),
            Some(StepMove::Ended(id)) => self.step_ended(&id),
            None => {}
        }
        true
    }

    fn put_item(&mut self, item: AgentItem, finished: bool) -> bool {
        let part = match item {
            AgentItem::Message { id, text } => Part::Reply { id, text },
            AgentItem::Plan { .. } if !finished => return false,
            AgentItem::Plan { id, text } => Part::Plan {
                id,
                plan: Box::new(Proposal::read(text)),
                stage: PlanStage::Proposed,
            },
            AgentItem::Report { id, report } => Part::Reply {
                id,
                text: format!("```json\n{report:#}\n```"),
            },
            AgentItem::Command {
                id,
                command,
                purpose,
                status,
                output,
                exit_code,
                ..
            } => Part::Command {
                id,
                command,
                purpose,
                output: output.text,
                exit_code,
                state: step_state(status, finished),
            },
            AgentItem::FileChanges {
                id,
                status,
                changes,
            } => Part::Changes {
                id,
                edits: Edits::read(&changes),
                state: step_state(status, finished),
            },
            AgentItem::Other {
                id,
                provider_type,
                target,
            } => Part::Used {
                id,
                tool: provider_type
                    .strip_prefix(ANNOUNCED)
                    .unwrap_or(&provider_type)
                    .to_owned()
                    .into(),
                target,
            },
        };
        self.put(part);
        true
    }

    fn decide(&mut self, id: &ApprovalId, decision: ApprovalDecision) -> bool {
        let Some(Part::Ask { decided, approval }) = self
            .parts
            .iter_mut()
            .find(|part| matches!(part, Part::Ask { approval, .. } if approval.id == *id))
        else {
            return false;
        };
        let item_id = approval.item_id.clone();
        if decided.is_some() {
            return true;
        }
        *decided = Some(decision);
        let approved = match decision {
            ApprovalDecision::Accept | ApprovalDecision::AcceptForSession => item_id,
            ApprovalDecision::Decline | ApprovalDecision::Cancel => None,
        };
        match approved.filter(|id| self.part_with_id(id).is_some()) {
            Some(id) => self.step_began(id),
            None => self.think(None),
        }
        true
    }
}

fn id_of(item: &AgentItem) -> &str {
    match item {
        AgentItem::Message { id, .. }
        | AgentItem::Plan { id, .. }
        | AgentItem::Report { id, .. }
        | AgentItem::Command { id, .. }
        | AgentItem::FileChanges { id, .. }
        | AgentItem::Other { id, .. } => id,
    }
}

pub(crate) fn step_of_the_plan(todos: &[Todo]) -> Option<&Todo> {
    todos
        .iter()
        .find(|todo| todo.status == TodoStatus::InProgress)
}

fn step_state(status: ItemStatus, finished: bool) -> StepState {
    match status {
        ItemStatus::InProgress if finished => StepState::Done,
        status => status.into(),
    }
}

pub(crate) const KEPT_OUTPUT: usize = 16 * 1024;
const ANNOUNCED: &str = "tool_use:";

enum StepMove {
    Began(String),
    Ended(String),
}

fn moment_of(item: &AgentItem, finished: bool) -> Option<StepMove> {
    let (id, is_over) = match item {
        AgentItem::Command { id, .. } | AgentItem::FileChanges { id, .. } => (id, finished),
        AgentItem::Other {
            id, provider_type, ..
        } => (id, finished && !provider_type.starts_with(ANNOUNCED)),
        AgentItem::Message { .. } | AgentItem::Plan { .. } | AgentItem::Report { .. } => {
            return None;
        }
    };
    let moves = if is_over {
        StepMove::Ended
    } else {
        StepMove::Began
    };
    Some(moves(id.clone()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkClock {
    #[default]
    Unknown,
    Running {
        since: SystemTime,
        before: Duration,
    },
    Paused {
        worked: Duration,
    },
    Stopped {
        worked: Duration,
    },
}

impl WorkClock {
    pub(crate) fn start(&mut self, at: SystemTime) {
        *self = Self::Running {
            since: at,
            before: Duration::ZERO,
        };
    }

    pub(crate) fn start_or_go_on(&mut self, at: SystemTime) {
        match self {
            Self::Unknown => self.start(at),
            Self::Running { .. } | Self::Paused { .. } | Self::Stopped { .. } => self.go_on(at),
        }
    }

    pub(crate) fn pause(&mut self, at: SystemTime) {
        if let Self::Running { since, before } = *self {
            *self = Self::Paused {
                worked: before + at.duration_since(since).unwrap_or_default(),
            };
        }
    }

    fn go_on(&mut self, at: SystemTime) {
        if let Self::Paused { worked } = *self {
            *self = Self::Running {
                since: at,
                before: worked,
            };
        }
    }

    fn stop(&mut self, at: SystemTime) {
        self.pause(at);
        if let Self::Paused { worked } = *self {
            *self = Self::Stopped { worked };
        }
    }

    pub(crate) fn so_far(&self, now: SystemTime) -> Option<Duration> {
        match *self {
            Self::Running { since, before } => {
                Some(before + now.duration_since(since).unwrap_or_default())
            }
            Self::Paused { worked } | Self::Stopped { worked } => Some(worked),
            Self::Unknown => None,
        }
    }

    pub(crate) fn worked(&self) -> Option<Duration> {
        match *self {
            Self::Stopped { worked } => Some(worked),
            Self::Unknown | Self::Running { .. } | Self::Paused { .. } => None,
        }
    }
}

impl Part {
    pub(crate) fn step_id(&self) -> Option<&str> {
        match self {
            Self::Command { id, .. } | Self::Changes { id, .. } | Self::Used { id, .. } => Some(id),
            _ => None,
        }
    }

    fn id(&self) -> Option<&str> {
        match self {
            Self::Reply { id, .. } | Self::Plan { id, .. } => Some(id),
            _ => self.step_id(),
        }
    }

    fn is_running(&self) -> bool {
        matches!(
            self,
            Self::Command {
                state: StepState::Running,
                ..
            } | Self::Changes {
                state: StepState::Running,
                ..
            }
        )
    }
}

fn paused(reason: PauseReason) -> Trouble {
    match reason {
        PauseReason::TurnFailed { error, .. }
        | PauseReason::Refused { error, .. }
        | PauseReason::DeliveryUncertain { error, .. }
        | PauseReason::Unavailable { error } => Trouble::of_the_agent(error),
        PauseReason::TimedOut { .. } | PauseReason::Interrupted => {
            Trouble::new("The turn ended before it finished", "")
        }
        PauseReason::UsageLimit { .. } => Trouble::new(
            "Paused until the usage limit resets",
            "Kratos carries on by itself.",
        ),
    }
}

#[cfg(test)]
pub(crate) fn sample_event(body: ThreadEventBody) -> Followed {
    Followed::Event(kratos_protocol::ThreadEvent {
        thread_id: kratos_protocol::ThreadId::new("t".into()),
        seq: kratos_protocol::Seq::new(1),
        at: kratos_protocol::Timestamp::now().expect("the clock reads"),
        event: body,
    })
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{ApprovalRequest, TurnId};

    use super::*;

    fn turn() -> TurnId {
        TurnId::new("turn-1".into())
    }

    #[test]
    fn a_pause_for_the_usage_limit_says_what_happens_next() {
        let limit = paused(PauseReason::UsageLimit {
            turn_id: turn(),
            resets_at: None,
        });
        assert_eq!(limit.title, "Paused until the usage limit resets");
        assert!(!limit.advice.is_empty());
        let early = paused(PauseReason::Interrupted);
        assert_eq!(early.in_full(), "The turn ended before it finished");
    }

    fn usage(total_tokens: i64, context_window: Option<i64>) -> kratos_protocol::ContextUsage {
        kratos_protocol::ContextUsage {
            input_tokens: total_tokens,
            cached_input_tokens: 0,
            output_tokens: 0,
            reasoning_output_tokens: 0,
            total_tokens,
            context_window,
        }
    }

    #[test]
    fn context_use_is_read_from_live_updates_and_finished_turns() {
        let during = Followed::Live(LiveUpdate::Context {
            turn_id: turn(),
            usage: usage(50_000, Some(200_000)),
        });
        let after = sample_event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: Some(usage(150_000, Some(200_000))),
            thought_ms: 0,
        });
        let no_window = Followed::Live(LiveUpdate::Context {
            turn_id: turn(),
            usage: usage(50_000, None),
        });
        assert_eq!(
            [during, after, no_window, delta("a", "hi")]
                .map(|followed| context_used(&followed).map(ContextSize::fraction)),
            [Some(0.25), Some(0.75), None, None]
        );
    }

    fn delta(item: &str, delta: &str) -> Followed {
        Followed::Live(LiveUpdate::ReplyDelta {
            turn_id: turn(),
            item_id: item.into(),
            delta: delta.into(),
        })
    }

    fn texts(live: &Live) -> Vec<&str> {
        live.parts
            .iter()
            .filter_map(|part| match part {
                Part::Reply { text, .. } => Some(text.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reply_grows_piece_by_piece_and_the_finished_item_has_the_last_word() {
        let mut live = Live::new();
        assert!(live.apply(delta("m1", "The side")));
        assert!(live.apply(delta("m1", "bar shrinks")));
        assert_eq!(texts(&live), ["The sidebar shrinks"]);
        live.apply(sample_event(ThreadEventBody::ItemCompleted {
            turn_id: turn(),
            item: AgentItem::Message {
                id: "m1".into(),
                text: "The sidebar shrinks now.".into(),
            },
            reason: None,
        }));
        assert_eq!(
            texts(&live),
            ["The sidebar shrinks now."],
            "a missed piece is mended"
        );
    }

    #[test]
    fn a_snapshot_replaces_what_a_late_follower_missed() {
        let mut live = Live::new();
        live.apply(delta("m1", "Hel"));
        live.apply(Followed::Live(LiveUpdate::Snapshot {
            turn_id: turn(),
            replies: vec![
                ReplySoFar {
                    item_id: "m1".into(),
                    text: "Hello there".into(),
                },
                ReplySoFar {
                    item_id: "m2".into(),
                    text: "Second".into(),
                },
            ],
            hooks: Vec::new(),
        }));
        assert_eq!(texts(&live), ["Hello there", "Second"]);
    }

    #[test]
    fn a_request_waits_until_decided_and_the_turn_ends_once() {
        let mut live = Live::new();
        live.apply(sample_event(ThreadEventBody::ApprovalRequested {
            approval: kratos_protocol::Approval {
                id: ApprovalId::new("a1".into()),
                turn_id: turn(),
                item_id: None,
                request: ApprovalRequest::Command {
                    command: "cargo test".into(),
                    cwd: None,
                    reason: Some("Check the change".into()),
                    access: Default::default(),
                },
                why: kratos_protocol::AskReason::AskEveryAction,
            },
        }));
        assert!(live.waiting());
        live.apply(sample_event(ThreadEventBody::ApprovalDecided {
            approval_id: ApprovalId::new("a1".into()),
            decision: ApprovalDecision::Accept,
        }));
        assert!(!live.waiting());
        live.apply(sample_event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
            thought_ms: 0,
        }));
        assert_eq!(live.end, Some(End::Done));
        assert!(
            !live.apply(delta("m9", "late")),
            "nothing lands after the end"
        );
    }

    #[test]
    fn usage_limit_pause_stays_resumable_and_thread_resumed_allows_continuation() {
        let mut live = Live::new();
        assert!(live.apply(sample_event(ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: turn(),
                resets_at: None,
            },
        })));
        assert_eq!(live.end, None);
        assert!(live.apply(sample_event(ThreadEventBody::ThreadResumed)));
        assert!(live.apply(delta("m1", "After reset")));
        assert_eq!(texts(&live), ["After reset"]);
        assert!(live.apply(sample_event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
            thought_ms: 0,
        })));
        assert_eq!(live.end, Some(End::Done));
    }

    #[test]
    fn time_spent_waiting_for_you_is_not_work() {
        let start = SystemTime::UNIX_EPOCH;
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = WorkClock::default();
        clock.stop(at(5));
        assert_eq!(clock.worked(), None, "nobody saw it start");
        clock.start(at(10));
        clock.pause(at(14));
        clock.pause(at(500));
        clock.go_on(at(1_000));
        assert_eq!(clock.worked(), None, "it still works");
        clock.stop(at(1_008));
        assert_eq!(clock.worked(), Some(Duration::from_secs(12)));
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        #[test]
        fn live_stream_with_random_deltas_and_snapshots_converges_to_completed_reply(
            chunks in proptest::collection::vec("\\PC{0,20}", 1..8),
            final_text in "\\PC{0,60}",
            inject_snapshot in proptest::prelude::any::<bool>(),
        ) {
            let mut streamed = Live::new();
            let mut so_far = String::new();
            for chunk in &chunks {
                streamed.apply(delta("m1", chunk));
                so_far.push_str(chunk);
            }
            if inject_snapshot {
                streamed.apply(Followed::Live(LiveUpdate::Snapshot {
                    turn_id: turn(),
                    replies: vec![ReplySoFar {
                        item_id: "m1".into(),
                        text: so_far,
                    }],
                    hooks: Vec::new(),
                }));
            }
            let item_done = ThreadEventBody::ItemCompleted {
                turn_id: turn(),
                item: AgentItem::Message {
                    id: "m1".into(),
                    text: final_text,
                },
                reason: None,
            };
            let turn_done = ThreadEventBody::TurnCompleted {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
                thought_ms: 0,
            };
            streamed.apply(sample_event(item_done.clone()));
            streamed.apply(sample_event(turn_done.clone()));

            let mut cold = Live::new();
            cold.apply(sample_event(item_done));
            cold.apply(sample_event(turn_done));

            proptest::prop_assert_eq!(texts(&streamed), texts(&cold));
            proptest::prop_assert_eq!(&streamed.end, &Some(End::Done));
            proptest::prop_assert!(!streamed.apply(delta("m2", "after end")));
        }
    }
}
