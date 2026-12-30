macro_rules! string_id {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: String) -> $name {
                $name(id)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

mod advisor;
mod api;
mod approvals;
mod changes;
mod cli;
mod context;
mod context_limit;
mod events;
mod helper_threads;
mod helpers;
mod messages;
mod places;
mod report_format;
mod reviews;
pub mod routes;
mod skills;
mod socket;
mod test_runs;
mod text;
mod threads;
mod time;
mod todos;
mod tool_rules;
mod turns;
mod usage;
mod workspaces;

pub use advisor::*;
pub use api::{CLIENT_TOKEN_FILE, DEFAULT_PORT, ErrorBody, HOME_VAR, Health, engine_home};
pub use approvals::{
    AnswerQuestion, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest,
    AskReason, AskedIn, DecideApproval, ExtraAccess, NetworkAccess, PathAccess, PathAccessMode,
    Question, QuestionId, QuestionItem, QuestionOption, QuestionOutcome,
};
pub use changes::{ChangedFile, ChangedFileStatus, ChangesBaseline, ThreadChanges};
pub use cli::{CliRelease, CliUpdate};
pub use context::{
    CompactStart, CompactedSize, Compaction, ContextItem, ContextPart, ContextReport,
};
pub use context_limit::ContextLimit;
pub use events::{PauseReason, Seq, ThreadEvent, ThreadEventBody, TurnOrigin};
pub use helper_threads::{
    ChosenModel, CodeWriter, HelperKind, HelperModel, HelperModels, HelperOf, OfferedModel,
    ProviderModels, ProviderOffer, SetCodeWriter, SetHelperModel, StartHelper, after_note,
};
pub use helpers::{
    ClaimHelperDeliveries, ClaimHelperDeliveriesReply, ClaimHelperDelivery, DeliveryOutcome,
    Helper, HelperDeliveryClaim, HelperEnd, HelperId, HelperMessageDirection, HelperRunId,
    HelperRunState,
};
pub use messages::{
    Message, MessageId, MessageInput, MessageOrigin, MessageStatus, QueueFull, SendMessage,
};
pub use places::{
    ArchiveThread, ArchivedThread, Cleanup, CommitThread, Committed, CreatePullRequest, LeftFiles,
    Ownership, Place, PlaceRequest, ProjectWorktree, PullRequest, ThreadDiff, Worktree, WorktreeId,
};
pub use report_format::{ReportFormat, ReportFormatError};
pub use reviews::{
    AfterFinding, AfterReview, AskForReview, ChatReviewChoice, ChatReviews, MostRounds, Problem,
    ProblemPlace, ProjectReviewFile, Review, ReviewDecision, ReviewId, ReviewOverview,
    ReviewResult, ReviewSettings, ReviewStep, ReviewWhen, SetChatReviewChoice,
    SetProjectReviewFile,
};
pub use skills::{Skill, SlashCommand, ThreadSkills};
pub use socket::{
    ActiveHook, ClientMessage, HookId, HookState, LiveUpdate, ReplySoFar, ServerMessage,
};
pub use test_runs::{
    ProjectTests, RunTests, RunTestsWhen, RunningTests, SetProjectTests, TestCommand, TestProof,
    TestReport, TestRun, TestRunEnd, TestRunId, TestRunner, UnclearResult, VanishedTests,
    WorkProof,
};
pub use text::{RequiredText, is_javascript_whitespace};
pub use threads::{
    AccessLimit, CreateThread, Effort, GetReady, HandOffThread, ListEvents, ListThreads,
    Permission, Provider, StartSideChat, Thread, ThreadDetails, ThreadId, ThreadRelation,
    ThreadSettings, ThreadStatus, ThreadSummary,
};
pub use time::{Timestamp, TimestampError};
pub use todos::{Todo, TodoStatus};
pub use tool_rules::{SavedToolRule, SetToolRule, ToolKind, ToolRule};
pub use turns::{
    AgentItem, CappedText, CommandPurpose, CommandResult, ContextUsage, EditActivity, FileChange,
    FileChangeKind, ItemStatus, TurnChanges, TurnId, TurnOutcome,
};
pub use usage::{
    AccountUsage, Allowance, Continuation, ContinuationId, ContinuationState, UsageBucket,
    UsageReport, UsageWait, UsageWindow,
};
pub use workspaces::{CreateWorkspace, Workspace, WorkspaceId};
