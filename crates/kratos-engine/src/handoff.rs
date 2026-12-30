use std::collections::{BTreeSet, HashSet};
use std::path::Path as FilePath;
use std::time::{Duration, SystemTime};

use kratos_protocol::{
    AgentItem, HandOffThread, HelperKind, ItemStatus, MessageId, MessageInput, MessageOrigin,
    MessageStatus, Place, Provider, RequiredText, Seq, ThreadEvent, ThreadEventBody, ThreadId,
};
use kratos_store::{ProviderThread, StoreError};
use uuid::Uuid;

use crate::helper_threads::HelperThreads;
use crate::providers::ProviderError;
use crate::store_thread::StoreThread;
use crate::worktrees::Worktrees;

const BUDGET_CHARS: usize = 8_000;
const RECENT_COMMANDS: usize = 5;
const RECENT_REPLIES: usize = 2;
const REPLY_CHARS: usize = 1_200;
const PLAN_CHARS: usize = 4_000;
const LISTED_TESTS: usize = 20;

pub struct Patch<'a> {
    pub text: &'a str,
    pub truncated: bool,
    pub scope: Scope,
}

#[derive(Clone, Copy)]
pub enum Scope {
    WholeFolder,
    AgentEdits,
}

const AGENT_EDITS_NOTE: &str = "\nThe list holds files the agents edited and files that changed \
    while one of their turns ran, so it can include an edit you made during a turn. git status \
    shows everything uncommitted in the folder.\n";

const TIMESTAMP_STEP: Duration = Duration::from_millis(1);

pub struct AgentWork {
    edited: BTreeSet<String>,
    turns: Vec<(SystemTime, SystemTime)>,
}

impl AgentWork {
    pub fn read(folder: &str, events: &[ThreadEvent]) -> AgentWork {
        let mut work = AgentWork {
            edited: BTreeSet::new(),
            turns: Vec::new(),
        };
        let mut started = None;
        for event in events {
            match &event.event {
                ThreadEventBody::TurnStarted { .. } => started = Some(event.at.instant()),
                ThreadEventBody::TurnCompleted { changes, .. } => {
                    let edited = changes.files.iter().filter_map(|file| inside(folder, file));
                    work.edited.extend(edited);
                    if let Some(start) = started.take() {
                        work.turns
                            .push((start, event.at.instant() + TIMESTAMP_STEP));
                    }
                }
                _ => {}
            }
        }
        work
    }

    pub fn did(&self, relative: &str, changed_at: Option<SystemTime>) -> bool {
        self.edited.contains(relative)
            || changed_at.is_some_and(|at| {
                self.turns
                    .iter()
                    .any(|&(start, end)| (start..=end).contains(&at))
            })
    }
}

pub fn inside(folder: &str, file: &str) -> Option<String> {
    let file = slashed(file);
    let relative = if !absolute(&file) {
        file.trim_start_matches("./").to_owned()
    } else {
        let folder = format!("{}/", slashed(folder).trim_end_matches('/'));
        let head = file.get(..folder.len())?;
        head.eq_ignore_ascii_case(&folder)
            .then(|| file[folder.len()..].to_owned())?
    };
    let escapes = relative.split('/').any(|part| part == "..");
    (!relative.is_empty() && !escapes).then_some(relative)
}

fn absolute(slashed: &str) -> bool {
    let drive = slashed.as_bytes();
    slashed.starts_with('/')
        || (drive.len() > 2 && drive[0].is_ascii_alphabetic() && &drive[1..3] == b":/")
}

fn slashed(path: &str) -> String {
    path.strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/")
}

impl HelperThreads {
    pub(crate) async fn hand_off(
        &self,
        stored: ProviderThread,
        request: HandOffThread,
        helper: Option<HelperKind>,
    ) -> Result<(), ProviderError> {
        let HandOffThread {
            provider,
            model,
            effort,
            input: asked,
        } = request;
        let thread_id = stored.thread.id.clone();
        let from = stored.thread.provider;
        let destination = self
            .providers
            .agent(provider)
            .map_err(ProviderError::Unavailable)?;
        destination
            .check_settings(stored.settings.clone().handed_to(model.clone(), effort))
            .await?;
        let source = self.providers.agent(from).ok();
        if let Some(source) = &source {
            source.refuse_while_running(thread_id.clone()).await?;
        }
        let reader = match helper {
            Some(kind) => Reader::HelperContinuation { from, kind },
            None => Reader::NextAgent { from },
        };
        let text = packet_for(&self.store, &self.worktrees, &stored, &reader).await?;
        let mut input = vec![MessageInput::Text { text }];
        input.extend(asked);
        let message = self
            .hub
            .write(thread_id.clone(), move |write| {
                let current = write.provider_thread()?;
                if current.thread.provider != from
                    || current.lifecycle != stored.lifecycle
                    || current.settings != stored.settings
                {
                    return Err(StoreError::HandoffRefused {
                        thread_id: current.thread.id,
                        why: "the thread changed while preparing the handoff",
                    });
                }
                let id = MessageId::new(Uuid::new_v4().to_string());
                write.hand_off(provider, model, effort, &id, input)
            })
            .await?
            .value;
        if let Some(source) = source {
            source.close_thread(thread_id.clone()).await?;
        }
        destination
            .send(thread_id, message.id, message.input, message.origin)
            .await?;
        Ok(())
    }
}

