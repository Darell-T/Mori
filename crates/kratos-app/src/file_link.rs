use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use gpui::SharedString;

use crate::motion;

const CHECK_AGAIN: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLink {
    pub(crate) path: SharedString,
    pub(crate) line: Option<u32>,
}

impl FileLink {
    #[cfg(test)]
    pub(crate) fn find(text: &str, folder: &Path) -> Option<Self> {
        Self::find_in(text, &folder.canonicalize().ok()?)
    }

    fn find_in(text: &str, root: &Path) -> Option<Self> {
        let (path, line) = with_line(text);
        let file = root.join(path).canonicalize().ok()?;
        let inside = file.strip_prefix(root).ok()?;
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum Looked {
    Looking,
    Known(Option<FileLink>),
}

fn next_edition() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed)
}

pub(crate) struct ProjectFileLinks {
    folder: PathBuf,
    looked: RefCell<HashMap<String, Looked>>,
    wanted: RefCell<Vec<String>>,
    checked: Cell<Instant>,
    edition: Cell<u64>,
}

pub(crate) struct LookUp {
    folder: PathBuf,
    texts: Vec<String>,
}

pub(crate) type Found = Vec<(String, Option<FileLink>)>;

impl LookUp {
    pub(crate) fn run(self) -> Found {
        let root = self.folder.canonicalize().ok();
        self.texts
            .into_iter()
            .map(|text| {
                let found = root
                    .as_deref()
                    .and_then(|root| FileLink::find_in(&text, root));
                (text, found)
            })
            .collect()
    }
}

impl ProjectFileLinks {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            looked: RefCell::default(),
            wanted: RefCell::default(),
            checked: Cell::new(motion::instant()),
            edition: Cell::new(next_edition()),
        }
    }

    pub(crate) fn nowhere() -> Self {
        Self::new(PathBuf::new())
    }

    pub(crate) fn edition(&self) -> u64 {
        self.edition.get()
    }

    pub(crate) fn find(&self, text: &str) -> Option<FileLink> {
        looks_like_a_path(text).then(|| self.find_any(text))?
    }

    pub(crate) fn find_any(&self, text: &str) -> Option<FileLink> {
        if self.folder.as_os_str().is_empty() {
            return None;
        }
        let mut looked = self.looked.borrow_mut();
        match looked.get(text) {
            Some(Looked::Known(found)) => found.clone(),
            Some(Looked::Looking) => None,
            None => {
                looked.insert(text.to_owned(), Looked::Looking);
                self.wanted.borrow_mut().push(text.to_owned());
                None
            }
        }
    }

    pub(crate) fn to_look_up(&self) -> Option<LookUp> {
        let now = motion::instant();
        let mut texts = self.wanted.take();
        if now.saturating_duration_since(self.checked.get()) >= CHECK_AGAIN {
            self.checked.set(now);
            let looked = self.looked.borrow();
            let known = looked
                .iter()
                .filter(|(_, looked)| **looked != Looked::Looking);
            texts.extend(known.map(|(text, _)| text.clone()));
        }
        (!texts.is_empty()).then(|| LookUp {
            folder: self.folder.clone(),
            texts,
        })
    }

    pub(crate) fn learn(&self, found: Found) -> bool {
        let mut looked = self.looked.borrow_mut();
        let mut has_news = false;
        for (text, found) in found {
            let shown = match looked.get(&text) {
                Some(Looked::Known(shown)) => shown.as_ref(),
                Some(Looked::Looking) | None => None,
            };
            has_news |= shown != found.as_ref();
            looked.insert(text, Looked::Known(found));
        }
        if has_news {
            self.edition.set(next_edition());
        }
        has_news
    }
}

pub(crate) struct LinksByFolder {
    known: HashMap<PathBuf, Rc<ProjectFileLinks>>,
    here: Rc<ProjectFileLinks>,
}

impl LinksByFolder {
    pub(crate) fn at(folder: PathBuf) -> Self {
        let here = Rc::new(ProjectFileLinks::new(folder.clone()));
        Self {
            known: HashMap::from([(folder, here.clone())]),
            here,
        }
    }

    pub(crate) fn go_to(&mut self, folder: PathBuf) {
        let links = self
            .known
            .entry(folder)
            .or_insert_with_key(|folder| Rc::new(ProjectFileLinks::new(folder.clone())));
        self.here = links.clone();
    }

    pub(crate) fn here(&self) -> &Rc<ProjectFileLinks> {
        &self.here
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

    fn look_up(links: &ProjectFileLinks) -> bool {
        let look_up = links.to_look_up().expect("something to look up");
        links.learn(look_up.run())
    }

    #[test]
    fn only_files_that_exist_in_the_folder_are_links() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("notes.md"), "notes").unwrap();
        let links = ProjectFileLinks::new(temp.path().to_path_buf());
        for text in ["notes.md:3", "missing.md", "PaneState::new"] {
            assert_eq!(links.find(text), None, "nothing is known at first");
        }
        assert!(look_up(&links));
        assert_eq!(
            links.find("notes.md:3"),
            Some(FileLink {
                path: "notes.md".into(),
                line: Some(3)
            })
        );
        assert_eq!(links.find("missing.md"), None);
        assert_eq!(links.find("PaneState::new"), None);
        let nowhere = ProjectFileLinks::nowhere();
        assert_eq!(nowhere.find("notes.md"), None);
        assert!(nowhere.to_look_up().is_none());
    }

    #[test]
    fn a_path_is_looked_up_once_until_it_is_time_to_check_again() {
        let temp = tempfile::tempdir().unwrap();
        let links = ProjectFileLinks::new(temp.path().to_path_buf());
        let first = links.edition();
        links.find("later.md");
        let looking = links.to_look_up().unwrap();
        links.find("later.md");
        assert!(links.to_look_up().is_none(), "it is being looked up");
        assert!(!links.learn(looking.run()));
        assert_eq!(links.edition(), first, "nothing on screen changes");
        fs::write(temp.path().join("later.md"), "").unwrap();
        assert!(links.to_look_up().is_none());
        motion::advance(CHECK_AGAIN);
        assert!(look_up(&links));
        assert_ne!(links.edition(), first);
        assert!(links.find("later.md").is_some());
    }

    #[test]
    fn a_folder_you_come_back_to_still_knows_its_files() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(one.path().join("notes.md"), "").unwrap();
        let mut links = LinksByFolder::at(one.path().to_path_buf());
        links.here().find("notes.md");
        look_up(links.here());
        links.go_to(two.path().to_path_buf());
        assert_eq!(links.here().find("notes.md"), None);
        links.go_to(one.path().to_path_buf());
        assert!(links.here().find("notes.md").is_some());
    }
}
