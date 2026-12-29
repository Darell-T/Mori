use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui::SharedString;

const CHECK_AGAIN: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLink {
    pub(crate) path: SharedString,
    pub(crate) line: Option<u32>,
}

impl FileLink {
    pub(crate) fn find(text: &str, folder: &Path) -> Option<Self> {
        let (path, line) = with_line(text);
        let root = folder.canonicalize().ok()?;
        let file = root.join(path).canonicalize().ok()?;
        let inside = file.strip_prefix(&root).ok()?;
        file.is_file().then(|| Self {
            path: inside.to_string_lossy().replace('\\', "/").into(),
            line,
        })
    }
}

fn with_line(text: &str) -> (&str, Option<u32>) {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if let Some((path, line)) = text.rsplit_once("#L") {
        let first = line.split('-').next().unwrap_or(line);
        if is_number(first) {
            return (path, first.parse().ok());
        }
    }
    let mut path = text;
    let mut line = None;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((head, tail)) if is_number(tail) => {
                line = tail.parse().ok();
                path = head;
            }
            _ => break,
        }
    }
    (path, line)
}

struct Looked {
    at: Instant,
    found: Option<FileLink>,
}

pub(crate) struct ProjectFileLinks {
    folder: PathBuf,
    looked: RefCell<HashMap<String, Looked>>,
}

impl ProjectFileLinks {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            looked: RefCell::default(),
        }
    }

    pub(crate) fn nowhere() -> Self {
        Self::new(PathBuf::new())
    }

    pub(crate) fn find(&self, text: &str) -> Option<FileLink> {
        if self.folder.as_os_str().is_empty() || !looks_like_a_path(text) {
            return None;
        }
        let mut looked = self.looked.borrow_mut();
        if let Some(before) = looked.get(text)
            && before.at.elapsed() < CHECK_AGAIN
        {
            return before.found.clone();
        }
        let found = FileLink::find(text, &self.folder);
        looked.insert(
            text.to_owned(),
            Looked {
                at: Instant::now(),
                found: found.clone(),
            },
        );
        found
    }
}

fn looks_like_a_path(text: &str) -> bool {
    text.contains(['.', '/', '\\']) && !text.contains(['\n', '(', '<', '*', '"'])
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_path_keeps_its_line_and_drops_the_column() {
        assert_eq!(with_line("src/main.rs:12:5"), ("src/main.rs", Some(12)));
        assert_eq!(with_line("src/main.rs:12"), ("src/main.rs", Some(12)));
        assert_eq!(with_line("src/main.rs#L12-L20"), ("src/main.rs", Some(12)));
        assert_eq!(with_line("src/main.rs"), ("src/main.rs", None));
        assert_eq!(with_line(r"C:\work\a.rs"), (r"C:\work\a.rs", None));
    }

    #[test]
    fn links_cannot_escape_the_project_folder() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(temp.path().join("secret.txt"), "secret").unwrap();
        assert_eq!(FileLink::find("../secret.txt", &project), None);
        assert_eq!(FileLink::find("../secret.txt:1", &project), None);
    }

    #[test]
    fn only_files_that_exist_in_the_folder_are_links() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("notes.md"), "notes").unwrap();
        let links = ProjectFileLinks::new(temp.path().to_path_buf());
        assert_eq!(
            links.find("notes.md:3"),
            Some(FileLink {
                path: "notes.md".into(),
                line: Some(3)
            })
        );
        assert_eq!(links.find("missing.md"), None);
        assert_eq!(links.find("PaneState::new"), None);
        assert_eq!(ProjectFileLinks::nowhere().find("notes.md"), None);
    }
}
