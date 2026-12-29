use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task, Window};
use gpui_base::input::TextareaState;

use crate::{
    attached,
    cli::CommandError,
    code::CodeStyle,
    diff::{Diff, Shape},
    git::{self, Branch, Change, ChangedFile, Head, Look, Scope, Seen, Snapshot},
    motion::Glide,
    open_in::OpenIn,
    pulls,
    refresh::{Reading, Refresh},
    ui,
};

mod aiming;
mod chat;
mod comments;
mod minimap;
mod open_change;
#[cfg(test)]
mod tests;
mod unfinished_comment;
mod unseen;
mod view;

use aiming::Aiming;
use chat::{AFTER_AN_EDIT, ChatChanges, Wanted};
pub(crate) use chat::{ChatFile, ChatSource, Showing, lines_changed};
use comments::{Comment, Comments};
use minimap::FileList;
use open_change::{OpenChange, Undo};
use unfinished_comment::{UnfinishedComment, UnfinishedComments};
use unseen::Unseen;
pub(crate) use unseen::{Afterwards, Sight};
use view::Size;
pub(crate) use view::status_badge;

pub(crate) struct GitTab {
    project: ProjectChanges,
    chat: ChatChanges,
    wanted: Option<Wanted>,
    unfinished_elsewhere: HashMap<PathBuf, Unfinished>,
    showing: Showing,
    aiming: Aiming,
    unseen: Unseen,
    sight: Sight,
    file_list: FileList,
    shape: Shape,
    comments: Comments,
    style: CodeStyle,
    open_in: Entity<OpenIn>,
    scroll: Glide,
    size: Size,
    watching: Watch,
    edition: usize,
}

struct Looked {
    snapshot: Snapshot,
    seen: Seen,
}

struct ProjectChanges {
    folder: PathBuf,
    read: Reading<Looked>,
    reading: Refresh,
    open: Option<OpenChange>,
    unfinished: Unfinished,
}

struct Unfinished {
    commit: CommitForm,
    comments: HashMap<String, UnfinishedComments>,
}

struct CommitForm {
    message: Entity<TextareaState>,
    ticks: HashMap<String, Tick>,
    activity: Activity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tick {
    Included,
    LeftOut,
}

impl ProjectChanges {
    fn unread(folder: PathBuf, unfinished: Unfinished) -> Self {
        Self {
            folder,
            read: Reading::Loading,
            reading: Refresh::Idle,
            open: None,
            unfinished,
        }
    }
}

impl Unfinished {
    fn new(window: &mut Window, cx: &mut Context<GitTab>) -> Self {
        Self {
            commit: CommitForm::new(window, cx),
            comments: HashMap::new(),
        }
    }

    fn is_worth_keeping(&self, cx: &Context<GitTab>) -> bool {
        self.commit.is_unfinished(cx) || !self.comments.is_empty()
    }

    fn forget_blank_comments(&mut self, except: Option<&str>, cx: &Context<GitTab>) {
        self.comments
            .retain(|path, comment| except == Some(path) || !comment.is_blank(cx));
    }
}

impl CommitForm {
    fn new(window: &mut Window, cx: &mut Context<GitTab>) -> Self {
        Self {
            message: cx.new(|cx| ui::textarea((1, 4), "Say what changed", window, cx)),
            ticks: HashMap::new(),
            activity: Activity::Idle,
        }
    }

    fn is_unfinished(&self, cx: &Context<GitTab>) -> bool {
        self.activity.is_busy()
            || !self.ticks.is_empty()
            || !self.message.read(cx).value().is_empty()
    }

    fn summary(&self, cx: &App) -> String {
        self.message.read(cx).value().trim().to_owned()
    }

    fn put_receipt_away(&mut self) {
        if matches!(self.activity, Activity::Done(Said::Committed(_))) {
            self.activity = Activity::Idle;
        }
    }

