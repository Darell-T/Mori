use serde::{Deserialize, Serialize};

use crate::{
    AgentItem, ContextUsage, RunningTests, Seq, TestRunEnd, TestRunId, ThreadEvent, ThreadId, Todo,
    TurnId, UsageReport,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Subscribe { thread_id: ThreadId, after: Seq },
    Unsubscribe { thread_id: ThreadId },
    WatchUsage,
    UnwatchUsage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    Event {
        event: ThreadEvent,
    },
    Error {
        message: String,
    },
    Live {
        thread_id: ThreadId,
        update: LiveUpdate,
    },
    Usage {
        report: UsageReport,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LiveUpdate {
    ReplyDelta {
        turn_id: TurnId,
        item_id: String,
        delta: String,
    },
    Snapshot {
        turn_id: TurnId,
        replies: Vec<ReplySoFar>,
    },
    ItemStarted {
        turn_id: TurnId,
        item: AgentItem,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    OutputDelta {
        turn_id: TurnId,
        item_id: String,
        delta: String,
    },
    Todos {
        turn_id: TurnId,
        todos: Vec<Todo>,
    },
    Thinking {
        turn_id: TurnId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading: Option<String>,
    },
    Context {
        turn_id: TurnId,
        usage: ContextUsage,
    },
    Compacting {
        turn_id: TurnId,
    },
    Waiting {
        reason: String,
    },
    TestsStarted {
        run: RunningTests,
    },
    TestOutput {
        run_id: TestRunId,
        delta: String,
    },
    TestsEnded {
        run_id: TestRunId,
        #[serde(flatten)]
        end: TestRunEnd,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplySoFar {
    pub item_id: String,
    pub text: String,
}
