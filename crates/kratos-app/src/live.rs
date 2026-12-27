use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use gpui::SharedString;
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, ApprovalDecision, ApprovalId, ApprovalRequest, CommandPurpose, FileChange,
    ItemStatus, LiveUpdate, MessageStatus, PauseReason, ThreadEventBody, TurnId, TurnOutcome,
};

use crate::diff::{Diff, Line};
pub(crate) use crate::trouble::Trouble;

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
        output: SharedString,
        state: StepState,
    },
    Changes {
        id: String,
        edits: Edits,
        state: StepState,
    },
    Ask {
        approval: ApprovalId,
        command: SharedString,
        reason: SharedString,
        decided: Option<ApprovalDecision>,
    },
    Used {
        id: String,
        tool: SharedString,
        target: Option<String>,
    },
    Trouble(Trouble),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    Stopped,
    Failed,
}

pub(crate) fn context_used(followed: &Followed) -> Option<f32> {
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
    let window = usage.context_window.filter(|window| *window > 0)?;
    Some(usage.total_tokens as f32 / window as f32)
}

pub(crate) struct Live {
    pub(crate) steps: HashMap<String, StepFacts>,
    pub(crate) started: Instant,
    pub(crate) clock: WorkClock,
    pub(crate) moment: Moment,
    pub(crate) turn: Option<TurnId>,
    pub(crate) parts: Vec<Part>,
    pub(crate) end: Option<End>,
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

impl Live {
    pub(crate) fn new() -> Self {
        Self {
            steps: HashMap::new(),
            started: Instant::now(),
            clock: WorkClock::default(),
            moment: Moment::Starting,
            turn: None,
            parts: Vec::new(),
            end: None,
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

    pub(crate) fn fail(&mut self, trouble: Trouble) {
        self.report(trouble);
        self.end = Some(End::Failed);
    }

    pub(crate) fn report(&mut self, trouble: Trouble) {
        let is_known = self.parts.iter().any(|part| match part {
            Part::Trouble(known) => *known == trouble,
            _ => false,
        });
        if !is_known {
            self.parts.push(Part::Trouble(trouble));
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
                _ => return,
            },
            Followed::Live(_) => return,
        };
        self.time_step(item, reason.as_deref(), finished, at);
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

    fn output_grew(&mut self, step: &str, more: &str) -> bool {
        let Some(Part::Command { output, .. }) = self
            .parts
            .iter_mut()
            .find(|part| part_id(part) == Some(step))
        else {
            return false;
        };
        let mut text = format!("{output}{more}");
        if text.len() > KEPT_OUTPUT * 2 {
            let from = text.ceil_char_boundary(text.len() - KEPT_OUTPUT);
            text = text.split_off(from);
        }
        *output = text.into();
        true
    }

    pub(crate) fn waiting(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Ask { decided: None, .. }))
    }

    fn update(&mut self, update: LiveUpdate) -> bool {
        match update {
            LiveUpdate::ReplyDelta { item_id, delta, .. } => {
                self.moment = Moment::Replying;
                self.push_reply_delta(item_id, &delta);
                true
            }
            LiveUpdate::Snapshot { replies, .. } => {
                for reply in replies {
                    self.put_reply(reply.item_id, reply.text);
                }
                true
            }
            LiveUpdate::ItemStarted { item, .. } => {
                self.moment = Moment::Starting;
                self.item(item, false)
            }
            LiveUpdate::Thinking { heading, .. } => {
                self.moment = Moment::Thinking {
                    heading: heading.map(SharedString::from),
                };
                true
            }
            LiveUpdate::Compacting { .. } => {
                self.moment = Moment::Compacting;
                true
            }

            LiveUpdate::OutputDelta { item_id, delta, .. } => self.output_grew(&item_id, &delta),
            _ => false,
        }
    }