pub(crate) async fn packet_for(
    store: &StoreThread,
    worktrees: &Worktrees,
    stored: &ProviderThread,
    reader: &Reader<'_>,
) -> Result<RequiredText, ProviderError> {
    let thread_id = stored.thread.id.clone();
    let events = store
        .call(move |store| store.events_after(&thread_id, Seq::BEFORE_FIRST, usize::MAX))
        .await?;
    let folder = FilePath::new(&stored.folder);
    let (diff, scope) = match &stored.place {
        Place::Worktree(worktree) => (
            worktrees.diff(folder, worktree.base.as_deref()).await,
            Scope::WholeFolder,
        ),
        Place::ProjectFolder => {
            let work = AgentWork::read(&stored.folder, &events);
            let did = |file: &FilePath| {
                inside(&stored.folder, &file.to_string_lossy())
                    .is_some_and(|relative| work.did(&relative, changed_at(file)))
            };
            (worktrees.diff_of(folder, did).await, Scope::AgentEdits)
        }
    };
    let diff = diff.ok();
    let patch = diff.as_ref().map_or(
        Patch {
            text: "",
            truncated: false,
            scope,
        },
        |diff| Patch {
            text: &diff.patch,
            truncated: diff.truncated,
            scope,
        },
    );
    let bodies: Vec<ThreadEventBody> = events.into_iter().map(|event| event.event).collect();
    let text = packet(&bodies, &patch, reader);
    RequiredText::new(&text)
        .ok_or_else(|| ProviderError::Conflict("Kratos built an empty handoff message".into()))
}

fn changed_at(file: &FilePath) -> Option<SystemTime> {
    file.ancestors()
        .find_map(|path| std::fs::symlink_metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
}

pub enum Reader<'a> {
    NextAgent { from: Provider },
    HelperContinuation { from: Provider, kind: HelperKind },
    SideChat(&'a ThreadId),
}

impl Reader<'_> {
    fn opening(&self) -> String {
        match self {
            Reader::HelperContinuation { from, kind } => format!(
                "[Kratos helper handoff. Continue the {} assignment from {} in the same folder or worktree. Your thread id and history are preserved.]\n\nYour assignment, word for word:",
                kind.as_str(),
                from.as_str()
            ),
            Reader::NextAgent { from } => format!(
                "[Kratos handoff. This thread moves to you from {}. Its folder, id, and history \
                 in Kratos stay the same.]\n\nThe user's task, word for word:",
                from.as_str()
            ),
            Reader::SideChat(parent) => format!(
                "[Kratos side chat. The user has a question about another thread, {parent}, whose \
                 agent keeps working in this folder. You may read anything here, but change \
                 nothing.]\n\nWhat the user asked that thread for, word for word:"
            ),
        }
    }

    fn closing(&self) -> &'static str {
        match self {
            Reader::HelperContinuation { .. } => {
                "\nContinue the assignment in progress without redoing completed work. Finish the task and put your full result in your final reply."
            }
            Reader::NextAgent { .. } => {
                "\nIf a new message from the user follows, do what it asks. Before you change \
                 anything, reply in two lines: the goal, and your next step."
            }
            Reader::SideChat(_) => {
                "\nTreat the preceding history as context only. While this is a side chat, stay \
                 read-only. Change no files, run no mutating commands, start no helpers, present \
                 no plan and use no question tools. Answer the user's next message directly in \
                 plain text."
            }
        }
    }

    fn where_the_history_is(&self) -> String {
        match self {
            Reader::NextAgent { .. } | Reader::HelperContinuation { .. } => {
                "the thread id that whoami gives you".to_owned()
            }
            Reader::SideChat(parent) => format!("the thread id {parent}"),
        }
    }

    fn replies_title(&self) -> &'static str {
        match self {
            Reader::NextAgent { .. } | Reader::HelperContinuation { .. } => {
                "The previous agent's last replies, oldest first"
            }
            Reader::SideChat(_) => "That thread's last replies, oldest first",
        }
    }
}

