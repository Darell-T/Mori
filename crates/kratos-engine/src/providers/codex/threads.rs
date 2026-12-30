use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use kratos_codex_client::types;
use kratos_protocol::{
    AccessLimit, AgentItem, ContextLimit, ContextUsage, FileChange, Message, MessageId,
    ThreadSettings, TurnId,
};

use super::actor::Reply;
use super::approvals::WaitingRequests;
use super::compact::{ContextWatch, TurnPurpose};
use super::profiles::Profile;
use super::recovery::{EndingTurn, RecordedTurnEnd, SettlingTurn};
use super::started_commands::StartedCommands;
use crate::providers::changes::ChangesRecorder;
use crate::providers::instructions::PromptRole;
use crate::providers::runaway::{RunawayGuard, RunawayLimits};
use crate::providers::running_hooks::RunningHooks;
use crate::providers::stops::{StopRequest, answer_stops};

pub(super) struct ThreadState {
    pub folder: String,
    pub settings: ThreadSettings,
    pub turn_settings: Option<ThreadSettings>,
    pub link: ThreadLink,
    pub requests_outside_turn: WaitingRequests,
}

impl ThreadState {
    pub(super) fn new(folder: String, settings: ThreadSettings) -> ThreadState {
        ThreadState {
            folder,
            turn_settings: None,
            settings,
            link: ThreadLink::Detached,
            requests_outside_turn: WaitingRequests::default(),
        }
    }

    pub(super) fn turn_settings(&self) -> &ThreadSettings {
        self.turn_settings.as_ref().unwrap_or(&self.settings)
    }

    pub(super) fn attached(&self) -> Option<&AttachedThread> {
        match &self.link {
            ThreadLink::Attached(attached) => Some(attached.as_ref()),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        }
    }

    pub(super) fn attached_mut(&mut self) -> Option<&mut AttachedThread> {
        match &mut self.link {
            ThreadLink::Attached(attached) => Some(attached.as_mut()),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        }
    }

    pub(super) fn native_id(&self) -> Option<&str> {
        self.attached().map(|attached| attached.native_id.as_str())
    }

    pub(super) fn model(&self) -> Option<&str> {
        match (&self.settings.model, self.attached()) {
            (Some(model), _) => Some(model.as_str()),
            (None, Some(attached)) => Some(&attached.model),
            (None, None) => None,
        }
    }

    pub(super) fn waiting_requests(&self) -> impl Iterator<Item = &WaitingRequests> {
        let turn_requests = self
            .attached()
            .and_then(|attached| attached.turn.work())
            .map(|work| &work.requests);
        turn_requests
            .into_iter()
            .chain([&self.requests_outside_turn])
    }

    pub(super) fn waiting_requests_mut(&mut self) -> impl Iterator<Item = &mut WaitingRequests> {
        let turn_requests = match &mut self.link {
            ThreadLink::Attached(attached) => {
                attached.turn.work_mut().map(|work| &mut work.requests)
            }
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        };
        turn_requests
            .into_iter()
            .chain([&mut self.requests_outside_turn])
    }

    pub(super) fn where_request_waits(&mut self, turn_id: &TurnId) -> &mut WaitingRequests {
        let turn_work = match &mut self.link {
            ThreadLink::Attached(attached) => attached.turn.work_for_mut(turn_id),
            ThreadLink::Detached | ThreadLink::Attaching { .. } => None,
        };
        match turn_work {
            Some(work) => &mut work.requests,
            None => &mut self.requests_outside_turn,
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.attached().is_some_and(AttachedThread::is_busy)
    }
}

pub(super) enum ThreadLink {
    Detached,
    Attaching {
        discards: Vec<(MessageId, Reply<Message>)>,
    },
    Attached(Box<AttachedThread>),
}

impl ThreadLink {
    pub(super) fn attaching() -> ThreadLink {
        ThreadLink::Attaching {
            discards: Vec::new(),
        }
    }

