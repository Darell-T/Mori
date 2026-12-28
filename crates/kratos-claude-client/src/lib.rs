mod connection;
mod context;
mod hooks;
mod launch;
mod locate;
mod protocol;
mod release;
mod tasks;
mod transcript;
mod usage;

pub use connection::{
    Claude, ConnectError, Control, Exit, ExitCause, Incoming, IncomingControl, MAX_LINE_BYTES,
    RequestError, connect,
};
pub use context::{
    CompactBoundary, CompactProgress, CompactTrigger, ContextAgent, ContextCategory, ContextRead,
    ContextSkills, ContextTool, MemoryFile,
};
pub use hooks::{HookNews, HookStage};
pub use launch::{BuiltInTools, HookEvents, Launch, McpConfig, PermissionMode, SettingSource};
pub use locate::{LocateError, locate_claude};
pub use protocol::{
    Account, Assistant, CanUseTool, ControlRequest, Elicitation, HookCallback, HookMatcher,
    Initialize, Initialized, McpServer, Model, ParseError, RateLimitEvent, RateLimitInfo,
    SessionInit, SlashCommand, StreamEvent, StreamMessage, TurnOutcome, TurnResult, UnifiedWindows,
    UsageWindow,
};
pub use release::{
    Latest, ParseVersionError, ReleaseError, UPDATE_LIMIT, Version, check_native,
    installed_version, latest_version, update,
};
pub use tasks::{Background, EndedTask, HelperStarted, TaskPatch, TaskStatus, TaskUpdated};
pub use transcript::{
    DeliveredMessages, SessionId, SessionStart, TranscriptError, delivered_message_ids,
    transcript_path,
};
pub use usage::{
    ApiRetry, IterationTokens, LimitWindow, RateLimitStatus, RateLimitType, RateLimits,
    TurnContext, UsageRead,
};