pub fn packet(events: &[ThreadEventBody], patch: &Patch<'_>, reader: &Reader<'_>) -> String {
    let record = Record::from_events(events);
    let facts = PatchFacts::read(patch.text);
    let (task, later) = match record.requests.split_first() {
        Some((task, later)) => (task.as_str(), later),
        None => ("(The thread has no message from the user.)", &[][..]),
    };
    let head = format!("{}\n{task}\n", reader.opening());
    let tail = reader.closing();
    let (files_title, scope_note) = match patch.scope {
        Scope::WholeFolder => ("Files changed, lines added and removed", ""),
        Scope::AgentEdits => (
            "Files the agents changed, lines added and removed",
            AGENT_EDITS_NOTE,
        ),
    };
    let mut room =
        BUDGET_CHARS.saturating_sub(head.len() + tail.len() + scope_note.len() + OMITTED_ROOM);
    let sections = [
        Section::new(
            "Later messages from the user, oldest first",
            later.to_vec(),
            Keep::Newest,
        ),
        Section::new(
            "The latest plan",
            record.latest_plan.iter().cloned().collect(),
            Keep::Newest,
        ),
        Section::new("Tests removed", facts.removed_tests(), Keep::First),
        Section::new("Tests newly skipped", facts.skipped_tests(), Keep::First),
        Section::new(files_title, facts.file_lines(), Keep::First),
        Section::new(
            "The last commands the agent ran, oldest first",
            record.recent_commands(),
            Keep::Newest,
        ),
        Section::new(
            reader.replies_title(),
            record.recent_replies(),
            Keep::Newest,
        ),
    ];
    let mut body = String::new();
    let mut omitted = Vec::new();
    for section in &sections {
        section.render(&mut room, &mut body, &mut omitted);
    }
    if patch.truncated {
        omitted.push("the end of the diff, which was too long to read".to_owned());
    }
    format!(
        "{head}{body}{scope_note}{}{tail}",
        omitted_note(&omitted, reader)
    )
}

const OMITTED_ROOM: usize = 400;

fn omitted_note(omitted: &[String], reader: &Reader<'_>) -> String {
    let what = if omitted.is_empty() {
        String::new()
    } else {
        format!("Left out to keep this short: {}. ", omitted.join("; "))
    };
    format!(
        "\n{what}Read the full history with the read_thread tool, using {}.\n",
        reader.where_the_history_is()
    )
}

#[derive(Clone, Copy)]
enum Keep {
    First,
    Newest,
}

struct Section {
    title: &'static str,
    items: Vec<String>,
    keep: Keep,
}

impl Section {
    fn new(title: &'static str, items: Vec<String>, keep: Keep) -> Section {
        Section { title, items, keep }
    }

    fn render(&self, room: &mut usize, body: &mut String, omitted: &mut Vec<String>) {
        if self.items.is_empty() {
            return;
        }
        let header = format!("\n{}:\n", self.title);
        let kept = self.fitting(room.saturating_sub(header.len()));
        let left_out = self.items.len() - kept.len();
        if left_out > 0 {
            omitted.push(format!(
                "{left_out} of {} {}",
                self.items.len(),
                self.title.to_lowercase()
            ));
        }
        if kept.is_empty() {
            return;
        }
        let lines: String = kept
            .iter()
            .map(|item| format!("- {}\n", item.replace('\n', "\n  ")))
            .collect();
        *room = room.saturating_sub(header.len() + lines.len());
        body.push_str(&header);
        body.push_str(&lines);
    }

    fn fitting(&self, room: usize) -> Vec<&String> {
        let mut used = 0;
        let fits = |item: &&String| {
            used += item.len() + 3;
            used <= room
        };
        match self.keep {
            Keep::First => self.items.iter().take_while(fits).collect(),
            Keep::Newest => {
                let mut kept: Vec<&String> = self.items.iter().rev().take_while(fits).collect();
                kept.reverse();
                kept
            }
        }
    }
}

pub(crate) fn accepted_messages<'a>(
    events: impl IntoIterator<Item = &'a ThreadEventBody>,
) -> HashSet<&'a MessageId> {
    let mut accepted = HashSet::new();
    for event in events {
        if let ThreadEventBody::MessageStatusChanged { message_id, status } = event {
            if matches!(status, MessageStatus::Accepted { .. }) {
                accepted.insert(message_id);
            } else {
                accepted.remove(message_id);
            }
        }
    }
    accepted
}

#[derive(Default)]
struct Record {
    requests: Vec<String>,
    latest_plan: Option<String>,
    commands: Vec<String>,
    replies: Vec<String>,
}

impl Record {
    fn from_events(events: &[ThreadEventBody]) -> Record {
        let accepted = accepted_messages(events);
        let mut record = Record::default();
        for event in events {
            match event {
                ThreadEventBody::UserMessage { text } => record.requests.push(text.clone()),
                ThreadEventBody::MessageQueued {
                    message_id,
                    input,
                    origin,
                } if accepted.contains(message_id) => {
                    record.queued(input, origin);
                }
                ThreadEventBody::ItemCompleted { item, .. } => record.item(item),
                _ => {}
            }
        }
        record
    }

    fn queued(&mut self, input: &[MessageInput], origin: &MessageOrigin) {
        match origin {
            MessageOrigin::User => self.requests.push(input_text(input)),
            MessageOrigin::Thread { thread_id, .. } => self.requests.push(format!(
                "(from Kratos thread {}) {}",
                thread_id.as_str(),
                input_text(input)
            )),
            MessageOrigin::FromSideChat { .. } => self
                .requests
                .push(format!("(from the side chat) {}", input_text(input))),
            MessageOrigin::Continuation { .. }
            | MessageOrigin::RunawayWarning
            | MessageOrigin::FinishedPlan
            | MessageOrigin::HelperReport { .. }
            | MessageOrigin::Review { .. }
            | MessageOrigin::Advisor { .. }
            | MessageOrigin::Compact => {}
            MessageOrigin::Handoff { .. } | MessageOrigin::SideChat { .. } => {
                if let Some((_packet, asked)) = input.split_first()
                    && !asked.is_empty()
                {
                    self.requests.push(input_text(asked));
                }
            }
        }
    }

