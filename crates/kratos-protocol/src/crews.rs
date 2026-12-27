#![deny(clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fmt;
use std::num::{NonZeroU8, NonZeroU32};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ApprovalId, ContinuationId, QuestionId, ThreadId, Timestamp};

string_id!(
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    CrewRunId
);
string_id!(
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    PartId
);
string_id!(
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    RosterSlotId
);
string_id!(
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    BoardPostId
);
string_id!(
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    ProposalId
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FindingId(NonZeroU32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindingIdError(pub String);

impl fmt::Display for FindingIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}` is not a finding id like F1", self.0)
    }
}

impl std::error::Error for FindingIdError {}

impl FindingId {
    pub fn new(number: u32) -> Option<FindingId> {
        NonZeroU32::new(number).map(FindingId)
    }

    pub fn number(self) -> u32 {
        self.0.get()
    }
}

impl FromStr for FindingId {
    type Err = FindingIdError;

    fn from_str(text: &str) -> Result<FindingId, FindingIdError> {
        let digits = text.strip_prefix('F').filter(|digits| {
            digits.bytes().all(|byte| byte.is_ascii_digit()) && !digits.starts_with('0')
        });
        digits
            .and_then(|digits| digits.parse().ok())
            .and_then(FindingId::new)
            .ok_or_else(|| FindingIdError(text.to_owned()))
    }
}

impl TryFrom<String> for FindingId {
    type Error = FindingIdError;

    fn try_from(text: String) -> Result<FindingId, FindingIdError> {
        text.parse()
    }
}

impl From<FindingId> for String {
    fn from(id: FindingId) -> String {
        id.to_string()
    }
}

impl fmt::Display for FindingId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "F{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PrNumber(NonZeroU32);

impl PrNumber {
    pub fn new(number: u32) -> Option<PrNumber> {
        NonZeroU32::new(number).map(PrNumber)
    }

    pub fn from_non_zero(number: NonZeroU32) -> PrNumber {
        PrNumber(number)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for PrNumber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "#{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Round(NonZeroU8);

impl Round {
    pub const FIRST: Round = Round(NonZeroU8::MIN);

    pub fn new(round: u8) -> Option<Round> {
        NonZeroU8::new(round).map(Round)
    }

    pub fn from_non_zero(round: NonZeroU8) -> Round {
        Round(round)
    }

    pub fn get(self) -> u8 {
        self.0.get()
    }

    pub fn next(self) -> Option<Round> {
        self.0.checked_add(1).map(Round)
    }
}

impl fmt::Display for Round {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoundLimit(NonZeroU8);

impl RoundLimit {
    pub const DEFAULT: RoundLimit = RoundLimit(NonZeroU8::new(3).expect("3 is non-zero"));

    pub fn new(limit: u8) -> Option<RoundLimit> {
        NonZeroU8::new(limit).map(RoundLimit)
    }

    pub fn from_non_zero(limit: NonZeroU8) -> RoundLimit {
        RoundLimit(limit)
    }

    pub fn get(self) -> u8 {
        self.0.get()
    }

    pub fn increment(self) -> Option<RoundLimit> {
        self.0.checked_add(1).map(RoundLimit)
    }
}

impl fmt::Display for RoundLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonEmpty<T> {
    head: T,
    tail: Vec<T>,
}

impl<T> NonEmpty<T> {
    pub fn singleton(head: T) -> NonEmpty<T> {
        NonEmpty {
            head,
            tail: Vec::new(),
        }
    }

    pub fn new(head: T, tail: Vec<T>) -> NonEmpty<T> {
        NonEmpty { head, tail }
    }

    pub fn from_vec(vec: Vec<T>) -> Option<NonEmpty<T>> {
        let mut iter = vec.into_iter();
        let head = iter.next()?;
        Some(NonEmpty {
            head,
            tail: iter.collect(),
        })
    }

    pub fn head(&self) -> &T {
        &self.head
    }

    pub fn tail(&self) -> &[T] {
        &self.tail
    }

    #[expect(
        clippy::len_without_is_empty,
        reason = "NonEmpty always holds at least one item"
    )]
    pub fn len(&self) -> usize {
        1 + self.tail.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        std::iter::once(&self.head).chain(&self.tail)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        std::iter::once(&mut self.head).chain(&mut self.tail)
    }

    pub fn push(&mut self, item: T) {
        self.tail.push(item);
    }

    pub fn contains(&self, item: &T) -> bool
    where
        T: PartialEq,
    {
        self.iter().any(|existing| existing == item)
    }

    pub fn into_vec(self) -> Vec<T> {
        let mut items = Vec::with_capacity(1 + self.tail.len());
        items.push(self.head);
        items.extend(self.tail);
        items
    }
}

impl<T: Serialize> Serialize for NonEmpty<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NonEmpty<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<NonEmpty<T>, D::Error> {
        let items = Vec::<T>::deserialize(deserializer)?;
        NonEmpty::from_vec(items).ok_or_else(|| serde::de::Error::custom("must not be empty"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopRule {
    BlockersIncreased,
    BlockerSurvivedTwoRounds,
    NoBlockerResolved,
}

impl StopRule {
    pub const ALL: [StopRule; 3] = [
        StopRule::BlockersIncreased,
        StopRule::BlockerSurvivedTwoRounds,
        StopRule::NoBlockerResolved,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityLook {
    #[default]
    WhenRisky,
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrewRules {
    pub rounds_before_asking: RoundLimit,
    pub failed_checks_before_asking: NonZeroU8,
    pub disputes_before_asking: NonZeroU8,
    pub stop_early_when: BTreeSet<StopRule>,
    pub security_look: SecurityLook,
}

impl Default for CrewRules {
    fn default() -> CrewRules {
        const TWO: NonZeroU8 = NonZeroU8::new(2).expect("2 is non-zero");
        const THREE: NonZeroU8 = NonZeroU8::new(3).expect("3 is non-zero");
        CrewRules {
            rounds_before_asking: RoundLimit::DEFAULT,
            failed_checks_before_asking: THREE,
            disputes_before_asking: TWO,
            stop_early_when: BTreeSet::from(StopRule::ALL),
            security_look: SecurityLook::WhenRisky,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewRun {
    pub members: CrewMembers,
    #[serde(default)]
    pub rules: CrewRules,
    pub round_limit: RoundLimit,
    pub max_parallel_builders: NonZeroU8,
    pub state: RunState,
}

impl CrewRun {
    pub fn start(members: CrewMembers, max_parallel_builders: NonZeroU8) -> CrewRun {
        CrewRun::start_with_rules(members, max_parallel_builders, CrewRules::default())
    }

    pub fn start_with_rules(
        members: CrewMembers,
        max_parallel_builders: NonZeroU8,
        rules: CrewRules,
    ) -> CrewRun {
        CrewRun {
            members,
            round_limit: rules.rounds_before_asking,
            rules,
            max_parallel_builders,
            state: RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(AgentState::Running))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrewRole {
    Orchestrator,
    Builder,
    Reviewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewMember {
    pub run_id: CrewRunId,
    pub role: CrewRole,
    pub slot_id: RosterSlotId,
    pub thread_id: ThreadId,
}

impl CrewRole {
    pub const ALL: [CrewRole; 3] = [
        CrewRole::Orchestrator,
        CrewRole::Builder,
        CrewRole::Reviewer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            CrewRole::Orchestrator => "orchestrator",
            CrewRole::Builder => "builder",
            CrewRole::Reviewer => "reviewer",
        }
    }
}

macro_rules! named_kinds {
    ($name:ident { $($variant:ident = $text:literal,)+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant,)+
        }

        impl $name {
            pub const ALL: [$name; [$($text),+].len()] = [$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)+
                }
            }
        }
    };
}

named_kinds!(CrewFeedKind {
    RunStopped = "run_stopped",
    BreakerTripped = "breaker_tripped",
    ApprovalRequested = "approval_requested",
    ApprovalResolved = "approval_resolved",
    QuestionAsked = "question_asked",
    QuestionResolved = "question_resolved",
    UsageLimitWaiting = "usage_limit_waiting",
    UsageLimitCancelled = "usage_limit_cancelled",
    McpIsolationWarning = "mcp_isolation_warning",
    ToolFailed = "tool_failed",
    SetContract = "set_contract",
    DispatchBuilder = "dispatch_builder",
    DeclareDone = "declare_done",
    SendBack = "send_back",
    Ready = "ready",
    SubmitReview = "submit_review",
    PausedByRestart = "paused_by_restart",
    ResumedByUser = "resumed_by_user",
    DisputeFinding = "dispute_finding",
    TestFilesPutBack = "test_files_put_back",
    OldTestsNotCompared = "old_tests_not_compared",
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisputeRuling {
    FixIt,
    LeaveIt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisputeRulingRequest {
    pub finding_id: FindingId,
    pub ruling: DisputeRuling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractAnswer {
    Approve,
    KeepAsItIs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractAnswerRequest {
    pub proposal_id: ProposalId,
    pub answer: ContractAnswer,
}

named_kinds!(CrewBoardKind {
    Note = "note",
    Question = "question",
    Guidance = "guidance",
    Clarification = "clarification",
    Escalation = "escalation",
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrewMembers {
    BuilderAndReviewer,
    OrchestratorBuilderAndReviewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum RunState {
    NoPrYet(CrewWork),
    WaitingForOtherCrewPr {
        other_crew_pr: PrNumber,
    },
    PrOpen {
        pr: PrNumber,
        work: CrewWork,
    },
    PrMerged {
        pr: PrNumber,
    },
    Ended {
        ended_in: PhaseSnapshot,
        reason: EndReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CrewWork {
    InPhase(Phase),
    Finished,
    PausedByBreaker {
        paused_in: PhaseSnapshot,
        trip: BreakerTrip,
    },
    PausedByRestart {
        phase: Phase,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Phase {
    WritingPlan(AgentState<PlanQuestion>),
    CheckingBaseBranch(BaseBranchCheck),
    Building {
        round: Round,
        parts: NonEmpty<PartRun>,
    },
    AutoCheck {
        round: Round,
    },
    Reviewing {
        round: Round,
        reviewer: AgentState<ReviewerNeverAsks>,
    },
    DecidingAfterReview {
        round: Round,
        decider: AgentState<DecisionQuestion>,
    },
    Landing(LandingStep),
}

impl Phase {
    pub fn snapshot(&self) -> PhaseSnapshot {
        match self {
            Phase::WritingPlan(_) => PhaseSnapshot::WritingPlan,
            Phase::CheckingBaseBranch(_) => PhaseSnapshot::CheckingBaseBranch,
            Phase::Building { round, .. } => PhaseSnapshot::Building(*round),
            Phase::AutoCheck { round } => PhaseSnapshot::AutoCheck(*round),
            Phase::Reviewing { round, .. } => PhaseSnapshot::Reviewing(*round),
            Phase::DecidingAfterReview { round, .. } => PhaseSnapshot::DecidingAfterReview(*round),
            Phase::Landing(_) => PhaseSnapshot::Landing,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartRun {
    pub part_id: PartId,
    pub builder: RosterSlotId,
    pub state: PartState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum PartState {
    WaitingForParts(NonEmpty<PartId>),
    WaitingForFreeBuilder,
    BuilderWorking(AgentState<BuilderQuestion>),
    CheckingBeforeMerge,
    FixingMergeConflict(AgentState<BuilderQuestion>),
    MergedIntoCrewBranch,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum UserRequestId {
    Approval(ApprovalId),
    Question(QuestionId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum UsageLimitResume {
    At(Timestamp),
    ResetTimeUnknown,
    NeedsYou(ContinuationId),
}

impl UsageLimitResume {
    pub fn from_reset_time(resets_at: Option<Timestamp>) -> Self {
        match resets_at {
            Some(at) => Self::At(at),
            None => Self::ResetTimeUnknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AgentState<Q> {
    Running,
    PausedForUsageLimit { resume: UsageLimitResume },
    WaitingForUser(NonEmpty<UserRequestId>),
    NeedsYou(Q),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewerNeverAsks {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanQuestion {
    ApprovePlan,
    NoTestCoversChangedCode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseBranchCheck {
    TestsRunning,
    BaseFailsWherePlanChanges,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum BuilderQuestion {
    OpenQuestion(BoardPostId),
    WontfixRequest(FindingId),
    WeakenContract(ProposalId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum DecisionQuestion {
    DeclareDone,
    DisputedBlocker(FindingId),
    WeakenContract(ProposalId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum LandingStep {
    UpdatingFromMain,
    FixingConflictWithMain(AgentState<BuilderQuestion>),
    AskingWhetherToKeepFinishLineTest,
    FittingFinishLineTestIntoSuite(AgentState<BuilderQuestion>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerTrip {
    NoBlockerResolved,
    BlockersIncreased,
    BlockerSurvivedTwoRounds,
    RoundLimitReached,
    TooManyWatchTriggers,
    TooManyCheckFailures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    StoppedByYou,
    KeptWorkAfterBreaker,
    DiscardedByYou,
    StoppedOnError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum PhaseSnapshot {
    WritingPlan,
    CheckingBaseBranch,
    Building(Round),
    AutoCheck(Round),
    Reviewing(Round),
    DecidingAfterReview(Round),
    Landing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum McpToolCatalog {
    Normal,
    Crew {
        role: CrewRole,
        tools: Vec<serde_json::Value>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrewToolRequest {
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CrewToolOutcome {
    Accepted { result: serde_json::Value },
    RetryMalformed { error: String },
    FailedMalformed { error: String },
    Refused { error: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crew_feed_and_board_kind_names_match_serde() {
        for kind in CrewFeedKind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
        for kind in CrewBoardKind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
    }

    #[test]
    fn crew_feed_and_board_kind_lists_match_expected_names_and_order() {
        let feed_names: Vec<&str> = CrewFeedKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(
            feed_names,
            vec![
                "run_stopped",
                "breaker_tripped",
                "approval_requested",
                "approval_resolved",
                "question_asked",
                "question_resolved",
                "usage_limit_waiting",
                "usage_limit_cancelled",
                "mcp_isolation_warning",
                "tool_failed",
                "set_contract",
                "dispatch_builder",
                "declare_done",
                "send_back",
                "ready",
                "submit_review",
                "paused_by_restart",
                "resumed_by_user",
                "dispute_finding",
                "test_files_put_back",
                "old_tests_not_compared",
            ]
        );
        let board_names: Vec<&str> = CrewBoardKind::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        assert_eq!(
            board_names,
            vec![
                "note",
                "question",
                "guidance",
                "clarification",
                "escalation",
            ]
        );
    }
}
