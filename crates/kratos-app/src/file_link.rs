use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsString,
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use gpui::SharedString;

use crate::motion;

const CHECK_AGAIN: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineRange {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl From<u32> for LineRange {
    fn from(start: u32) -> Self {
        Self { start, end: start }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLink {
    pub(crate) path: SharedString,
    pub(crate) lines: Option<LineRange>,
}

type Index = OnceLock<HashMap<OsString, Vec<PathBuf>>>;

impl FileLink {
    pub(crate) fn line(&self) -> Option<u32> {
        self.lines.map(|lines| lines.start)
    }

    #[cfg(test)]
    pub(crate) fn find(text: &str, folder: &Path) -> Option<Self> {
        Self::find_in(text, &folder.canonicalize().ok()?, &Index::new())
    }

    fn find_in(text: &str, root: &Path, index: &Index) -> Option<Self> {
        let (path, lines) = with_line(text);
        let path = local_path(path)?;
        let file = root.join(&path);
        let file = match file.canonicalize() {
            Ok(exact) => exact,
            Err(_) => root
                .join(unique_suffix(root, &path, index)?)
                .canonicalize()
                .ok()?,
        };
        let inside = file.strip_prefix(root).ok()?;
        file.is_file().then(|| Self {
            path: inside.to_string_lossy().replace('\\', "/").into(),
            lines,
        })
    }
}

fn local_path(text: &str) -> Option<PathBuf> {
    let path = if let Some(uri) = text.strip_prefix("file://") {
        let local = uri
            .strip_prefix("localhost")
            .filter(|path| path.starts_with('/'))
            .unwrap_or(uri);
        let local = if local.starts_with('/') && local.as_bytes().get(2) == Some(&b':') {
            &local[1..]
        } else {
            local
        };
        local.replace("%20", " ")
    } else if text.contains("://") {
        return None;
    } else {
        text.to_owned()
    };
    let path = path.replace('\\', "/");
    (!path.starts_with("//")).then(|| PathBuf::from(path))
}

fn unique_suffix<'a>(root: &Path, path: &Path, index: &'a Index) -> Option<&'a Path> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let name = path.file_name()?;
    let files = index.get_or_init(|| index_files(root));
    let mut matches = files
        .get(name)?
        .iter()
        .filter(|candidate| candidate.ends_with(path));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn index_files(root: &Path) -> HashMap<OsString, Vec<PathBuf>> {
    let mut files = HashMap::<_, Vec<_>>::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = root.join(&dir).read_dir() else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let path = dir.join(&name);
            if kind.is_file() {
                files.entry(name).or_default().push(path);
            } else if kind.is_dir()
                && !matches!(
                    name.to_str(),
                    Some(".git" | "target" | "node_modules" | ".next" | "dist")
                )
            {
                pending.push(path);
            }
        }
    }
    files
}

fn line_range(text: &str) -> Option<LineRange> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let start = first.parse().ok()?;
    let end = last.trim_start_matches('L').parse().ok()?;
    (start > 0 && end >= start).then_some(LineRange { start, end })
}

fn with_line(text: &str) -> (&str, Option<LineRange>) {
    if let Some((path, span)) = text.rsplit_once("#L") {
        return (path, line_range(span));
    }
    let Some((path, last)) = text.rsplit_once(':') else {
        return (text, None);
    };
    let Some(span) = line_range(last) else {
        return (text, None);
    };
    if let Some((file, line)) = path.rsplit_once(':')
        && let Ok(start) = line.parse::<u32>()
    {
        return (file, Some(start.into()));
    }
    (path, Some(span))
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
    index: RefCell<Arc<Index>>,
    looked: RefCell<HashMap<String, Looked>>,
    wanted: RefCell<Vec<String>>,
    checked: Cell<Instant>,
    edition: Cell<u64>,
}

pub(crate) struct LookUp {
    folder: PathBuf,
    texts: Vec<String>,
    index: Arc<Index>,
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
                    .and_then(|root| FileLink::find_in(&text, root, &self.index));
                (text, found)
            })
            .collect()
    }
}

impl ProjectFileLinks {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            index: RefCell::default(),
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
            self.index.replace(Arc::default());
            let looked = self.looked.borrow();
            let known = looked
                .iter()
                .filter(|(_, looked)| **looked != Looked::Looking);
            texts.extend(known.map(|(text, _)| text.clone()));
        }
        (!texts.is_empty()).then(|| LookUp {
            folder: self.folder.clone(),
            index: self.index.borrow().clone(),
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
        assert_eq!(
            with_line("src/main.rs:12:5"),
            ("src/main.rs", Some(12.into()))
        );
        assert_eq!(
            with_line("src/main.rs:12"),
            ("src/main.rs", Some(12.into()))
        );
        for suffix in ["#L12-L20", ":12-20"] {
            assert_eq!(
                with_line(&format!("src/main.rs{suffix}")),
                ("src/main.rs", Some(LineRange { start: 12, end: 20 }))
            );
        }
        assert_eq!(
            with_line("src/main.rs#L12"),
            ("src/main.rs", Some(12.into()))
        );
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
    fn project_suffixes_are_unique_and_file_uris_keep_ranges() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in [
            "src/claude",
            "other",
            "target",
            ".next",
            "node_modules",
            "dist",
            ".git",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("policy.rs"), "").unwrap();
            if dir != "other" {
                fs::write(root.join(dir).join("unique.rs"), "").unwrap();
            }
        }
        fs::write(root.join("src/title bar.rs"), "").unwrap();
        let find = |text| FileLink::find(text, root);
        assert!(find("policy.rs").is_none());
        assert_eq!(find("unique.rs").unwrap().path, "src/claude/unique.rs");
        assert_eq!(
            find("claude/policy.rs").unwrap().path,
            "src/claude/policy.rs"
        );
        assert_eq!(find("title bar.rs").unwrap().path, "src/title bar.rs");
        let path = root
            .join("src/title bar.rs")
            .to_string_lossy()
            .replace('\\', "/")
            .replace(' ', "%20");
        let uri = format!("file:///{}#L2-L5", path.trim_start_matches('/'));
        assert_eq!(
            find(&uri).unwrap().lines,
            Some(LineRange { start: 2, end: 5 })
        );
        fs::write(root.join("policy.rs"), "").unwrap();
        assert_eq!(find("policy.rs").unwrap().path, "policy.rs");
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
                lines: Some(3.into())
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
    fn an_index_refresh_drops_a_basename_that_became_ambiguous() {
        let root = tempfile::tempdir().unwrap();
        let links = ProjectFileLinks::new(root.path().into());
        for dir in ["a", "b"] {
            let folder = root.path().join(dir);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("notes.md"), "").unwrap();
            links.find("notes.md");
            motion::advance(CHECK_AGAIN);
            assert!(look_up(&links));
            assert_eq!(links.find("notes.md").is_some(), dir == "a");
        }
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