    fn item(&mut self, item: &AgentItem) {
        match item {
            AgentItem::Command {
                command,
                status,
                exit_code,
                ..
            } => self
                .commands
                .push(command_line(command, *status, *exit_code)),
            AgentItem::Message { text, .. } => self.replies.push(cut(text, REPLY_CHARS)),
            AgentItem::Plan { text, .. } => self.latest_plan = Some(cut(text, PLAN_CHARS)),
            _ => {}
        }
    }

    fn recent_commands(&self) -> Vec<String> {
        newest(&self.commands, RECENT_COMMANDS)
    }

    fn recent_replies(&self) -> Vec<String> {
        newest(&self.replies, RECENT_REPLIES)
    }
}

fn newest(items: &[String], count: usize) -> Vec<String> {
    items[items.len().saturating_sub(count)..].to_vec()
}

fn command_line(command: &str, status: ItemStatus, exit_code: Option<i32>) -> String {
    let command = cut(command.lines().next().unwrap_or_default(), 200);
    match (exit_code, status) {
        (Some(0), _) => format!("{command} (passed, exit 0)"),
        (Some(code), _) => format!("{command} (failed, exit {code})"),
        (None, ItemStatus::Failed) => format!("{command} (failed)"),
        (None, ItemStatus::Declined) => format!("{command} (declined)"),
        (None, ItemStatus::Completed | ItemStatus::InProgress) => {
            format!("{command} (result not recorded)")
        }
    }
}

pub(crate) fn input_text(input: &[MessageInput]) -> String {
    let parts: Vec<String> = input
        .iter()
        .map(|part| match part {
            MessageInput::Text { text } => text.as_str().to_owned(),
            MessageInput::Image { path } => format!("[image {}]", path.as_str()),
            MessageInput::File { path } => format!("[file {}]", path.as_str()),
        })
        .collect();
    parts.join(" ")
}

fn cut(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{} [cut]", &text[..end]),
        None => text.to_owned(),
    }
}

struct FileLines {
    path: String,
    added: usize,
    removed: usize,
}

#[derive(Default)]
struct PatchFacts {
    files: Vec<FileLines>,
    before: Tests,
    after: Tests,
}

impl PatchFacts {
    fn read(patch: &str) -> PatchFacts {
        let mut facts = PatchFacts::default();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut in_hunk = false;
        for line in patch.lines() {
            if let Some(paths) = line.strip_prefix("diff --git ") {
                facts.files.push(FileLines::named(paths));
                before.push("");
                after.push("");
                in_hunk = false;
            } else if line.starts_with("@@") {
                in_hunk = true;
                before.push("");
                after.push("");
            } else if in_hunk {
                facts.count(line, &mut before, &mut after);
            }
        }
        facts.before = Tests::scan(&before);
        facts.after = Tests::scan(&after);
        facts
    }

    fn count<'a>(&mut self, line: &'a str, before: &mut Vec<&'a str>, after: &mut Vec<&'a str>) {
        let Some(file) = self.files.last_mut() else {
            return;
        };
        if let Some(code) = line.strip_prefix('+') {
            file.added += 1;
            after.push(code);
        } else if let Some(code) = line.strip_prefix('-') {
            file.removed += 1;
            before.push(code);
        } else if let Some(code) = line.strip_prefix(' ') {
            before.push(code);
            after.push(code);
        }
    }

    fn file_lines(&self) -> Vec<String> {
        self.files
            .iter()
            .map(|file| format!("{} +{} -{}", file.path, file.added, file.removed))
            .collect()
    }

    fn removed_tests(&self) -> Vec<String> {
        listed(self.before.defined.difference(&self.after.defined))
    }

    fn skipped_tests(&self) -> Vec<String> {
        listed(self.after.skipped.difference(&self.before.skipped))
    }
}

impl FileLines {
    fn named(paths: &str) -> FileLines {
        let path = paths
            .rsplit_once(" b/")
            .map_or(paths, |(_, path)| path)
            .to_owned();
        FileLines {
            path,
            added: 0,
            removed: 0,
        }
    }
}

fn listed<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    names.take(LISTED_TESTS).cloned().collect()
}

#[derive(Default)]
struct Tests {
    defined: BTreeSet<String>,
    skipped: BTreeSet<String>,
}

enum Marker {
    Test,
    Skip,
    OtherAttribute,
}

enum Definition {
    Function(String),
    Test(String),
    SkippedTest(String),
}

#[derive(Clone, Copy, Default)]
enum Attributes {
    #[default]
    None,
    Test,
    Skip,
    TestAndSkip,
}

impl Attributes {
    fn with(self, marker: &Marker) -> Attributes {
        match (self, marker) {
            (Attributes::None | Attributes::Test, Marker::Test) => Attributes::Test,
            (Attributes::None | Attributes::Skip, Marker::Skip) => Attributes::Skip,
            (Attributes::Skip | Attributes::TestAndSkip, Marker::Test)
            | (Attributes::Test | Attributes::TestAndSkip, Marker::Skip) => Attributes::TestAndSkip,
            (attributes, Marker::OtherAttribute) => attributes,
        }
    }
}

