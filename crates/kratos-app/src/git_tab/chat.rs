use std::time::Duration;

use gpui::{AppContext as _, Context, Rgba, SharedString};
use kratos_api_client::ClientError;
use kratos_protocol::{ChangedFile, ChangedFileStatus, ChangesBaseline, ThreadChanges};

use super::{GitTab, aiming::Aiming};
use crate::{
    diff::Diff,
    engine::Engine,
    git::Scope,
    refresh::{Reading, Refresh},
    theme,
    threads::ThreadId,
};

pub(super) const AFTER_AN_EDIT: Duration = Duration::from_millis(250);
const READS_FOR_A_WANTED_FILE: u8 = 2;
const NO_START: &str = "Kratos couldn't note how the files looked before this chat began.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Showing {
    #[default]
    ThisChat,
    Repo(Scope),
}

impl Showing {
    pub(super) fn scope(self) -> Scope {
        match self {
            Self::ThisChat => Scope::Uncommitted,
            Self::Repo(scope) => scope,
        }
    }
}

#[derive(Clone)]
pub(crate) enum ChatSource {
    NothingSent,
    EngineAway,
    Engine {
        engine: Engine,
        remote: kratos_protocol::ThreadId,
    },
}

impl ChatSource {
    fn is_same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NothingSent, Self::NothingSent) | (Self::EngineAway, Self::EngineAway) => true,
            (Self::Engine { remote, .. }, Self::Engine { remote: other, .. }) => remote == other,
            _ => false,
        }
    }

    fn before_reading(&self) -> Reading<Vec<ChatFile>> {
        match self {
            Self::NothingSent => Reading::Read(Vec::new()),
            Self::EngineAway | Self::Engine { .. } => Reading::Loading,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatFile {
    pub(crate) diff: Diff,
    pub(crate) status: ChangedFileStatus,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    shared: bool,
}

impl ChatFile {
    pub(crate) fn badge(&self) -> (&'static str, Rgba) {
        match self.status {
            ChangedFileStatus::Added => ("A", theme::green()),
            ChangedFileStatus::Untracked => ("U", theme::green()),
            ChangedFileStatus::Modified => ("M", theme::text_soft()),
            ChangedFileStatus::Renamed { .. } => ("R", theme::text_soft()),
            ChangedFileStatus::Deleted => ("D", theme::coral()),
        }
    }

    pub(crate) fn name(&self) -> SharedString {
        let path = &self.diff.path;
        path.rsplit('/').next().unwrap_or(path).to_owned().into()
    }

    pub(crate) fn explained(&self) -> String {
        let path = &self.diff.path;
        if self.shared {
            format!("{path}. Another chat changed this file too")
        } else {
            path.to_string()
        }
    }

    pub(super) fn can_be_undone(&self) -> bool {
        matches!(
            self.status,
            ChangedFileStatus::Modified | ChangedFileStatus::Renamed { .. }
        )
    }

    pub(super) fn is_cut(&self) -> bool {
        self.diff.hunks.is_empty() && self.added + self.removed > 0
    }
}

impl From<ChangedFile> for ChatFile {
    fn from(file: ChangedFile) -> Self {
        Self {
            diff: Diff::named(&file.path, &file.diff),
            status: file.status,
            added: file.added as usize,
            removed: file.removed as usize,
            shared: file.shared,
        }
    }
}

pub(crate) fn lines_changed(files: &[ChatFile]) -> (usize, usize) {
    files.iter().fold((0, 0), |(added, removed), file| {
        (added + file.added, removed + file.removed)
    })
}

pub(super) struct ChatChanges {
    chat: Option<ThreadId>,
    source: ChatSource,
    pub(super) read: Reading<Vec<ChatFile>>,
    reading: Refresh,
}

impl Default for ChatChanges {
    fn default() -> Self {
        Self {
            chat: None,
            source: ChatSource::NothingSent,
            read: ChatSource::NothingSent.before_reading(),
            reading: Refresh::Idle,
        }
    }
}

impl ChatChanges {
    pub(super) fn chat(&self) -> Option<ThreadId> {
        self.chat
    }

    pub(super) fn files(&self) -> Option<&[ChatFile]> {
        match &self.read {
            Reading::Read(files) => Some(files),
            Reading::Loading | Reading::Failed(_) => None,
        }
    }

    pub(super) fn file(&self, path: &str) -> Option<&ChatFile> {
        self.files()?.iter().find(|file| file.diff.path == path)
    }

    fn take(&mut self, answer: Result<Reading<Vec<ChatFile>>, ClientError>) -> bool {
        let newer = match (answer, &self.read) {
            (Ok(newer), _) => newer,
            (Err(error), Reading::Loading) => Reading::Failed(error.to_string().into()),
            (Err(_), Reading::Read(_) | Reading::Failed(_)) => return false,
        };
        let is_news = self.read != newer;
        self.read = newer;
        is_news
    }
}

fn read(
    engine: &Engine,
    remote: &kratos_protocol::ThreadId,
) -> Result<Reading<Vec<ChatFile>>, ClientError> {
    let ThreadChanges {
        baseline, files, ..
    } = engine.changes(remote)?;
    if baseline == ChangesBaseline::Unavailable && files.is_empty() {
        return Ok(Reading::Failed(NO_START.into()));
    }
    Ok(Reading::Read(
        files.into_iter().map(ChatFile::from).collect(),
    ))
}

pub(super) struct Wanted {
    path: String,
    reads_left: u8,
}

impl Wanted {
    fn new(path: String) -> Self {
        Self {
            path,
            reads_left: READS_FOR_A_WANTED_FILE,
        }
    }

    fn after_a_read(self) -> Option<Self> {
        let reads_left = self.reads_left.checked_sub(1).filter(|left| *left > 0)?;
        Some(Self { reads_left, ..self })
    }
}

impl GitTab {
    pub(crate) fn show_chat(
        &mut self,
        chat: Option<ThreadId>,
        source: ChatSource,
        cx: &mut Context<Self>,
    ) {
        let is_same_chat = self.chat.chat == chat;
        if is_same_chat && self.chat.source.is_same_as(&source) {
            return;
        }
        if !is_same_chat {
            self.leave_chat();
            self.chat.chat = chat;
            self.chat.read = source.before_reading();
            self.show(Showing::ThisChat, cx);
            self.keep_open_change();
            self.compare_with_seen();
            self.wanted = None;
            self.edition += 1;
            self.look_again(cx);
            cx.notify();
        }
        self.chat.source = source;
        self.refresh_chat(Duration::ZERO, cx);
    }

    pub(crate) fn show(&mut self, showing: Showing, cx: &mut Context<Self>) {
        self.aiming = Aiming::Settled;
        self.turn_to(showing, cx);
    }

    pub(super) fn turn_to(&mut self, showing: Showing, cx: &mut Context<Self>) {
        if showing == self.showing {
            return;
        }
        let is_same_scope = showing.scope() == self.showing.scope();
        self.showing = showing;
        self.wanted = None;
        self.edition += 1;
        if !is_same_scope {
            self.project.read = Reading::Loading;
            self.refresh_repo(cx);
        }
        if is_same_scope || showing == Showing::ThisChat {
            self.keep_open_change();
            self.see_open_file();
            self.aim_editor(cx);
        }
        cx.notify();
    }

    pub(crate) fn open_in_chat(&mut self, path: &str, cx: &mut Context<Self>) {
        self.show(Showing::ThisChat, cx);
        self.open(path, cx);
    }

    pub(crate) fn chat_files(&self) -> Option<&[ChatFile]> {
        self.chat.files()
    }

    pub(crate) fn follow_edit(&mut self, path: String, cx: &mut Context<Self>) {
        self.aiming = Aiming::Settled;
        self.wanted = Some(Wanted::new(path));
        self.files_were_edited(cx);
    }

    pub(super) fn refresh_chat(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let source = self.chat.source.clone();
        let (ChatSource::Engine { engine, remote }, false) = (source, self.is_resting()) else {
            self.chat.reading = Refresh::Idle;
            return;
        };
        self.chat.reading = Refresh::Running {
            _task: cx.spawn(async move |tab, cx| {
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                let answer = cx
                    .background_spawn(async move { read(&engine, &remote) })
                    .await;
                tab.update(cx, |tab, cx| {
                    tab.chat.reading = Refresh::Idle;
                    tab.settle_chat(answer, cx);
                })
                .ok();
            }),
        };
    }

    fn settle_chat(
        &mut self,
        answer: Result<Reading<Vec<ChatFile>>, ClientError>,
        cx: &mut Context<Self>,
    ) {
        if self.chat.take(answer) {
            self.edition += 1;
            if self.showing == Showing::ThisChat {
                self.keep_open_change();
                self.aim_editor(cx);
            }
            self.compare_with_seen();
            cx.notify();
        }
        self.keep_aiming(cx);
        if self.showing == Showing::ThisChat {
            self.open_wanted(cx);
        }
    }

    pub(super) fn open_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(wanted) = self.wanted.take() else {
            return;
        };
        if self.is_choosing_lines() {
            return;
        }
        let is_chat_unknown = matches!(self.chat.read, Reading::Failed(_));
        if self.showing == Showing::ThisChat && is_chat_unknown {
            self.show(Showing::Repo(Scope::Uncommitted), cx);
        }
        if self.change_to(&wanted.path).is_some() {
            self.open(&wanted.path, cx);
        } else {
            self.wanted = wanted.after_a_read();
        }
    }
}
