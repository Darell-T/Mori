mod antigravity;
mod connection;
mod protocol;

pub use antigravity::{LocateError, locate_agy};
pub use connection::{
    Agent, ConnectError, Exit, Incoming, Launch, PermissionAsk, PromptId, RequestError, connect,
};
pub use protocol::{
    AgentCapabilities, AgentInfo, Choice, ConfigOption, Content, EnvVariable, Initialized,
    McpServer, NewSession, PermissionOption, PermissionOptionKind, PermissionRequest, PromptBlock,
    SessionCapabilities, SessionId, SessionSettings, SessionUpdate, SlashCommand, StopReason,
    ToolCall, ToolKind, ToolStatus,
};

pub const PROTOCOL_VERSION: u16 = 1;