    fn event(&mut self, event: ThreadEventBody) -> bool {
        match event {
            ThreadEventBody::ContextCompacted { .. } | ThreadEventBody::CompactFailed { .. } => {
                self.moment = Moment::Thinking { heading: None };
                true
            }
            ThreadEventBody::ItemCompleted { item, .. } => self.item(item, true),
            ThreadEventBody::TurnCompleted { outcome, .. } => {
                self.finish(outcome);
                true
            }
            ThreadEventBody::ApprovalRequested { approval } => {
                let (command, reason) = asked(approval.request);
                self.parts.push(Part::Ask {
                    approval: approval.id,
                    command,
                    reason,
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
            _ => return false,
        }
        true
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
        let id = part_id(&part).map(str::to_owned);
        let same = self
            .parts
            .iter_mut()
            .find(|old| id.is_some() && part_id(old) == id.as_deref());
        match same {
            Some(old) => *old = part,
            None => self.parts.push(part),
        }
    }

    fn item(&mut self, item: AgentItem, finished: bool) -> bool {
        let part = match item {
            AgentItem::Message { id, text } | AgentItem::Plan { id, text } => {
                Part::Reply { id, text }
            }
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
                ..
            } => Part::Command {
                id,
                command,
                purpose,
                output: output.text.into(),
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
        let Some(Part::Ask { decided, .. }) = self
            .parts
            .iter_mut()
            .find(|part| matches!(part, Part::Ask { approval, .. } if approval == id))
        else {
            return false;
        };
        decided.get_or_insert(decision);
        true
    }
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

fn step_state(status: ItemStatus, finished: bool) -> StepState {
    match status {
        ItemStatus::InProgress if finished => StepState::Done,
        status => status.into(),
    }
}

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

pub(crate) fn part_id(part: &Part) -> Option<&str> {
    match part {
        Part::Reply { id, .. }
        | Part::Command { id, .. }
        | Part::Changes { id, .. }
        | Part::Used { id, .. } => Some(id),
        Part::Said(_) | Part::Ask { .. } | Part::Trouble(_) => None,
    }
}

fn asked(request: ApprovalRequest) -> (SharedString, SharedString) {
    let (what, reason) = match request {
        ApprovalRequest::Command {
            command, reason, ..
        } => (command, reason),
        ApprovalRequest::FileChanges { changes, reason } => {
            let paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            (format!("Change {}", paths.join(", ")), reason)
        }
        ApprovalRequest::Permissions { reason, .. } => {
            ("More access for this turn".to_owned(), reason)
        }
    };
    (what.into(), reason.unwrap_or_default().into())
}

pub(crate) const KEPT_OUTPUT: usize = 16 * 1024;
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
    use kratos_protocol::{ReplySoFar, TurnId};

    use super::*;

    fn turn() -> TurnId {
        TurnId::new("turn-1".into())
    }

    fn event(body: ThreadEventBody) -> Followed {
        Followed::Event(kratos_protocol::ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            seq: kratos_protocol::Seq::new(1),
            at: kratos_protocol::Timestamp::now().expect("the clock reads"),
            event: body,
        })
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
        let after = event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: Some(usage(150_000, Some(200_000))),
        });
        let no_window = Followed::Live(LiveUpdate::Context {
            turn_id: turn(),
            usage: usage(50_000, None),
        });
        assert_eq!(
            [during, after, no_window, delta("a", "hi")].map(|followed| context_used(&followed)),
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
        live.apply(event(ThreadEventBody::ItemCompleted {
            reason: None,
            turn_id: turn(),
            item: AgentItem::Message {
                id: "m1".into(),
                text: "The sidebar shrinks now.".into(),
            },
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
        }));
        assert_eq!(texts(&live), ["Hello there", "Second"]);
    }

    #[test]
    fn a_request_waits_until_decided_and_the_turn_ends_once() {
        let mut live = Live::new();
        live.apply(event(ThreadEventBody::ApprovalRequested {
            approval: kratos_protocol::Approval {
                item_id: None,
                id: ApprovalId::new("a1".into()),
                turn_id: turn(),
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
        live.apply(event(ThreadEventBody::ApprovalDecided {
            approval_id: ApprovalId::new("a1".into()),
            decision: ApprovalDecision::Accept,
        }));
        assert!(!live.waiting());
        live.apply(event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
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
        assert!(live.apply(event(ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: turn(),
                resets_at: None,
            },
        })));
        assert_eq!(live.end, None);
        assert!(live.apply(event(ThreadEventBody::ThreadResumed)));
        assert!(live.apply(delta("m1", "After reset")));
        assert_eq!(texts(&live), ["After reset"]);
        assert!(live.apply(event(ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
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
}
