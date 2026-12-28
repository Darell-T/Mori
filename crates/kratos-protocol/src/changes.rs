use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadChanges {
    pub baseline: ChangesBaseline,
    pub files: Vec<ChangedFile>,
    pub truncated: bool,
}

impl ThreadChanges {
    pub fn none_since(baseline: ChangesBaseline) -> ThreadChanges {
        ThreadChanges {
            baseline,
            files: Vec::new(),
            truncated: false,
        }
    }

    pub fn added(&self) -> u64 {
        self.files.iter().map(|file| file.added).sum()
    }

    pub fn removed(&self) -> u64 {
        self.files.iter().map(|file| file.removed).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChangesBaseline {
    NoTurnYet,
    Unavailable,
    Tree { tree: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    pub path: String,
    #[serde(flatten)]
    pub status: ChangedFileStatus,
    pub added: u64,
    pub removed: u64,
    pub diff: String,
    pub shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ChangedFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed { from: String },
    Untracked,
}