    pub(super) fn take_discards(&mut self) -> Vec<(MessageId, Reply<Message>)> {
        match self {
            ThreadLink::Attaching { discards } => std::mem::take(discards),
            ThreadLink::Detached | ThreadLink::Attached(_) => Vec::new(),
        }
    }
}

pub(super) struct AttachedThread {
    pub native_id: String,
    pub model: String,
    pub context_limit: Option<ContextLimit>,
    pub access: AccessLimit,
    pub opened_with: Profile,
    pub prompt_role: PromptRole,
    pub turn: TurnState,
    pub context: ContextWatch,
    pub steering: HashSet<MessageId>,
    pub file_items: HashMap<String, Vec<FileChange>>,
    pub helpers: super::helpers::Helpers,
}

impl AttachedThread {
    pub(super) fn new(
        native_id: String,
        model: String,
        context_limit: Option<ContextLimit>,
        access: AccessLimit,
        opened_with: Profile,
        prompt_role: PromptRole,
        context: ContextWatch,
    ) -> AttachedThread {
        AttachedThread {
            native_id,
            model,
            context_limit,
            access,
            opened_with,
            prompt_role,
            turn: TurnState::Idle,
            context,
            steering: HashSet::new(),
            file_items: HashMap::new(),
            helpers: super::helpers::Helpers::default(),
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        !matches!(self.turn, TurnState::Idle) || !self.steering.is_empty()
    }

    pub(super) fn steerable_turn(&self) -> Option<&TurnId> {
        match &self.turn {
            TurnState::Running { turn_id, work }
                if !work.is_stop_requested() && !work.purpose.is_compacting() =>
            {
                Some(turn_id)
            }
            TurnState::Idle
            | TurnState::Starting { .. }
            | TurnState::Running { .. }
            | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn into_unsettled(self) -> (Vec<MessageId>, Option<SettlingTurn>, WaitingRequests) {
        let mut sending: Vec<MessageId> = self.steering.into_iter().collect();
        let (running_turn, requests) = match self.turn {
            TurnState::Idle => (None, WaitingRequests::default()),
            TurnState::Starting {
                message_id,
                mut work,
                ..
            } => {
                sending.push(message_id);
                answer_stops(work.stop.take_waiters());
                (None, work.requests)
            }
            TurnState::Running { turn_id, work } => {
                let (ending, requests) = work.into_ending(turn_id);
                (Some(SettlingTurn::InProgress(ending)), requests)
            }
            TurnState::EndNotRecorded(recorded) => (
                Some(SettlingTurn::Finished(recorded)),
                WaitingRequests::default(),
            ),
        };
        (sending, running_turn, requests)
    }
}

#[derive(Default)]
pub(super) struct ThinkingSummary {
    part: (String, i64),
    text: String,
    just_thought: Option<String>,
    reasons: HashMap<String, String>,
}

impl ThinkingSummary {
    pub(super) fn step_began(&mut self, item: &AgentItem) -> Option<String> {
        let heading = self.just_thought.take();
        let (AgentItem::Command { id, .. } | AgentItem::FileChanges { id, .. }) = item else {
            return None;
        };
        if let Some(heading) = &heading {
            self.reasons.insert(id.clone(), heading.clone());
        }
        heading
    }

    pub(super) fn step_ended(&mut self, item: &AgentItem) -> Option<String> {
        let (AgentItem::Command { id, .. } | AgentItem::FileChanges { id, .. }) = item else {
            return None;
        };
        self.reasons.remove(id)
    }

    pub(super) fn new_heading(&mut self, part: (String, i64), delta: &str) -> Option<String> {
        if self.part != part {
            self.part = part;
            self.text.clear();
        }
        let before = super::wire::thinking_heading(&self.text);
        self.text.push_str(delta);
        let heading =
            super::wire::thinking_heading(&self.text).filter(|now| before.as_ref() != Some(now));
        if heading.is_some() {
            self.just_thought.clone_from(&heading);
        }
        heading
    }
}

const OUTPUT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct CommandOutput {
    item_id: String,
    unsent: String,
    last_sent: Option<Instant>,
}

impl CommandOutput {
    pub(super) fn grew(&mut self, item_id: &str, delta: &str, now: Instant) -> Option<String> {
        if self.item_id != item_id {
            *self = Self {
                item_id: item_id.to_owned(),
                ..Self::default()
            };
        }
        self.unsent.push_str(delta);
        let is_due = self
            .last_sent
            .is_none_or(|sent| now.duration_since(sent) >= OUTPUT_EVERY);
        is_due.then(|| {
            self.last_sent = Some(now);
            std::mem::take(&mut self.unsent)
        })
    }
}

pub(super) struct TurnWork {
    pub runaway: RunawayGuard,
    pub purpose: TurnPurpose,
    pub stop: StopRequest,
    pub changes: ChangesRecorder,
    pub context: Option<ContextUsage>,
    pub last_reply: Option<String>,
    pub thinking: ThinkingSummary,
    pub output: CommandOutput,
    pub commands: StartedCommands,
    pub requests: WaitingRequests,
    pub hooks: RunningHooks,
}

impl TurnWork {
    pub(super) fn is_stop_requested(&self) -> bool {
        self.stop.is_requested()
    }

    pub(super) fn into_ending(mut self, turn_id: TurnId) -> (EndingTurn, WaitingRequests) {
        answer_stops(self.stop.take_waiters());
        let ending = EndingTurn {
            stopped: self.runaway.stop_cause(self.stop.is_requested()),
            id: turn_id,
            changes: self.changes.finish(),
            context: self.context,
        };
        (ending, self.requests)
    }
}

type CompletedTurns = HashMap<String, types::Turn>;

pub(super) enum TurnState {
    Idle,
    Starting {
        message_id: MessageId,
        completed_before_answer: CompletedTurns,
        work: TurnWork,
    },
    Running {
        turn_id: TurnId,
        work: TurnWork,
    },
    EndNotRecorded(Box<RecordedTurnEnd>),
}

impl TurnState {
    pub(super) fn starting(
        message_id: MessageId,
        purpose: TurnPurpose,
        limits: RunawayLimits,
    ) -> TurnState {
        TurnState::Starting {
            message_id,
            completed_before_answer: HashMap::new(),
            work: TurnWork {
                purpose,
                runaway: RunawayGuard::new(limits),
                stop: StopRequest::default(),
                changes: ChangesRecorder::default(),
                context: None,
                last_reply: None,
                thinking: ThinkingSummary::default(),
                output: CommandOutput::default(),
                commands: StartedCommands::default(),
                requests: WaitingRequests::default(),
                hooks: RunningHooks::default(),
            },
        }
    }

    pub(super) fn work_mut(&mut self) -> Option<&mut TurnWork> {
        match self {
            TurnState::Starting { work, .. } | TurnState::Running { work, .. } => Some(work),
            TurnState::Idle | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn work(&self) -> Option<&TurnWork> {
        match self {
            TurnState::Starting { work, .. } | TurnState::Running { work, .. } => Some(work),
            TurnState::Idle | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn work_for_mut(&mut self, turn_id: &TurnId) -> Option<&mut TurnWork> {
        match self {
            TurnState::Starting { work, .. } => Some(work),
            TurnState::Running {
                turn_id: running,
                work,
            } if running == turn_id => Some(work),
            TurnState::Idle | TurnState::Running { .. } | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn running_id(&self) -> Option<&TurnId> {
        match self {
            TurnState::Running { turn_id, .. } => Some(turn_id),
            TurnState::Idle | TurnState::Starting { .. } | TurnState::EndNotRecorded(_) => None,
        }
    }

    pub(super) fn begin_running(&mut self, turn_id: TurnId) -> Option<(CompletedTurns, bool)> {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting {
                completed_before_answer,
                work,
                ..
            } => {
                let needs_interrupt = work.is_stop_requested();
                *self = TurnState::Running { turn_id, work };
                Some((completed_before_answer, needs_interrupt))
            }
            other => {
                *self = other;
                None
            }
        }
    }

    pub(super) fn end_start(&mut self) -> (Vec<Reply<()>>, WaitingRequests) {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Starting { mut work, .. } => (work.stop.take_waiters(), work.requests),
            other => {
                *self = other;
                (Vec::new(), WaitingRequests::default())
            }
        }
    }

    pub(super) fn end_running(&mut self, finished: &str) -> Option<(TurnId, TurnWork)> {
        match std::mem::replace(self, TurnState::Idle) {
            TurnState::Running { turn_id, work } if turn_id.as_str() == finished => {
                Some((turn_id, work))
            }
            other => {
                *self = other;
                None
            }
        }
    }
}

#[cfg(test)]
mod output_tests {
    use super::*;

    #[test]
    fn a_noisy_command_is_sent_in_pieces_and_loses_nothing() {
        let mut output = CommandOutput::default();
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        assert_eq!(output.grew("a", "1", at(0)).as_deref(), Some("1"));
        assert_eq!(output.grew("a", "2", at(20)), None);
        assert_eq!(output.grew("a", "3", at(120)).as_deref(), Some("23"));
        assert_eq!(output.grew("b", "4", at(130)).as_deref(), Some("4"));
    }
}