    fn clear_if_unchanged(&self, submitted: &str, window: &mut Window, cx: &mut Context<GitTab>) {
        self.message.update(cx, |message, cx| {
            if message.value().trim() == submitted {
                message.set_value("", window, cx);
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    Commit,
    CommitAndPush,
    Push,
    CreatePr,
}

impl Doing {
    fn id(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::CommitAndPush => "commit-and-push",
            Self::Push => "push",
            Self::CreatePr => "create-pr",
        }
    }
}

enum Said {
    Committed(SharedString),
    Done(SharedString),
    CommittedButNotPushed(SharedString),
    Failed(SharedString),
    Opened(SharedString),
}

#[derive(Default)]
enum Activity {
    #[default]
    Idle,
    Running(Doing),
    Undoing,
    Done(Said),
}

impl Said {
    fn is_commit_saved(&self) -> bool {
        match self {
            Self::Committed(_) | Self::CommittedButNotPushed(_) => true,
            Self::Done(_) | Self::Failed(_) | Self::Opened(_) => false,
        }
    }
}

impl Activity {
    fn is_busy(&self) -> bool {
        matches!(self, Self::Running(_) | Self::Undoing)
    }

    fn running(&self) -> Option<Doing> {
        match self {
            Self::Running(doing) => Some(*doing),
            Self::Idle | Self::Undoing | Self::Done(_) => None,
        }
    }

    fn said(&self) -> Option<&Said> {
        match self {
            Self::Done(said) => Some(said),
            Self::Idle | Self::Running(_) | Self::Undoing => None,
        }
    }
}

const LOOK_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Attention {
    #[default]
    Elsewhere,
    OnChat,
    OnChanges,
}

#[derive(Default)]
enum Watch {
    #[default]
    Off,
    ForNews,
    Closely {
        _looking: Task<()>,
    },
}

impl Watch {
    fn attention(&self) -> Attention {
        match self {
            Self::Off => Attention::Elsewhere,
            Self::ForNews => Attention::OnChat,
            Self::Closely { .. } => Attention::OnChanges,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OnNews {
    ReadChatToo,
    Settle,
}

pub(crate) enum GitEvent {
    Send(String),
    Attach {
        lines: SharedString,
        words: Option<SharedString>,
    },
}

impl EventEmitter<GitEvent> for GitTab {}

impl GitTab {
    pub(crate) fn new(
        project: PathBuf,
        style: &CodeStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            project: ProjectChanges::unread(project, Unfinished::new(window, cx)),
            chat: ChatChanges::default(),
            wanted: None,
            unfinished_elsewhere: HashMap::new(),
            showing: Showing::default(),
            aiming: Aiming::default(),
            unseen: Unseen::default(),
            sight: Sight::default(),
            file_list: FileList::default(),
            shape: Shape::default(),
            comments: Comments::default(),
            style: style.clone(),
            open_in: cx.new(|_| OpenIn::new()),
            scroll: Glide::new(),
            size: Size {
                width: 0.,
                room_below: 0.,
            },
            watching: Watch::default(),
            edition: 0,
        }
    }

    pub(crate) fn set_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unfinished = self
            .unfinished_elsewhere
            .remove(&folder)
            .unwrap_or_else(|| Unfinished::new(window, cx));
        let arriving = ProjectChanges::unread(folder, unfinished);
        let left = std::mem::replace(&mut self.project, arriving);
        self.edition += 1;
        let mut unfinished = left.unfinished;
        if matches!(unfinished.commit.activity, Activity::Done(_)) {
            unfinished.commit.activity = Activity::Idle;
        }
        unfinished.forget_blank_comments(None, cx);
        if unfinished.is_worth_keeping(cx) {
            self.unfinished_elsewhere.insert(left.folder, unfinished);
        }
        self.refresh(cx);
        cx.notify();
    }

    fn commit_in(&mut self, folder: &Path) -> Option<&mut CommitForm> {
        if self.project.folder == folder {
            Some(&mut self.project.unfinished.commit)
        } else {
            let unfinished = self.unfinished_elsewhere.get_mut(folder)?;
            Some(&mut unfinished.commit)
        }
    }

    fn finish(&mut self, folder: &Path, activity: Activity, cx: &mut Context<Self>) {
        if let Some(commit) = self.commit_in(folder) {
            commit.activity = activity;
        }
        if self.project.folder == folder {
            self.refresh(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_style(&mut self, style: &CodeStyle) {
        self.style = style.clone();
    }

    #[cfg(test)]
    pub(crate) fn commit_everything(
        &mut self,
        words: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = self.project.unfinished.commit.message.clone();
        message.update(cx, |message, cx| message.set_value(words, window, cx));
        let files = self
            .snapshot()
            .map(|snapshot| snapshot.status.files.clone());
        for file in files.unwrap_or_default() {
            self.set_tick(file.path, Tick::Included, cx);
        }
        self.run(Doing::Commit, window, cx);
    }

    pub(crate) fn fit(&mut self, width: f32, room_below: f32, cx: &mut Context<Self>) {
        let size = Size { width, room_below };
        if self.size != size {
            self.size = size;
            cx.notify();
        }
    }

    pub(crate) fn edition(&self) -> usize {
        self.edition
    }

    pub(crate) fn count(&self) -> Option<usize> {
        match self.showing {
            Showing::ThisChat => self.chat.files().map(<[ChatFile]>::len),
            Showing::Repo(_) => self.snapshot().map(|snapshot| snapshot.status.files.len()),
        }
    }

    pub(crate) fn uncommitted(&self) -> &[ChangedFile] {
        self.snapshot()
            .map_or(&[], |snapshot| &snapshot.status.files)
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        match &self.project.read {
            Reading::Read(looked) => Some(&looked.snapshot),
            Reading::Loading | Reading::Failed(_) => None,
        }
    }

    pub(crate) fn branch(&self) -> Option<&Branch> {
        self.snapshot().map(|snapshot| &snapshot.status.branch)
    }

    pub(crate) fn feature_branch(&self) -> Option<&str> {
        let snapshot = self.snapshot()?;
        match &snapshot.status.branch.head {
            Head::Branch(name) if is_feature_branch(&snapshot.status.branch, snapshot.base()) => {
                Some(name)
            }
            Head::Branch(_) | Head::Detached => None,
        }
    }

    pub(crate) fn watch(&mut self, wanted: Attention, cx: &mut Context<Self>) {
        let before = self.watching.attention();
        if before == wanted {
            return;
        }
        self.watching = match wanted {
            Attention::Elsewhere => Watch::Off,
            Attention::OnChat => Watch::ForNews,
            Attention::OnChanges => Watch::Closely {
                _looking: Self::look_now_and_then(cx),
            },
        };
        if wanted > before {
            self.refresh(cx);
        }
    }

    fn look_now_and_then(cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |tab, cx| {
            loop {
                cx.background_executor().timer(LOOK_EVERY).await;
                if tab.update(cx, Self::look_again).is_err() {
                    break;
                }
            }
        })
    }

    pub(crate) fn look_again(&mut self, cx: &mut Context<Self>) {
        if matches!(self.project.reading, Refresh::Idle) {
            self.read_repo(self.seen(), Duration::ZERO, OnNews::ReadChatToo, cx);
        }
    }

    pub(crate) fn files_were_edited(&mut self, cx: &mut Context<Self>) {
        self.read_repo(self.seen(), AFTER_AN_EDIT, OnNews::Settle, cx);
        self.refresh_chat(AFTER_AN_EDIT, cx);
    }

    fn reread(&mut self, cx: &mut Context<Self>) {
        self.read_repo(None, Duration::ZERO, OnNews::Settle, cx);
        self.refresh_chat(Duration::ZERO, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_repo(cx);
        self.refresh_chat(Duration::ZERO, cx);
    }

    fn refresh_repo(&mut self, cx: &mut Context<Self>) {
        self.read_repo(self.seen(), Duration::ZERO, OnNews::Settle, cx);
    }

    fn seen(&self) -> Option<Seen> {
        match &self.project.read {
            Reading::Read(looked) => Some(looked.seen.clone()),
            Reading::Loading | Reading::Failed(_) => None,
        }
    }

    fn is_resting(&self) -> bool {
        matches!(self.watching, Watch::Off)
    }

    fn read_repo(
        &mut self,
        seen: Option<Seen>,
        wait: Duration,
        on_news: OnNews,
        cx: &mut Context<Self>,
    ) {
        if self.is_resting() {
            self.project.reading = Refresh::Idle;
            return;
        }
        let (folder, scope) = (self.project.folder.clone(), self.showing.scope());
        self.project.reading = Refresh::Running {
            _task: cx.spawn(async move |tab, cx| {
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                let look = cx
                    .background_spawn(async move { git::look(&folder, scope, seen.as_ref()) })
                    .await;
                tab.update(cx, |tab, cx| {
                    tab.project.reading = Refresh::Idle;
                    if tab.settle_look(look, cx) && on_news == OnNews::ReadChatToo {
                        tab.refresh_chat(Duration::ZERO, cx);
                    }
                    tab.keep_aiming(cx);
                    if matches!(tab.showing, Showing::Repo(_)) {
                        tab.open_wanted(cx);
                    }
                })
                .ok();
            }),
        };
    }

    fn settle_look_at(
        &mut self,
        (folder, scope): (&Path, Scope),
        look: Result<Look, CommandError>,
        cx: &mut Context<Self>,
    ) {
        if self.project.folder == folder && self.showing.scope() == scope {
            self.settle_look(look, cx);
        }
    }

    fn settle_look(&mut self, look: Result<Look, CommandError>, cx: &mut Context<Self>) -> bool {
        match look {
            Ok(Look::SameAsBefore) => false,
            Ok(Look::Changed(snapshot, seen)) => {
                self.settle(*snapshot, seen, cx);
                true
            }
            Err(error) => {
                let why = why(&error);
                if !matches!(&self.project.read, Reading::Failed(old) if *old == why) {
                    self.project.read = Reading::Failed(why.into());
                    self.edition += 1;
                    cx.notify();
                }
                false
            }
        }
    }

    fn settle(&mut self, snapshot: Snapshot, seen: Seen, cx: &mut Context<Self>) {
        if let Reading::Read(old) = &mut self.project.read
            && old.snapshot == snapshot
        {
            old.seen = seen;
            return;
        }
        self.project.unfinished.commit.ticks.retain(|path, _| {
            let mut files = snapshot.status.files.iter();
            files.any(|file| file.path == *path)
        });
        self.project.read = Reading::Read(Looked { snapshot, seen });
        self.edition += 1;
        self.keep_open_change();
        self.see_open_file();
        let open = self.project.open.as_ref().map(|open| &*open.diff.path);
        self.project.unfinished.forget_blank_comments(open, cx);
        self.aim_editor(cx);
        cx.notify();
    }

    fn aim_editor(&self, cx: &mut Context<Self>) {
        if let Some(open) = &self.project.open {
            let target = self.project.folder.join(open.diff.path.as_ref());
            let line = open.diff.first_change();
            self.open_in
                .update(cx, |open_in, _| open_in.aim(target, line));
        }
    }

    fn keep_open_change(&mut self) {
        let path = self.open_path().map(str::to_owned);
        let found = path.and_then(|path| self.change_to(&path));
        match found.or_else(|| self.first_change()) {
            Some(found) => match &mut self.project.open {
                Some(open) if open.diff.path == found.diff.path => open.refresh(found),
                open => *open = Some(found),
            },
            None => self.project.open = None,
        }
    }

    fn first_change(&self) -> Option<OpenChange> {
        let first = self.diffs()?.first()?.path.to_string();
        self.scroll.jump_to(0.);
        self.change_to(&first)
    }

    fn diffs(&self) -> Option<Vec<&Diff>> {
        match self.showing {
            Showing::ThisChat => {
                let files = self.chat.files()?;
                Some(files.iter().map(|file| &file.diff).collect())
            }
            Showing::Repo(_) => Some(self.snapshot()?.diffs.iter().collect()),
        }
    }

    fn change_to(&self, path: &str) -> Option<OpenChange> {
        let diff = self.diffs()?.into_iter().find(|diff| diff.path == path)?;
        let undo = if self.can_undo(path) {
            Undo::Offered
        } else {
            Undo::Unavailable
        };
        Some(OpenChange::new(diff.clone(), undo, &self.project.folder))
    }

    fn can_undo(&self, path: &str) -> bool {
        match self.showing {
            Showing::ThisChat => self.chat.file(path).is_some_and(ChatFile::can_be_undone),
            Showing::Repo(Scope::Uncommitted) => self.snapshot().is_some_and(|snapshot| {
                snapshot.status.files.iter().any(|file| {
                    file.path == path && !matches!(file.change, Change::Added | Change::Untracked)
                })
            }),
            Showing::Repo(Scope::Branch) => false,
        }
    }

    pub(crate) fn open_path(&self) -> Option<&str> {
        self.project
            .open
            .as_ref()
            .map(|open| open.diff.path.as_ref())
    }

    pub(crate) fn is_unreadable(&self) -> bool {
        matches!(self.project.read, Reading::Failed(_))
    }

    pub(crate) fn counts_of(&self, path: &str) -> Option<&Diff> {
        self.snapshot()?.diffs.iter().find(|diff| diff.path == path)
    }

    fn is_choosing_lines(&self) -> bool {
        self.unfinished_comment().is_some()
    }

    fn unfinished_comment(&self) -> Option<&UnfinishedComment> {
        let comments = &self.project.unfinished.comments;
        comments.get(self.open_path()?)?.open()
    }

    fn open(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(open) = self.change_to(path) else {
            return;
        };
        self.project.open = Some(open);
        self.see_open_file();
        self.project.unfinished.forget_blank_comments(None, cx);
        self.aim_editor(cx);
        self.scroll.jump_to(0.);
        cx.notify();
    }

    fn pick(&mut self, line: u32, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.open_path().map(str::to_owned) else {
            return;
        };
        let comments = self.project.unfinished.comments.entry(path).or_default();
        if extend {
            comments.pick_up_to(line, window, cx);
        } else {
            comments.pick(line, window, cx);
        }
        if let Some(open) = comments.open() {
            open.text
                .update(cx, |text, cx| crate::text_box::type_in(text, window, cx));
        }
        cx.notify();
    }

    fn add_comment(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.open_path().map(str::to_owned) else {
            return;
        };
        let Some((lines, text)) = self
            .unfinished_comment()
            .and_then(|comment| Some((comment.lines(), comment.words(cx)?)))
        else {
            return;
        };
        if let Some(comments) = self.project.unfinished.comments.get_mut(&path) {
            comments.take_open();
        }
        self.comments
            .add(&self.project.folder, Comment { path, lines, text });
        cx.notify();
    }

    fn send_comments(&mut self, cx: &mut Context<Self>) {
        if let Some(message) = self.comments.take_message(&self.project.folder) {
            cx.emit(GitEvent::Send(message));
        }
        cx.notify();
    }

    fn attach_lines(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.open_path().map(str::to_owned) else {
            return;
        };
        if let Some(comments) = self.project.unfinished.comments.get_mut(&path)
            && let Some(comment) = comments.take_open()
        {
            let (first, last) = comment.lines();
            cx.emit(GitEvent::Attach {
                lines: attached::lines(&path, first, last),
                words: comment.words(cx),
            });
        }
        cx.notify();
    }

    fn set_tick(&mut self, path: String, tick: Tick, cx: &mut Context<Self>) {
        self.project.unfinished.commit.ticks.insert(path, tick);
        cx.notify();
    }

    fn ticked(&self, file: &ChangedFile) -> bool {
        match self.project.unfinished.commit.ticks.get(&file.path) {
            Some(tick) => *tick == Tick::Included,
            None => file.change != Change::Untracked,
        }
    }

    fn ticked_files<'a>(&'a self, snapshot: &'a Snapshot) -> impl Iterator<Item = &'a ChangedFile> {
        let files = snapshot.status.files.iter();
        files.filter(|file| self.ticked(file))
    }

    fn commit_paths(&self, snapshot: &Snapshot) -> Vec<String> {
        self.ticked_files(snapshot)
            .flat_map(|file| match &file.change {
                Change::Renamed { from } => vec![file.path.clone(), from.clone()],
                _ => vec![file.path.clone()],
            })
            .collect()
    }

    fn run(&mut self, doing: Doing, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        if self.project.unfinished.commit.activity.is_busy() {
            return;
        }
        let message = self.project.unfinished.commit.summary(cx);
        if matches!(doing, Doing::Commit | Doing::CommitAndPush) && message.is_empty() {
            self.project.unfinished.commit.activity =
                Activity::Done(Said::Failed("Write a message first.".into()));
            cx.notify();
            return;
        }
        let folder = self.project.folder.clone();
        let job = Job {
            doing,
            folder: folder.clone(),
            paths: self.commit_paths(snapshot),
            message: message.clone(),
            branch: snapshot.status.branch.clone(),
        };
        self.project.unfinished.commit.activity = Activity::Running(doing);
        cx.notify();
        let scope = self.showing.scope();
        cx.spawn_in(window, async move |tab, cx| {
            let (said, look) = cx
                .background_spawn(async move {
                    let folder = job.folder.clone();
                    let said = job.perform();
                    let look = said
                        .is_commit_saved()
                        .then(|| git::look(&folder, scope, None));
                    (said, look)
                })
                .await;
            tab.update_in(cx, |tab, window, cx| {
                if let Some(look) = look {
                    if let Some(commit) = tab.commit_in(&folder) {
                        commit.clear_if_unchanged(&message, window, cx);
                    }
                    tab.settle_look_at((&folder, scope), look, cx);
                }
                tab.finish(&folder, Activity::Done(said), cx);
            })
            .ok();
        })
        .detach();
    }

    fn undo_change(&mut self, hunk: usize, cx: &mut Context<Self>) {
        let Some(diff) = self.project.open.as_ref().map(|open| open.diff.clone()) else {
            return;
        };
        if self.project.unfinished.commit.activity.is_busy() {
            return;
        }
        self.project.unfinished.commit.activity = Activity::Undoing;
        let folder = self.project.folder.clone();
        let undone_in = folder.clone();
        cx.spawn(async move |tab, cx| {
            let undone = cx
                .background_spawn(async move { git::undo(&undone_in, &diff, hunk) })
                .await;
            tab.update(cx, |tab, cx| {
                let activity = match undone {
                    Ok(()) => Activity::Idle,
                    Err(error) => Activity::Done(Said::Failed(why(&error).into())),
                };
                tab.finish(&folder, activity, cx);
            })
            .ok();
        })
        .detach();
    }
}

struct Job {
    doing: Doing,
    folder: PathBuf,
    paths: Vec<String>,
    message: String,
    branch: Branch,
}

impl Job {
    fn perform(self) -> Said {
        let folder = self.folder.as_path();
        let paths: Vec<&str> = self.paths.iter().map(String::as_str).collect();
        let done = match self.doing {
            Doing::Commit => {
                git::commit(folder, &paths, &self.message).map(|()| self.receipt("Committed"))
            }
            Doing::CommitAndPush => git::commit(folder, &paths, &self.message).map(|()| {
                match git::push(folder, &self.branch) {
                    Ok(()) => self.receipt("Committed and pushed"),
                    Err(error) => Said::CommittedButNotPushed(why(&error).into()),
                }
            }),
            Doing::Push => git::push(folder, &self.branch).map(|()| Said::Done("Pushed.".into())),
            Doing::CreatePr => self.open_pull(),
        };
        done.unwrap_or_else(|error| Said::Failed(why(&error).into()))
    }

    fn receipt(&self, done: &str) -> Said {
        let summary = self.message.lines().next().unwrap_or_default();
        Said::Committed(format!("{done} · {summary}").into())
    }

    fn open_pull(&self) -> Result<Said, CommandError> {
        if self.branch.upstream.is_none() || self.branch.ahead > 0 {
            git::push(&self.folder, &self.branch)?;
        }
        pulls::create(&self.folder).map(|address| Said::Opened(address.into()))
    }
}

fn why(error: &CommandError) -> String {
    if error
        .to_string()
        .to_lowercase()
        .contains("not a git repository")
    {
        return "This folder isn't a git repository.".to_owned();
    }
    pulls::explain(error)
}

fn is_feature_branch(branch: &Branch, base: Option<&str>) -> bool {
    match (&branch.head, base) {
        (Head::Branch(name), Some(base)) => base.strip_prefix("origin/").unwrap_or(base) != name,
        (Head::Branch(_), None) | (Head::Detached, _) => false,
    }
}