impl Tests {
    fn scan(lines: &[&str]) -> Tests {
        let mut tests = Tests::default();
        let mut attributes = Attributes::None;
        for line in lines {
            let code = line.trim();
            match marker(code) {
                Some(marker) => attributes = attributes.with(&marker),
                None => {
                    tests.define(definition(code), attributes);
                    attributes = Attributes::None;
                }
            }
        }
        tests
    }

    fn define(&mut self, found: Option<Definition>, attributes: Attributes) {
        let skipped = matches!(attributes, Attributes::Skip | Attributes::TestAndSkip);
        let (name, skipped) = match (found, attributes) {
            (Some(Definition::SkippedTest(name)), _) => (name, true),
            (Some(Definition::Test(name)), _)
            | (Some(Definition::Function(name)), Attributes::Test | Attributes::TestAndSkip) => {
                (name, skipped)
            }
            _ => return,
        };
        if skipped {
            self.skipped.insert(name.clone());
        }
        self.defined.insert(name);
    }
}

fn marker(code: &str) -> Option<Marker> {
    const TEST: [&str; 3] = ["#[test]", "#[tokio::test", "#[gpui::test"];
    const SKIP: [&str; 3] = ["#[ignore", "@pytest.mark.skip", "@unittest.skip"];
    if TEST.iter().any(|start| code.starts_with(start)) {
        Some(Marker::Test)
    } else if SKIP.iter().any(|start| code.starts_with(start)) {
        Some(Marker::Skip)
    } else if code.starts_with("#[") || code.starts_with('@') {
        Some(Marker::OtherAttribute)
    } else {
        None
    }
}

fn definition(code: &str) -> Option<Definition> {
    const SKIPPED_CALLS: [&str; 5] = ["it.skip(", "test.skip(", "xit(", "xtest(", "describe.skip("];
    const TEST_CALLS: [&str; 2] = ["it(", "test("];
    if let Some(name) = rust_function(code) {
        return Some(Definition::Function(name));
    }
    if let Some(name) = python_test(code) {
        return Some(Definition::Test(name));
    }
    if let Some(name) = called_with_name(code, &SKIPPED_CALLS) {
        return Some(Definition::SkippedTest(name));
    }
    called_with_name(code, &TEST_CALLS).map(Definition::Test)
}

