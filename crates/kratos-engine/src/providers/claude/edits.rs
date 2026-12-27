use std::path::Path;

use kratos_claude_client::CanUseTool;
use kratos_protocol::{ApprovalRequest, CappedText, FileChange, FileChangeKind};
use serde::Deserialize;
use serde_json::Value;

use super::permissions::edit_path;
use crate::providers::changes::DIFF_BYTES;
use crate::providers::hunks::hunk;

const SHOWN_CHANGE_BYTES: usize = 16 * 1024;
const READABLE_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Replacement {
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Deserialize)]
struct Replacements {
    edits: Vec<Replacement>,
}

struct ShownEdit {
    kind: FileChangeKind,
    text: String,
    reason: Option<String>,
}

pub(super) fn approval(tool: &CanUseTool, folder: &str) -> Option<ApprovalRequest> {
    let path = edit_path(&tool.tool_name, &tool.input)?;
    let file = Path::new(folder).join(path);
    let edit = match tool.tool_name.as_str() {
        "Write" => written(tool.input["content"].as_str()?, &file),
        "Edit" => replaced(
            &[Replacement::deserialize(&tool.input).ok()?],
            &readable_text(&file),
        ),
        "MultiEdit" => replaced(
            &Replacements::deserialize(&tool.input).ok()?.edits,
            &readable_text(&file),
        ),
        _ => return None,
    };
    Some(ApprovalRequest::FileChanges {
        changes: vec![FileChange {
            path: path.to_owned(),
            kind: edit.kind,
            diff: CappedText::new(&edit.text, SHOWN_CHANGE_BYTES),
        }],
        reason: edit.reason,
    })
}

pub(super) fn unseen(path: &str) -> FileChange {
    FileChange {
        path: path.to_owned(),
        kind: FileChangeKind::Update { move_path: None },
        diff: CappedText::new("", 0),
    }
}

pub(super) fn made(path: &str, response: &Value) -> FileChange {
    if response["type"] == "create"
        && let Some(content) = response["content"].as_str()
    {
        return FileChange {
            path: path.to_owned(),
            kind: FileChangeKind::Add,
            diff: CappedText::new(content, DIFF_BYTES),
        };
    }
    let hunks = response["structuredPatch"].as_array();
    let patch: String = hunks.into_iter().flatten().filter_map(patch_hunk).collect();
    FileChange {
        diff: CappedText::new(&patch, DIFF_BYTES),
        ..unseen(path)
    }
}

fn patch_hunk(hunk: &Value) -> Option<String> {
    let [old_start, old_lines, new_start, new_lines] =
        ["oldStart", "oldLines", "newStart", "newLines"].map(|name| hunk[name].as_u64());
    let mut text = format!(
        "@@ -{},{} +{},{} @@\n",
        old_start?, old_lines?, new_start?, new_lines?
    );
    for line in hunk["lines"].as_array()?.iter().filter_map(Value::as_str) {
        text.push_str(line);
        text.push('\n');
    }
    Some(text)
}

fn readable_text(file: &Path) -> String {
    let is_readable = file
        .metadata()
        .is_ok_and(|about| about.is_file() && about.len() <= READABLE_FILE_BYTES);
    if is_readable {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .replace("\r\n", "\n")
    } else {
        String::new()
    }
}

fn written(content: &str, file: &Path) -> ShownEdit {
    if !file.exists() {
        return ShownEdit {
            kind: FileChangeKind::Add,
            text: content.to_owned(),
            reason: None,
        };
    }
    ShownEdit {
        kind: FileChangeKind::Update { move_path: None },
        text: hunk(1, "", content),
        reason: Some("This replaces everything in the file.".to_owned()),
    }
}

fn replaced(edits: &[Replacement], current: &str) -> ShownEdit {
    ShownEdit {
        kind: FileChangeKind::Update { move_path: None },
        text: edits
            .iter()
            .map(|edit| {
                hunk(
                    first_line_of(&edit.old_string, current),
                    &edit.old_string,
                    &edit.new_string,
                )
            })
            .collect(),
        reason: edits
            .iter()
            .any(|edit| edit.replace_all)
            .then(|| "This changes every matching place in the file.".to_owned()),
    }
}

fn first_line_of(old: &str, current: &str) -> usize {
    current
        .find(old)
        .map_or(1, |at| current[..at].matches('\n').count() + 1)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn shown(tool_name: &str, input: Value, folder: &Path) -> (FileChange, Option<String>) {
        let tool = CanUseTool {
            tool_name: tool_name.to_owned(),
            input,
            tool_use_id: "tool-1".to_owned(),
            permission_suggestions: Vec::new(),
            mcp_server: None,
            details: std::collections::BTreeMap::new(),
        };
        match approval(&tool, &folder.to_string_lossy()) {
            Some(ApprovalRequest::FileChanges {
                mut changes,
                reason,
            }) => (changes.remove(0), reason),
            other => panic!("an edit asks as a file change: {other:?}"),
        }
    }

    #[test]
    fn an_edit_shows_its_lines_where_they_are_in_the_file() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("a.rs"),
            "one\r\ntwo\r\nthree\r\nfour\r\n",
        )
        .unwrap();
        let (change, reason) = shown(
            "Edit",
            json!({ "file_path": "a.rs", "old_string": "two\nthree\nfour", "new_string": "two\n3\nfour" }),
            folder.path(),
        );
        assert_eq!(change.path, "a.rs");
        assert_eq!(change.kind, FileChangeKind::Update { move_path: None });
        assert_eq!(
            change.diff.text,
            "@@ -2,3 +2,3 @@\n two\n-three\n+3\n four\n"
        );
        assert_eq!(reason, None);
    }

    #[test]
    fn several_edits_show_one_block_each_and_say_when_every_match_changes() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.rs"), "a\nb\nc\n").unwrap();
        let (change, reason) = shown(
            "MultiEdit",
            json!({ "file_path": "a.rs", "edits": [
                { "old_string": "a", "new_string": "A" },
                { "old_string": "c", "new_string": "", "replace_all": true },
            ] }),
            folder.path(),
        );
        assert_eq!(
            change.diff.text,
            "@@ -1,1 +1,1 @@\n-a\n+A\n@@ -3,1 +3,0 @@\n-c\n"
        );
        assert!(reason.unwrap().contains("every matching place"));
    }

    #[test]
    fn a_new_file_shows_its_text_and_an_overwrite_says_it_replaces_the_file() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("old.rs"), "secret\n").unwrap();
        let write = |path: &str| {
            shown(
                "Write",
                json!({ "file_path": path, "content": "hello\n" }),
                folder.path(),
            )
        };
        let (added, reason) = write("new.rs");
        assert_eq!(
            (added.kind, added.diff.text.as_str(), reason),
            (FileChangeKind::Add, "hello\n", None)
        );
        let (replaced, reason) = write("old.rs");
        assert_eq!(replaced.diff.text, "@@ -1,0 +1,1 @@\n+hello\n");
        assert!(reason.unwrap().contains("replaces everything"));
    }
}
