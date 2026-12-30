use std::time::Instant;

use kratos_acp_client::{Agent, Incoming, PermissionAsk, PromptId, SessionId};
use kratos_protocol::{
    CompactedSize, ContextUsage, Effort, MessageId, MessageOrigin, MessageStatus, Permission,
    SavedToolRule, SlashCommand, ThreadSettings, ToolRule, TurnId,
};
use tokio::sync::oneshot;

use super::quiet::Quiet;
use super::steps::Steps;
use crate::providers::changes::ChangesRecorder;
use crate::providers::instructions::SentLeadPrompt;
use crate::providers::requests::WaitingMap;
use crate::providers::runaway::{RunawayGuard, RunawayLimits};
use crate::providers::stops::StopRequest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    AskBeforeEachAction,
    ApproveSafeActions,
    Plan,
}

impl Mode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::AskBeforeEachAction => "default",
            Self::ApproveSafeActions => "auto",
            Self::Plan => "plan",
        }
    }

    fn of(settings: &ThreadSettings, rules: &[SavedToolRule]) -> Self {
        let has_stricter_rule = rules.iter().any(|saved| saved.rule != ToolRule::Allow);
        match (settings.plan_mode, settings.permission) {
            (true, _) => Self::Plan,
            (false, Permission::ApproveForMe) if !has_stricter_rule => Self::ApproveSafeActions,
            (false, _) => Self::AskBeforeEachAction,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionConfig {
    pub model: Option<String>,
    pub effort: Option<&'static str>,
    pub mode: Mode,
}

impl SessionConfig {
    pub(super) fn of(settings: &ThreadSettings, rules: &[SavedToolRule]) -> Self {
        Self {
            model: settings
                .model
                .as_ref()
                .map(|model| model.as_str().to_owned()),
            effort: settings.effort.map(thought_level),
            mode: Mode::of(settings, rules),
        }
    }

    pub(super) fn goes_back_to_a_default_in(&self, wanted: &Self) -> bool {
        (self.model.is_some() && wanted.model.is_none())
            || (self.effort.is_some() && wanted.effort.is_none())
    }
}

fn thought_level(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh | Effort::Max | Effort::Ultra => "xhigh",
    }
}

type WaitingApprovals = WaitingMap<PermissionAsk, ()>;

pub(super) struct Reply {
    pub item_id: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TurnPurpose {
    Messages,
    Compact(CompactedSize),
}

pub(super) struct Steer {
    pub prompt_id: PromptId,
    pub rejected: MessageStatus,
    pub message_id: MessageId,
}

pub(super) enum EndedPrompt {
    LastOfTurn,
    HandedOverTo(MessageId),
    Steer(Steer),
    NotOfThisTurn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResponseCycle {
    Idle,
    Responding,
}

pub(super) struct Turn {
    pub runaway: RunawayGuard,
    pub cycle: ResponseCycle,
    pub id: TurnId,
    pub working_on: PromptId,
    pub unconfirmed_steer: Option<Steer>,
    pub purpose: TurnPurpose,
    pub settings: ThreadSettings,
    pub replies_started: usize,
    pub reply: Option<Reply>,
    pub steps: Steps,
    pub changes: ChangesRecorder,
    pub requests: WaitingApprovals,
    pub stop: StopRequest,
    pub context: Option<ContextUsage>,
    pub quiet: Quiet,
}

impl Turn {
    pub(super) fn new(
        id: TurnId,
        working_on: PromptId,
        purpose: TurnPurpose,
        settings: ThreadSettings,
        limits: RunawayLimits,
    ) -> Self {
        Self {
            runaway: RunawayGuard::new(limits),
            cycle: ResponseCycle::Idle,
            id,
            working_on,
            unconfirmed_steer: None,
            purpose,
            settings,
            replies_started: 0,
            reply: None,
            steps: Steps::default(),
            changes: ChangesRecorder::default(),
            requests: WaitingApprovals::default(),
            stop: StopRequest::default(),
            context: None,
            quiet: Quiet::default(),
        }
    }

    pub(super) fn why_no_steer(&self) -> Option<&'static str> {
        if self.purpose != TurnPurpose::Messages || self.stop.is_requested() {
            Some("Only a running turn can be steered")
        } else if !self.requests.is_empty() {
            Some("Antigravity waits for your answer first. This message goes next")
        } else if self.unconfirmed_steer.is_some() {
            Some("Antigravity is still taking in your last message. This one waits in the queue")
        } else {
            None
        }
    }

    pub(super) fn prompt_ended(&mut self, ended: PromptId) -> EndedPrompt {
        let steer = self.unconfirmed_steer.take();
        match steer {
            Some(steer) if steer.prompt_id == ended => EndedPrompt::Steer(steer),
            Some(steer) if self.working_on == ended => {
                self.working_on = steer.prompt_id;
                EndedPrompt::HandedOverTo(steer.message_id)
            }
            None if self.working_on == ended => EndedPrompt::LastOfTurn,
            other => {
                self.unconfirmed_steer = other;
                EndedPrompt::NotOfThisTurn
            }
        }
    }

    pub(super) fn add_to_reply(&mut self, delta: &str) -> String {
        if self.reply.is_none() {
            self.replies_started += 1;
        }
        let item_id = format!("{}-reply-{}", self.id, self.replies_started);
        let reply = self.reply.get_or_insert_with(|| Reply {
            item_id,
            text: String::new(),
        });
        reply.text.push_str(delta);
        reply.item_id.clone()
    }
}

pub(super) enum Work {
    Idle { since: Instant },
    Running(Box<Turn>),
}

pub(super) struct OpenSession {
    pub epoch: u64,
    pub agent: Agent,
    pub session_id: SessionId,
    pub config: SessionConfig,
    pub work: Work,
}

pub(super) enum Session {
    Closed,
    Opening {
        epoch: u64,
        finished: oneshot::Receiver<()>,
    },
    Open(OpenSession),
    Ending(OpenSession),
}

impl Session {
    pub(super) fn epoch(&self) -> Option<u64> {
        match self {
            Self::Closed => None,
            Self::Opening { epoch, .. } => Some(*epoch),
            Self::Open(open) | Self::Ending(open) => Some(open.epoch),
        }
    }

    pub(super) fn takes(&self, incoming: &Incoming) -> bool {
        match self {
            Self::Open(_) => true,
            Self::Ending(_) => matches!(incoming, Incoming::Exited(_)),
            Self::Closed | Self::Opening { .. } => false,
        }
    }

    pub(super) fn begin_ending(&mut self) -> Option<Agent> {
        match std::mem::replace(self, Self::Closed) {
            Self::Open(open) => {
                let agent = open.agent.clone();
                *self = Self::Ending(open);
                Some(agent)
            }
            other => {
                *self = other;
                None
            }
        }
    }

    pub(super) fn end_work(&mut self) -> Option<Turn> {
        let (Self::Open(open) | Self::Ending(open)) = self else {
            return None;
        };
        match std::mem::replace(&mut open.work, Work::idle()) {
            Work::Running(turn) => Some(*turn),
            Work::Idle { .. } => None,
        }
    }
}

pub(super) struct ThreadState {
    pub folder: String,
    pub settings: ThreadSettings,
    pub sent_lead_prompt: SentLeadPrompt,
    pub recorded_session: Option<SessionId>,
    pub size_before_compacting: CompactedSize,
    pub session: Session,
    pub slash_commands: Vec<SlashCommand>,
}

impl ThreadState {
    pub(super) fn new(
        folder: String,
        settings: ThreadSettings,
        recorded_session: Option<SessionId>,
        size_before_compacting: CompactedSize,
    ) -> Self {
        Self {
            folder,
            settings,
            recorded_session,
            sent_lead_prompt: SentLeadPrompt::NotSent,
            size_before_compacting,
            session: Session::Closed,
            slash_commands: Vec::new(),
        }
    }

    pub(super) fn purpose_of(&self, origin: &MessageOrigin) -> TurnPurpose {
        if *origin == MessageOrigin::Compact {
            TurnPurpose::Compact(self.size_before_compacting)
        } else {
            TurnPurpose::Messages
        }
    }

    pub(super) fn turn(&self) -> Option<&Turn> {
        match &self.session {
            Session::Open(OpenSession {
                work: Work::Running(turn),
                ..
            })
            | Session::Ending(OpenSession {
                work: Work::Running(turn),
                ..
            }) => Some(turn),
            _ => None,
        }
    }

    pub(super) fn turn_mut(&mut self) -> Option<&mut Turn> {
        match &mut self.session {
            Session::Open(OpenSession {
                work: Work::Running(turn),
                ..
            })
            | Session::Ending(OpenSession {
                work: Work::Running(turn),
                ..
            }) => Some(turn),
            _ => None,
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.turn().is_some() || matches!(self.session, Session::Opening { .. })
    }

    pub(super) fn turn_settings(&self) -> &ThreadSettings {
        self.turn().map_or(&self.settings, |turn| &turn.settings)
    }

    pub(super) fn is_idle_since(&self, before: Instant) -> bool {
        matches!(
            &self.session,
            Session::Open(OpenSession { work: Work::Idle { since }, .. }) if *since <= before
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(permission: Permission, plan_mode: bool) -> ThreadSettings {
        ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        }
    }

    #[test]
    fn a_rule_that_asks_or_blocks_makes_agy_ask_so_kratos_can_apply_it() {
        let rule = |rule| SavedToolRule {
            tool: "commands".into(),
            rule,
        };
        let approve = settings(Permission::ApproveForMe, false);

        assert_eq!(Mode::of(&approve, &[]), Mode::ApproveSafeActions);
        assert_eq!(
            Mode::of(&approve, &[rule(ToolRule::Allow)]),
            Mode::ApproveSafeActions
        );
        assert_eq!(
            Mode::of(&approve, &[rule(ToolRule::Block)]),
            Mode::AskBeforeEachAction
        );
    }

    #[test]
    fn plan_mode_wins_over_every_permission() {
        for permission in Permission::ALL {
            assert_eq!(Mode::of(&settings(permission, true), &[]), Mode::Plan);
        }
    }
}