fn rust_function(code: &str) -> Option<String> {
    let rest = code
        .trim_start_matches("pub ")
        .trim_start_matches("pub(crate) ")
        .trim_start_matches("async ")
        .strip_prefix("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

fn python_test(code: &str) -> Option<String> {
    let rest = code.trim_start_matches("async ").strip_prefix("def ")?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    name.starts_with("test").then_some(name)
}

fn called_with_name(code: &str, calls: &[&str]) -> Option<String> {
    let rest = calls.iter().find_map(|call| code.strip_prefix(call))?;
    let quote = rest
        .chars()
        .next()
        .filter(|quote| "\"'`".contains(*quote))?;
    let name = rest[1..].split(quote).next()?;
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kratos_protocol::{
        CappedText, EditActivity, MessageId, RequiredText, Seq, ThreadId, Timestamp, TurnChanges,
        TurnId, TurnOrigin, TurnOutcome,
    };

    use super::*;

    fn from_user(text: &str) -> [ThreadEventBody; 2] {
        let message_id = MessageId::new(text.to_owned());
        [
            ThreadEventBody::MessageQueued {
                message_id: message_id.clone(),
                input: vec![MessageInput::Text {
                    text: RequiredText::new(text).unwrap(),
                }],
                origin: MessageOrigin::User,
            },
            accepted(message_id),
        ]
    }

    fn accepted(message_id: MessageId) -> ThreadEventBody {
        ThreadEventBody::MessageStatusChanged {
            message_id,
            status: MessageStatus::Accepted {
                turn_id: TurnId::new("t".to_owned()),
            },
        }
    }

    fn events_from(parts: impl IntoIterator<Item = Vec<ThreadEventBody>>) -> Vec<ThreadEventBody> {
        parts.into_iter().flatten().collect()
    }

    fn agent(item: AgentItem) -> ThreadEventBody {
        ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new("t".to_owned()),
            item,
            reason: None,
        }
    }

    fn reply(text: &str) -> ThreadEventBody {
        agent(AgentItem::Message {
            id: "m".into(),
            text: text.into(),
        })
    }

    fn command(text: &str, exit_code: Option<i32>) -> ThreadEventBody {
        agent(AgentItem::Command {
            id: "c".into(),
            command: text.into(),
            purpose: kratos_protocol::CommandPurpose::Run,
            cwd: None,
            status: ItemStatus::Completed,
            exit_code,
            output: CappedText::new("long output that must not reach the packet", 1_000),
            tests: None,
        })
    }

    fn from(provider: Provider) -> Reader<'static> {
        Reader::NextAgent { from: provider }
    }

    fn no_patch() -> Patch<'static> {
        Patch {
            text: "",
            truncated: false,
            scope: Scope::WholeFolder,
        }
    }

    #[test]
    fn helper_continuation_keeps_the_assignment_and_diff_and_requests_a_full_result() {
        let reader = Reader::HelperContinuation {
            from: Provider::Claude,
            kind: HelperKind::Builder,
        };
        let patch = Patch {
            text: "diff --git a/code.rs b/code.rs\n--- a/code.rs\n+++ b/code.rs\n+fn run() {}\n",
            ..no_patch()
        };
        let events = events_from([
            from_user("Build the CLI").to_vec(),
            vec![reply("Added run")],
        ]);
        let text = packet(&events, &patch, &reader);
        for expected in [
            "builder",
            "claude",
            "Build the CLI",
            "code.rs",
            "Added run",
            "full result",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        assert!(!text.contains("reply in two lines"));
    }

    #[test]
    fn the_packet_carries_the_task_word_for_word_and_asks_for_the_goal_first() {
        let events = events_from([
            from_user("Add a --json flag to `kratos list`. Never touch the store.").to_vec(),
            vec![reply("Working on it.")],
            from_user("Also keep the old output as the default.").to_vec(),
        ]);
        let packet = packet(&events, &no_patch(), &from(Provider::Claude));

        assert!(packet.contains("from claude"));
        assert!(packet.contains(
            "The user's task, word for word:\nAdd a --json flag to `kratos list`. Never touch the store.\n"
        ));
        assert!(packet.contains("- Also keep the old output as the default.\n"));
        assert!(packet.ends_with("reply in two lines: the goal, and your next step."));
        assert!(packet.contains("read_thread"));
    }

    #[test]
    fn what_the_user_sent_with_a_handoff_is_in_the_next_packet_without_the_old_summary() {
        let text = |text: &str| MessageInput::Text {
            text: RequiredText::new(text).unwrap(),
        };
        let handed_off = |id: &str, input| {
            let message_id = MessageId::new(id.into());
            vec![
                ThreadEventBody::MessageQueued {
                    message_id: message_id.clone(),
                    input,
                    origin: MessageOrigin::Handoff {
                        from: Provider::Claude,
                    },
                },
                accepted(message_id),
            ]
        };
        let events = events_from([
            from_user("Task.").to_vec(),
            handed_off("m1", vec![text("old summary"), text("Check the sidebar.")]),
            handed_off("m2", vec![text("old summary")]),
        ]);

        let packet = packet(&events, &no_patch(), &from(Provider::Codex));

        assert!(
            packet.contains("oldest first:\n- Check the sidebar.\n\n"),
            "{packet}"
        );
        assert!(!packet.contains("old summary"), "{packet}");
    }

    #[test]
    fn an_agent_that_builds_another_agents_plan_is_given_the_latest_one() {
        let plan = |text: &str| {
            agent(AgentItem::Plan {
                id: "plan".into(),
                text: text.into(),
            })
        };
        let events = events_from([
            from_user("Task.").to_vec(),
            vec![
                plan("1. The first idea"),
                plan("1. Split the state\n2. Keep widths"),
            ],
        ]);

        let packet = packet(&events, &no_patch(), &from(Provider::Claude));

        assert!(
            packet.contains("The latest plan:\n- 1. Split the state\n  2. Keep widths\n"),
            "{packet}"
        );
        assert!(!packet.contains("The first idea"), "{packet}");
    }

    #[test]
    fn commands_show_their_result_and_never_their_output() {
        let events = events_from([
            from_user("Fix the build.").to_vec(),
            vec![
                command("cargo build", Some(0)),
                command("cargo test\n--nocapture", Some(101)),
                command("cargo fmt", None),
            ],
        ]);
        let packet = packet(&events, &no_patch(), &from(Provider::Codex));

        assert!(packet.contains("- cargo build (passed, exit 0)\n"));
        assert!(packet.contains("- cargo test (failed, exit 101)\n"));
        assert!(packet.contains("- cargo fmt (result not recorded)\n"));
        assert!(!packet.contains("long output"));
    }

    #[test]
    fn only_the_newest_commands_and_replies_are_kept() {
        let mut events = from_user("Task.").to_vec();
        for index in 0..8 {
            events.push(command(&format!("step {index}"), Some(0)));
            events.push(reply(&format!("reply {index}")));
        }
        let packet = packet(&events, &no_patch(), &from(Provider::Codex));

        assert!(!packet.contains("step 2 "));
        assert!(packet.contains("step 3 "));
        assert!(packet.contains("step 7 "));
        assert!(!packet.contains("reply 5"));
        assert!(packet.contains("- reply 6\n- reply 7\n"));
    }

    #[test]
    fn messages_from_kratos_itself_are_not_mistaken_for_the_users_task() {
        let auto_id = MessageId::new("auto".to_owned());
        let events = events_from([
            vec![
                ThreadEventBody::MessageQueued {
                    message_id: auto_id.clone(),
                    input: vec![MessageInput::Text {
                        text: RequiredText::new("continue").unwrap(),
                    }],
                    origin: MessageOrigin::Continuation {
                        continuation_id: kratos_protocol::ContinuationId::new("k".to_owned()),
                    },
                },
                accepted(auto_id),
            ],
            from_user("The real task.").to_vec(),
        ]);
        let packet = packet(&events, &no_patch(), &from(Provider::Claude));

        assert!(packet.contains("word for word:\nThe real task.\n"));
        assert!(!packet.contains("continue\n"));
    }

    const PATCH: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1..2 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,12 +1,9 @@
 pub fn add() {}
-#[test]
-fn adds_two_numbers() {
-    assert_eq!(2, 2);
-}

 #[test]
+#[ignore]
 fn adds_zero() {}
 #[tokio::test]
-async fn old_name() {}
+async fn new_name() {}
diff --git a/tests/test_api.py b/tests/test_api.py
--- a/tests/test_api.py
+++ b/tests/test_api.py
@@ -1,4 +1,5 @@
+@pytest.mark.skip(reason=\"flaky\")
 def test_login():
     pass
-def test_logout():
-    pass
diff --git a/web/app.test.ts b/web/app.test.ts
--- a/web/app.test.ts
+++ b/web/app.test.ts
@@ -1,2 +1,2 @@
-it('renders the list', () => {});
+it.skip('renders the list', () => {});
";

    #[test]
    fn the_packet_names_each_test_that_was_removed_or_skipped() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&from_user("Task."), &patch, &from(Provider::Codex));

        assert!(packet.contains("Tests removed:\n- adds_two_numbers\n- old_name\n- test_logout\n"));
        assert!(
            packet
                .contains("Tests newly skipped:\n- adds_zero\n- renders the list\n- test_login\n")
        );
        assert!(packet.contains("- src/lib.rs +2 -5\n"));
        assert!(packet.contains("- tests/test_api.py +1 -2\n"));
    }

    #[test]
    fn a_renamed_test_counts_as_removed_but_an_untouched_one_does_not() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&from_user("Task."), &patch, &from(Provider::Codex));

        assert!(!packet.contains("- new_name\n"));
        assert!(!packet.contains("- test_login\n- test_logout"));
    }

    #[test]
    fn a_long_thread_fits_the_budget_and_says_what_it_left_out() {
        let mut events = from_user("Keep the public API stable.").to_vec();
        for index in 0..300 {
            events.extend(from_user(&format!("follow-up {index} {}", "x".repeat(60))));
        }
        let patch: String = (0..400)
            .map(|index| format!("diff --git a/f{index}.rs b/f{index}.rs\n@@ -1 +1 @@\n-a\n+b\n"))
            .collect();
        let patch = Patch {
            text: &patch,
            truncated: true,
            scope: Scope::WholeFolder,
        };
        let packet = packet(&events, &patch, &from(Provider::Claude));

        assert!(packet.len() <= BUDGET_CHARS, "{} chars", packet.len());
        assert!(packet.contains("word for word:\nKeep the public API stable.\n"));
        assert!(packet.contains(&format!("follow-up 299 {}", "x".repeat(60))));
        assert!(!packet.contains("follow-up 0 "));
        assert!(packet.contains("of 300 later messages from the user"));
        assert!(packet.contains("of 400 files changed"));
        assert!(packet.contains("the end of the diff"));
    }

    #[test]
    fn a_thread_with_no_user_message_still_builds_a_packet() {
        let packet = packet(&[], &no_patch(), &from(Provider::Codex));
        assert!(packet.contains("The thread has no message from the user."));
        let _ = ThreadId::new("unused".to_owned());
    }

    fn turn_edited(files: &[&str]) -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".to_owned()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges {
                files: files.iter().map(|file| (*file).to_owned()).collect(),
                activity: EditActivity::EditedOnly,
            },
            context: None,
            thought_ms: 0,
        }
    }

    fn at(seconds: u64, event: ThreadEventBody) -> ThreadEvent {
        ThreadEvent {
            thread_id: ThreadId::new("thread".to_owned()),
            seq: Seq::BEFORE_FIRST,
            at: Timestamp::at(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)).unwrap(),
            event,
        }
    }

    fn started() -> ThreadEventBody {
        ThreadEventBody::TurnStarted {
            turn_id: TurnId::new("turn".to_owned()),
            origin: TurnOrigin::default(),
        }
    }

    #[test]
    fn files_an_agent_edited_inside_the_folder_count_as_its_work() {
        let events = [
            at(10, started()),
            at(
                20,
                turn_edited(&[r"C:\work\app\src\lib.rs", "tests/api.rs"]),
            ),
            at(30, started()),
            at(
                40,
                turn_edited(&[
                    "./README.md",
                    r"C:\work\other\notes.md",
                    "../outside.rs",
                    r"\\?\c:\WORK\app\docs\a b.md",
                ]),
            ),
        ];

        let work = AgentWork::read(r"C:\work\app", &events);

        for edited in ["src/lib.rs", "tests/api.rs", "README.md", "docs/a b.md"] {
            assert!(work.did(edited, None), "{edited}");
        }
        for elsewhere in ["notes.md", "outside.rs", "../outside.rs", "src/main.rs"] {
            assert!(!work.did(elsewhere, None), "{elsewhere}");
        }
    }

    #[test]
    fn a_file_changed_while_a_turn_ran_counts_and_one_changed_between_turns_does_not() {
        let events = [
            at(10, started()),
            at(20, turn_edited(&[])),
            at(30, started()),
            at(40, turn_edited(&[])),
        ];
        let work = AgentWork::read("/work/app", &events);
        let second = |seconds| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));

        assert!(work.did("gen.rs", second(15)));
        assert!(work.did("gen.rs", second(40)));
        assert!(!work.did("gen.rs", second(25)));
        assert!(!work.did("gen.rs", second(5)));
        assert!(!work.did("gen.rs", second(41)));
        assert!(!work.did("gen.rs", None));
    }

    #[test]
    fn a_file_written_in_the_last_millisecond_of_a_turn_counts() {
        let instant = |micros| SystemTime::UNIX_EPOCH + Duration::from_micros(micros);
        let stamp = |micros| Timestamp::at(instant(micros)).unwrap();
        let events = [
            ThreadEvent {
                at: stamp(10_000_400),
                ..at(0, started())
            },
            ThreadEvent {
                at: stamp(20_000_900),
                ..at(0, turn_edited(&[]))
            },
        ];
        let work = AgentWork::read("/work/app", &events);

        assert!(work.did("gen.rs", Some(instant(10_000_100))));
        assert!(work.did("gen.rs", Some(instant(20_000_700))));
        assert!(!work.did("gen.rs", Some(instant(20_001_200))));
    }

    #[test]
    fn a_packet_limited_to_agent_edits_says_what_it_leaves_out() {
        let patch = Patch {
            text: PATCH,
            truncated: false,
            scope: Scope::AgentEdits,
        };
        let limited = packet(&from_user("Task."), &patch, &from(Provider::Codex));

        assert!(limited.contains("Files the agents changed, lines added"));
        assert!(limited.contains("can include an edit you made during a turn"));
        assert!(limited.contains("git status shows everything uncommitted"));
        let whole = Patch {
            scope: Scope::WholeFolder,
            ..patch
        };
        assert!(
            !packet(&from_user("Task."), &whole, &from(Provider::Codex)).contains("git status")
        );
    }

    #[test]
    fn a_side_chats_hidden_context_never_counts_as_a_request() {
        let text = |text: &str| MessageInput::Text {
            text: RequiredText::new(text).unwrap(),
        };
        let file = MessageInput::File {
            path: RequiredText::new("C:/notes/api.md").unwrap(),
        };
        let parent = ThreadId::new("parent".into());
        for hidden in ["[Mori side chat forked from thread parent.]", "A packet."] {
            let mut record = Record::default();
            record.queued(
                &[text(hidden), text("Why?"), file.clone()],
                &MessageOrigin::SideChat {
                    parent: parent.clone(),
                },
            );
            assert_eq!(record.requests, [input_text(&[text("Why?"), file.clone()])]);
        }
        let mut record = Record::default();
        record.queued(
            &[text("Question: Why?")],
            &MessageOrigin::FromSideChat { side_chat: parent },
        );
        assert_eq!(record.requests, ["(from the side chat) Question: Why?"]);
    }

    #[test]
    fn a_reply_over_several_lines_stays_inside_its_item() {
        let events = events_from([
            from_user("Task.").to_vec(),
            vec![agent(AgentItem::Message {
                id: "m".into(),
                text: "Done.\n\n1. Ran the tests.".into(),
            })],
        ]);

        let text = packet(&events, &no_patch(), &from(Provider::Claude));

        assert!(
            text.contains("- Done.\n  \n  1. Ran the tests.\n"),
            "{text}"
        );
    }

    #[test]
    fn withdrawn_and_draft_messages_never_reach_the_handoff_packet() {
        let withdrawn = MessageId::new("withdrawn".to_owned());
        let drafted = MessageId::new("drafted".to_owned());
        let queued = |id: &MessageId, text: &str| ThreadEventBody::MessageQueued {
            message_id: id.clone(),
            input: vec![MessageInput::Text {
                text: RequiredText::new(text).unwrap(),
            }],
            origin: MessageOrigin::User,
        };
        let mut events = vec![ThreadEventBody::UserMessage {
            text: "Legacy task.".to_owned(),
        }];
        events.extend(from_user("Accepted follow-up."));
        events.push(queued(&withdrawn, "Delete everything."));
        events.push(ThreadEventBody::MessageStatusChanged {
            message_id: withdrawn,
            status: MessageStatus::Cancelled,
        });
        events.push(queued(&drafted, "Unfinished draft."));
        events.push(ThreadEventBody::MessageStatusChanged {
            message_id: drafted,
            status: MessageStatus::Draft,
        });

        let text = packet(&events, &no_patch(), &from(Provider::Claude));

        assert!(text.contains("Legacy task."), "{text}");
        assert!(text.contains("Accepted follow-up."), "{text}");
        assert!(!text.contains("Delete everything."), "{text}");
        assert!(!text.contains("Unfinished draft."), "{text}");
    }
}
