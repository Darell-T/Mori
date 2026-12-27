use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct HelperStarted {
    pub task_id: String,
    pub run_id: Option<String>,
    pub tool_use_id: Option<String>,
    pub description: String,
    pub parent_task_id: Option<String>,
    pub prompt: Option<String>,
    #[serde(default)]
    pub is_backgrounded: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TaskUpdated {
    pub task_id: String,
    pub run_id: Option<String>,
    pub patch: TaskPatch,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TaskPatch {
    pub status: Option<TaskStatus>,
    pub error: Option<String>,
    pub is_backgrounded: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
    #[serde(alias = "stopped")]
    Killed,
    #[default]
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct EndedTask {
    pub task_id: String,
    pub run_id: Option<String>,
    pub status: TaskStatus,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Background {
    HelperStarted(HelperStarted),
    Updated(TaskUpdated),
    Running(usize),
    Ended(EndedTask),
}

impl Background {
    pub(crate) fn of(raw: &Value) -> Option<Background> {
        match raw["subtype"].as_str()? {
            "background_tasks_changed" => Some(Self::Running(raw["tasks"].as_array()?.len())),
            "task_notification" => {
                Some(Self::Ended(EndedTask::deserialize(raw).unwrap_or_default()))
            }
            "task_updated" => TaskUpdated::deserialize(raw).ok().map(Self::Updated),
            "task_started" if raw["task_type"] == "local_agent" && raw["ambient"] != true => {
                HelperStarted::deserialize(raw)
                    .ok()
                    .map(Self::HelperStarted)
            }
            _ => None,
        }
    }
}
