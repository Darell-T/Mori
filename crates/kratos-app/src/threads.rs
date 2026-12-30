use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui::SharedString;
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, Approval, ChatReviewChoice, ContextLimit, Continuation, ContinuationId,
    ContinuationState, HelperId, LiveUpdate, MessageId, MessageInput, MessageOrigin, MessageStatus,
    PauseReason, Provider as EngineProvider, QuestionId, Review, ReviewId, Seq, ThreadEvent,
    ThreadEventBody, ThreadRelation, ThreadSettings, Timestamp, TurnId, TurnOrigin, WorkProof,
    after_note,
};

use crate::{
    access::Access,
    advisor::{ADVISOR, AdvisorInChat},
    agent::{LiveStep, Status, Turn, WaitingFor},
    answers::{AnswerSheet, DecidedAnswer, Decision, SheetPlace},
    attached,
    compacted::{CompactEnd, ContextSize},
    effort::Effort,
    engine,
    helpers::{Helper, Helpers, News, Receipt, Talk, TalkKind},
    live::{self, Live, Note, Part, QuestionStage},
    markdown::{Kept, without_backticks},
    motion::Glide,
    nearby::NearbyEntries,
    notifications::Headline,
    picker::Choice,
    plan::{self, PlanStage, PlanWork, Proposal, StartedBy},
    proof::CheckedWork,
    provider::{Model, Provider},
    review::ShownReview,
    saved::SessionCard,
    selection::TextSelection,
    takeover::Takeover,
    test_runs::TestsNow,
};

const TEST_NEWS: &str = "[Kratos ran `";

pub(crate) type ThreadId = u32;
pub(crate) type QueuedMessage = (SharedString, Vec<SharedString>);

#[derive(Clone, Copy, Debug)]
pub(crate) enum Writing {
    NothingNew,
    AtOnce,
    CalmlyFrom { turns: usize, newest: live::Replies },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThreadDefaults {
    pub(crate) model: Model,
    effort: Effort,
    pub(crate) access: Access,
    pub(crate) plan: bool,
}

impl ThreadDefaults {
    pub(crate) fn new(model: Model, effort: Effort, access: Access, plan: bool) -> Self {
        Self {
            model,
            effort: effort.within(model),
            access,
            plan,
        }
    }

    pub(crate) fn effort(self) -> Effort {
        self.effort
    }

    pub(crate) fn set_model(&mut self, model: Model) {
        self.model = model;
        self.effort = self.effort.within(model);
    }

    pub(crate) fn use_listed_model(&mut self) {
        self.set_model(self.model.as_listed());
    }

    pub(crate) fn choose(&mut self, choice: Choice) {
        match choice {
            Choice::Model(model) => self.set_model(model),
            Choice::Effort(effort) => self.set_effort(effort),
        }
    }

    pub(crate) fn set_effort(&mut self, effort: Effort) {
        self.effort = effort.within(self.model);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProjectPlace {
    #[default]
    LocalCheckout,
    NewWorktree,
    ExistingWorktree {
        path: PathBuf,
        label: SharedString,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkspaceTarget {
    #[default]
    NoProject,
    Project {
        name: SharedString,
        folder: PathBuf,
        place: ProjectPlace,
    },
}

impl WorkspaceTarget {
    fn project_label(&self) -> SharedString {
        match self {
            Self::NoProject => "No project".into(),
            Self::Project { name, .. } => name.clone(),
        }
    }

    pub(crate) fn folder(&self) -> &Path {
        match self {
            Self::NoProject => Path::new(""),
            Self::Project { folder, .. } => folder.as_path(),
        }
    }

    pub(crate) fn working_folder(&self) -> &Path {
        match self {
            Self::Project {
                place: ProjectPlace::ExistingWorktree { path, .. },
                ..
            } => path,
            Self::NoProject | Self::Project { .. } => self.folder(),
        }
    }

    pub(crate) fn settle_in(&mut self, settled: ProjectPlace) {
        if let Self::Project { place, .. } = self {
            *place = settled;
        }
    }

    pub(crate) fn place_label(&self) -> SharedString {
        match self {
            Self::Project {
                name,
                place: ProjectPlace::ExistingWorktree { label, .. },
                ..
            } => format!("{name}, {label}").into(),
            Self::NoProject | Self::Project { .. } => self.project_label(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContextLevel {
    #[default]
    Unknown,
    Used(ContextSize),
}

impl ContextLevel {
    pub(crate) fn size(self) -> Option<ContextSize> {
        match self {
            Self::Unknown => None,
            Self::Used(size) => Some(size),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReplyMode {
    queued: Vec<QueuedMessage>,
    editing: Editing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Editing {
    #[default]
    Nothing,
    Message {
        set_aside: Draft,
    },
}

impl ReplyMode {
    pub(crate) fn queued(&self) -> &[QueuedMessage] {
        &self.queued
    }

    pub(crate) fn enqueue(&mut self, item: QueuedMessage) {
        self.queued.push(item);
    }

    pub(crate) fn pop_queued(&mut self, index: usize) -> Option<QueuedMessage> {
        (index < self.queued.len()).then(|| self.queued.remove(index))
    }

    pub(crate) fn is_editing(&self) -> bool {
        matches!(self.editing, Editing::Message { .. })
    }

    pub(crate) fn edit(&mut self, set_aside: Draft) {
        self.editing = Editing::Message { set_aside };
    }

    pub(crate) fn end_edit(&mut self) -> Option<Draft> {
        match std::mem::take(&mut self.editing) {
            Editing::Message { set_aside } => Some(set_aside),
            Editing::Nothing => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Start {
    #[default]
    Over,
    OnItsWay,
    StopOnceStarted,
    Stopping,
}

impl Start {
    pub(crate) fn stop_once_started(&mut self) {
        if *self == Self::OnItsWay {
            *self = Self::StopOnceStarted;
        }
    }

    fn is_being_stopped(self) -> bool {
        matches!(self, Self::StopOnceStarted | Self::Stopping)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum History {
    #[default]
    Shown,
    Unread,
    LoadingUpTo(Seq),
}

impl History {
    pub(crate) fn up_to(last: Seq) -> Self {
        if last == Seq::BEFORE_FIRST {
            Self::Shown
        } else {
            Self::LoadingUpTo(last)
        }
    }

    pub(crate) fn heard(&mut self, batch: &[Followed]) {
        let Self::LoadingUpTo(last) = *self else {
            return;
        };
        let has_last =
            |followed: &Followed| matches!(followed, Followed::Event(event) if event.seq >= last);
        if batch.iter().any(has_last) {
            *self = Self::Shown;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThreadBackend {
    remote: Option<kratos_protocol::ThreadId>,
    pub(crate) start: Start,
    pub(crate) history: History,
    pub(crate) unechoed: Unechoed,
    pub(crate) last_sent: LastSent,
    pub(crate) allowance: Allowance,
    pub(crate) compacting: CompactAsk,
    pub(crate) bring_back: BringBack,
    pub(crate) own_limit: OwnLimit,
    notes: Vec<NoteOnItsWay>,
    heard: Vec<Talk>,
    advice: Vec<(MessageId, Talk)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LastSent {
    #[default]
    Nothing,
    With(ThreadDefaults),
}

impl LastSent {
    pub(crate) fn model(self) -> Option<Model> {
        match self {
            Self::With(sent) => Some(sent.model),
            Self::Nothing => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Allowance {
    #[default]
    Available,
    UsedUp {
        resets_at: Option<Timestamp>,
        goes_on: GoesOn,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GoesOn {
    ByItself,
    WhenYouAsk(ContinuationId),
    WhenYouSend,
}

impl From<&Continuation> for GoesOn {
    fn from(continuation: &Continuation) -> Self {
        match continuation.state {
            ContinuationState::Scheduled | ContinuationState::Sent { .. } => Self::ByItself,
            ContinuationState::AwaitingUser { .. } => Self::WhenYouAsk(continuation.id.clone()),
            ContinuationState::Cancelled { .. } => Self::WhenYouSend,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum OwnLimit {
    #[default]
    NotSet,
    SetFor {
        model: String,
        limit: ContextLimit,
    },
}

impl OwnLimit {
    pub(crate) fn of(settings: &ThreadSettings) -> Self {
        settings
            .context_limit_tokens
            .map_or(Self::NotSet, |limit| Self::SetFor {
                model: model_named(settings),
                limit,
            })
    }

    pub(crate) fn when_sending(&self, settings: &ThreadSettings) -> Option<ContextLimit> {
        match self {
            Self::SetFor { model, limit } if *model == model_named(settings) => Some(*limit),
            Self::SetFor { .. } | Self::NotSet => None,
        }
    }

    pub(crate) fn tokens(&self) -> Option<i64> {
        match self {
            Self::SetFor { limit, .. } => Some((*limit).into()),
            Self::NotSet => None,
        }
    }
}

fn model_named(settings: &ThreadSettings) -> String {
    settings
        .model
        .as_ref()
        .map(|model| model.as_str().to_owned())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CompactAsk {
    #[default]
    NotAsked,
    OnItsWay,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BringBack {
    #[default]
    NotAsked,
    OnItsWay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NoteOnItsWay {
    message: MessageId,
    entry: usize,
    parts_before: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) text: SharedString,
    pub(crate) files: Vec<SharedString>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum DecisionChange {
    #[default]
    Closed,
    Open {
        decision: Decision,
        sheet: AnswerSheet,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Visit {
    #[default]
    NotOpenedYet,
    OnScreen,
    OnScreenWithNews {
        from: usize,
    },
    Left {
        entries: usize,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Unopened {
    #[default]
    Nothing,
    Finished,
    StoppedWithError,
}

pub(crate) enum Entry {
    You {
        text: SharedString,
        files: Vec<SharedString>,
    },
    Agent(Turn),
    TookOver(Takeover),
    FromSideChat(SharedString),
}

impl Entry {
    fn turn(&self) -> Option<&Turn> {
        match self {
            Self::Agent(turn) => Some(turn),
            Self::You { .. } | Self::TookOver(_) | Self::FromSideChat(_) => None,
        }
    }

    fn turn_mut(&mut self) -> Option<&mut Turn> {
        match self {
            Self::Agent(turn) => Some(turn),
            Self::You { .. } | Self::TookOver(_) | Self::FromSideChat(_) => None,
        }
    }
}

pub(crate) struct Thread {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) entries: Vec<Entry>,
    pub(crate) defaults: ThreadDefaults,
    pub(crate) workspace: WorkspaceTarget,
    pub(crate) context: ContextLevel,
    pub(crate) pinned: bool,
    pub(crate) session_card: SessionCard,
    pub(crate) when: &'static str,
    pub(crate) reply_mode: ReplyMode,
    pub(crate) backend: ThreadBackend,
    pub(crate) draft: Draft,
    pub(crate) transcript: Glide,
    pub(crate) nearby: NearbyEntries,
    pub(crate) kept: Kept,
    pub(crate) selection: TextSelection,
    pub(crate) decision_change: DecisionChange,
    pub(crate) kind: ThreadKind,
    pub(crate) unsent_side_chat: SharedString,
    pub(crate) helpers: Helpers,
    pub(crate) tests: TestsNow,
    pub(crate) projects_test_command: Option<String>,
    pub(crate) review_choice: ChatReviewChoice,
    pub(crate) advisor: AdvisorInChat,
    visit: Visit,
    unopened: Unopened,
    fresh_news: Option<Headline>,
    shown_since: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ThreadKind {
    OnItsOwn,
    SideChatOf(kratos_protocol::ThreadId),
    HelperOf {
        parent: kratos_protocol::ThreadId,
        main_agent: (Provider, Option<Model>),
    },
}

impl ThreadKind {
    pub(crate) fn of(relation: &ThreadRelation, agent: EngineProvider) -> Self {
        match relation {
            ThreadRelation::Standalone => Self::OnItsOwn,
            ThreadRelation::SideChatOf(parent) => Self::SideChatOf(parent.clone()),
            ThreadRelation::HelperOf(parent) => Self::HelperOf {
                parent: parent.clone(),
                main_agent: (engine::subscription_of(agent), None),
            },
        }
    }

    pub(crate) fn is_helper(&self) -> bool {
        matches!(self, Self::HelperOf { .. })
    }

    pub(crate) fn parent(&self) -> Option<&kratos_protocol::ThreadId> {
        match self {
            Self::OnItsOwn => None,
            Self::SideChatOf(parent) | Self::HelperOf { parent, .. } => Some(parent),
        }
    }

    fn reads(&self, followed: Followed) -> Followed {
        match self {
            Self::OnItsOwn => followed,
            Self::SideChatOf(_) | Self::HelperOf { .. } => live::plan_as_reply(followed),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unechoed {
    messages: usize,
    pub(crate) turns: usize,
}

impl Thread {
    pub(crate) fn new(id: ThreadId, title: SharedString, model: Model) -> Self {
        let transcript = Glide::new();
        Self {
            id,
            title: without_backticks(&title),
            entries: Vec::new(),
            defaults: ThreadDefaults::new(model, Effort::default(), Access::default(), false),
            workspace: WorkspaceTarget::NoProject,
            context: ContextLevel::Unknown,
            pinned: false,
            session_card: SessionCard::default(),
            when: "now",
            reply_mode: ReplyMode::default(),
            backend: ThreadBackend::default(),
            draft: Draft::default(),
            nearby: NearbyEntries::new(transcript.clone()),
            kept: Kept::default(),
            transcript,
            selection: TextSelection::default(),
            decision_change: DecisionChange::default(),
            kind: ThreadKind::OnItsOwn,
            unsent_side_chat: SharedString::default(),
            helpers: Helpers::default(),
            tests: TestsNow::default(),
            projects_test_command: None,
            review_choice: ChatReviewChoice::default(),
            advisor: AdvisorInChat::default(),
            visit: Visit::default(),
            unopened: Unopened::default(),
            fresh_news: None,
            shown_since: SystemTime::now(),
        }
    }

    pub(crate) fn arrive(&mut self) {
        if self.visit == Visit::NotOpenedYet {
            self.transcript.scroll_to_bottom();
        }
        self.visit = match self.visit {
            Visit::Left { entries } if entries < self.entries.len() => {
                self.nearby.changed_from(entries);
                Visit::OnScreenWithNews { from: entries }
            }
            Visit::NotOpenedYet | Visit::Left { .. } => Visit::OnScreen,
            on_screen @ (Visit::OnScreen | Visit::OnScreenWithNews { .. }) => on_screen,
        };
        self.unopened = Unopened::Nothing;
        self.nearby.chat_opened();
    }

    pub(crate) fn leave(&mut self) {
        self.kept.keep_only_drawn();
        self.visit = Visit::Left {
            entries: self.entries.len(),
        };
    }

    pub(crate) fn drop_drawings(&self) {
        self.kept.drop_all();
        self.selection.forget_drawn();
    }

    pub(crate) fn first_unseen(&self) -> Option<usize> {
        match self.visit {
            Visit::OnScreenWithNews { from } => Some(from),
            Visit::NotOpenedYet | Visit::OnScreen | Visit::Left { .. } => None,
        }
    }

    pub(crate) fn remote(&self) -> Option<&kratos_protocol::ThreadId> {
        self.backend.remote.as_ref()
    }

    pub(crate) fn set_remote(&mut self, id: kratos_protocol::ThreadId) {
        self.backend.remote = Some(id);
    }

    pub(crate) fn in_charge(&self) -> ThreadDefaults {
        self.awaiting_takeover().unwrap_or(self.defaults)
    }

    pub(crate) fn awaiting_takeover(&self) -> Option<ThreadDefaults> {
        self.remote()?;
        match self.backend.last_sent {
            LastSent::With(sent) if sent.model.subscription != self.defaults.model.subscription => {
                Some(sent)
            }
            LastSent::With(_) | LastSent::Nothing => None,
        }
    }

    pub(crate) fn send_with_picked_model(&mut self) -> LastSent {
        std::mem::replace(&mut self.backend.last_sent, LastSent::With(self.defaults))
    }

    pub(crate) fn stay_with_current_agent(&mut self) {
        let current = self.in_charge();
        self.defaults.set_model(current.model);
        self.defaults.set_effort(current.effort());
    }

    pub(crate) fn sent_to_engine(&mut self) {
        self.backend.unechoed.messages += 1;
        self.backend.unechoed.turns += 1;
    }

    pub(crate) fn send_failed(&mut self, trouble: live::Trouble) {
        self.backend.unechoed = Unechoed::default();
        if let Some(live) = self.running_live() {
            live.fail(trouble);
        }
    }

    pub(crate) fn message_not_sent(&mut self, trouble: live::Trouble) {
        self.backend.unechoed = Unechoed::default();
        if let Some(live) = self.running_live() {
            live.not_sent(trouble);
        }
    }

    fn never_ran(&mut self) {
        let is_stopping = self.backend.start == Start::Stopping;
        if let Some(turn) = self.last_turn().filter(|_| is_stopping)
            && turn.live.turn.is_none()
        {
            turn.live.end = Some(live::End::Stopped);
            self.backend.unechoed.turns = 0;
        }
    }

    pub(crate) fn early_stop_is_done(&mut self) -> bool {
        let is_stopping = self.backend.start == Start::Stopping;
        let is_done = is_stopping && self.last_turn().is_some_and(|turn| turn.live.end.is_some());
        if is_done {
            self.backend.start = Start::Over;
        }
        is_done
    }

    pub(crate) fn stop_answered(&mut self) {
        let never_started = self
            .entries
            .iter_mut()
            .filter_map(Entry::turn_mut)
            .filter(|turn| turn.live.turn.is_none());
        for turn in never_started {
            turn.nothing_left_to_stop();
        }
    }

    pub(crate) fn could_not_stop(&mut self) {
        self.backend.start = Start::Over;
        self.entries
            .iter_mut()
            .rev()
            .filter_map(Entry::turn_mut)
            .any(Turn::could_not_stop);
    }

    pub(crate) fn unsent(&self) -> Option<(usize, &live::Trouble)> {
        let (entry, Entry::Agent(turn)) = self.entries.iter().enumerate().next_back()? else {
            return None;
        };
        if turn.live.end != Some(live::End::NotSent) {
            return None;
        }
        turn.live.parts.iter().find_map(|part| match part {
            live::Part::Trouble(trouble) => Some((entry, trouble)),
            _ => None,
        })
    }

    pub(crate) fn is_asking(&self) -> bool {
        self.open_question().is_some() || self.waiting_approvals().is_some()
    }

    pub(crate) fn is_revealing(&self) -> bool {
        self.newest_live().is_some_and(Live::is_revealing)
    }

    pub(crate) fn finish_writing(&self) {
        if let Some(live) = self.newest_live() {
            live.show_every_word();
        }
    }

    fn newest_live(&self) -> Option<&Live> {
        self.turns().next_back().map(|turn| &*turn.live)
    }

    pub(crate) fn writing_before(&self, batch: &[Followed], is_calm: bool) -> Writing {
        if !is_calm {
            return Writing::AtOnce;
        }
        if !batch.iter().any(|followed| self.brings_new_words(followed)) {
            return Writing::NothingNew;
        }
        Writing::CalmlyFrom {
            turns: self.turns().count(),
            newest: self.newest_live().map(Live::replies).unwrap_or_default(),
        }
    }

    pub(crate) fn write_on(&self, writing: Writing) {
        let Some(live) = self.newest_live() else {
            return;
        };
        match writing {
            Writing::NothingNew => {}
            Writing::AtOnce => live.show_every_word(),
            Writing::CalmlyFrom { turns, newest } if turns == self.turns().count() => {
                live.reveal_from(newest);
            }
            Writing::CalmlyFrom { .. } => live.reveal_from(live::Replies::default()),
        }
    }

    pub(crate) fn keep_up_with_end(&self, is_calm: bool) {
        if is_calm {
            self.transcript.follow_end();
        } else {
            self.transcript.scroll_to_bottom();
        }
    }

    fn brings_new_words(&self, followed: &Followed) -> bool {
        let Followed::Event(event) = followed else {
            return matches!(followed, Followed::Live(LiveUpdate::ReplyDelta { .. }));
        };
        let is_message = matches!(
            &event.event,
            ThreadEventBody::ItemCompleted {
                item: AgentItem::Message { .. },
                ..
            }
        );
        is_message && event.at.instant() >= self.shown_since
    }

    pub(crate) fn unopened(&self) -> Unopened {
        self.unopened
    }

    pub(crate) fn follow(&mut self, followed: Followed) -> bool {
        let is_new =
            matches!(&followed, Followed::Event(event) if event.at.instant() >= self.shown_since);
        let was_busy = self.is_busy();
        let news_before = self.news();
        let changed = self.follow_one(followed);
        if changed && !self.is_busy() {
            self.nearby
                .changed_from(self.entries.len().saturating_sub(2));
        }
        let news = self.news();
        if news != news_before {
            self.fresh_news = news.filter(|_| is_new);
        }
        if self.is_busy() {
            self.unopened = Unopened::Nothing;
        } else if was_busy && is_new && self.is_out_of_sight() {
            self.unopened = self.how_it_ended();
        }
        changed
    }

    pub(crate) fn news(&self) -> Option<Headline> {
        if self.kind != ThreadKind::OnItsOwn {
            return None;
        }
        match self.waiting_for() {
            Some(WaitingFor::Permission(_)) => Some(Headline::NeedsApproval),
            Some(WaitingFor::Answer(_)) => Some(Headline::HasQuestion),
            Some(WaitingFor::PlanApproval) => Some(Headline::HasPlan),
            None if self.is_busy() => None,
            None => match self.how_it_ended() {
                Unopened::Finished => Some(Headline::Finished),
                Unopened::StoppedWithError => Some(Headline::StoppedWithError),
                Unopened::Nothing => None,
            },
        }
    }

    pub(crate) fn take_fresh_news(&mut self) -> Option<Headline> {
        let fresh = self.fresh_news.take()?;
        (self.news() == Some(fresh)).then_some(fresh)
    }

    fn is_out_of_sight(&self) -> bool {
        self.kind == ThreadKind::OnItsOwn
            && matches!(self.visit, Visit::NotOpenedYet | Visit::Left { .. })
    }

    fn how_it_ended(&self) -> Unopened {
        match self
            .turns()
            .next_back()
            .and_then(|turn| turn.live.end.as_ref())
        {
            Some(live::End::Done) => Unopened::Finished,
            Some(live::End::Failed | live::End::NotSent) => Unopened::StoppedWithError,
            Some(live::End::Stopped) | None => Unopened::Nothing,
        }
    }

    fn follow_one(&mut self, followed: Followed) -> bool {
        let followed = self.kind.reads(followed);
        let handled = match &followed {
            Followed::Live(update) => self.follow_tests(update),
            Followed::Event(event) => self.follow_event(event),
        };
        if handled {
            return true;
        }
        self.follow_allowance(&followed);
        if let Some(used) = live::context_used(&followed) {
            self.context = ContextLevel::Used(used);
        }
        if let Followed::Event(event) = &followed
            && let Some(changed) = self
                .follow_compacting(event)
                .or_else(|| self.follow_message(event))
        {
            return changed;
        }
        let asks = matches!(
            &followed,
            Followed::Event(event) if matches!(event.event, ThreadEventBody::QuestionAsked { .. })
        );
        let changed = self.apply_to_its_turn(followed);
        if asks {
            self.keep_question_behind_draft();
        }
        changed
    }

    fn apply_to_its_turn(&mut self, followed: Followed) -> bool {
        let owner = live::turn_of(&followed).and_then(|id| self.turn_with_id(id));
        let Some((entry, turn)) = owner else {
            return self.running_live().is_some_and(|live| live.apply(followed));
        };
        let changed = turn.live.apply(followed);
        if changed && turn.live.end.is_some() {
            self.nearby.changed_from(entry);
        }
        changed
    }

    fn follow_tests(&mut self, update: &LiveUpdate) -> bool {
        match update {
            LiveUpdate::TestsStarted { run } => {
                self.tests.started(run.clone());
                true
            }
            LiveUpdate::TestOutput { run_id, delta } => self.tests.output_grew(run_id, delta),
            LiveUpdate::TestsEnded { run_id, end } => self.tests.ended(run_id, end.clone()),
            _ => false,
        }
    }

    fn follow_event(&mut self, event: &ThreadEvent) -> bool {
        match &event.event {
            ThreadEventBody::ReviewChanged { review } => self.review_changed(review.clone()),
            ThreadEventBody::ReviewChoiceChanged { choice } => self.review_choice = *choice,
            ThreadEventBody::AdvisorChanged { status } => self.advisor.status.clone_from(status),
            ThreadEventBody::MessageQueued {
                message_id,
                input,
                origin,
            } => {
                return self.follow_queued(event, message_id, input, origin);
            }
            ThreadEventBody::MessageStatusChanged { message_id, status } => {
                return self.advice_moved_on(message_id, status);
            }
            ThreadEventBody::WorkProven { proof } => return self.work_proven(proof),
            ThreadEventBody::TurnStarted { .. } => {
                self.tests.forget_problem();
                return false;
            }
            _ => return self.follow_chat_event(event),
        }
        true
    }

    fn follow_chat_event(&mut self, event: &ThreadEvent) -> bool {
        if self.follow_helper(event) {
            return true;
        }
        match &event.event {
            ThreadEventBody::SettingsChanged { settings } => {
                self.defaults.plan = settings.plan_mode;
                self.backend.own_limit = OwnLimit::of(settings);
                true
            }
            ThreadEventBody::ItemCompleted {
                item: AgentItem::Plan { .. },
                ..
            } => {
                self.settle_open_plan(PlanStage::Replaced);
                false
            }
            ThreadEventBody::QuestionAnswered { question_id }
            | ThreadEventBody::QuestionClosed { question_id, .. } => {
                self.put_answer_last(question_id);
                self.live_asking(question_id)
                    .is_some_and(|live| live.question_event(event.event.clone()))
            }
            ThreadEventBody::HandedOff {
                from,
                to,
                from_model,
                to_model,
            } => {
                let before = (*from, from_model.as_ref());
                let after = (*to, to_model.as_ref());
                let takeover = if self.kind.is_helper() {
                    Takeover::of_a_helper(before, after)
                } else {
                    Takeover::between(before, after)
                };
                self.moved_to(engine::chosen_model(*to, to_model.as_ref(), None));
                self.context = ContextLevel::Unknown;
                self.backend.allowance = Allowance::Available;
                self.put_before_what_you_sent(Entry::TookOver(takeover));
                true
            }
            _ => false,
        }
    }

    fn moved_to(&mut self, model: Model) {
        let is_news = self.backend.history == History::Shown
            && self.in_charge().model.subscription != model.subscription;
        let LastSent::With(sent) = self.backend.last_sent else {
            return;
        };
        if !is_news {
            return;
        }
        let mut moved = sent;
        moved.set_model(model);
        if self.defaults == sent {
            self.defaults = moved;
        }
        self.backend.last_sent = LastSent::With(moved);
    }

    fn work_proven(&mut self, proof: &WorkProof) -> bool {
        let Some((entry, turn)) = self.turn_with_id(&proof.turn_id) else {
            return false;
        };
        turn.checked = Some(Box::new(CheckedWork::new(proof.clone())));
        self.nearby.changed_from(entry);
        true
    }

    pub(crate) fn checked_work_at(&mut self, entry: usize) -> Option<&mut CheckedWork> {
        self.entries
            .get_mut(entry)?
            .turn_mut()?
            .checked
            .as_deref_mut()
    }

    pub(crate) fn review_changed(&mut self, review: Review) {
        let known = self.entry_of_review(&review.id);
        let newest = || self.indexed_turns().next_back().map(|(at, _)| at);
        let Some(at) = known.or_else(newest) else {
            return;
        };
        if let Some(Entry::Agent(turn)) = self.entries.get_mut(at) {
            match &mut turn.review {
                Some(shown) if known.is_some() => shown.changed(review),
                shown => *shown = Some(Box::new(ShownReview::new(review))),
            }
            self.nearby.changed_from(at);
        }
    }

    pub(crate) fn review_submission_finished(&mut self, id: &ReviewId) {
        let at = self.entry_of_review(id);
        if let Some(review) = at.and_then(|at| self.review_at(at)) {
            review.submission_finished();
        }
    }

    pub(crate) fn review_submission_failed(&mut self, id: &ReviewId, problem: SharedString) {
        let at = self.entry_of_review(id);
        if let Some(review) = at.and_then(|at| self.review_at(at)) {
            review.submission_failed(problem);
        }
    }

    pub(crate) fn review_at(&mut self, entry: usize) -> Option<&mut ShownReview> {
        self.entries
            .get_mut(entry)?
            .turn_mut()?
            .review
            .as_deref_mut()
    }

    fn reviews(&self) -> impl DoubleEndedIterator<Item = (usize, &ShownReview)> {
        self.indexed_turns()
            .filter_map(|(at, turn)| Some((at, turn.review.as_deref()?)))
    }

    fn entry_of_review(&self, id: &ReviewId) -> Option<usize> {
        let known = self.reviews().rev().find(|(_, review)| review.id() == id);
        known.map(|(at, _)| at)
    }

    pub(crate) fn newest_review(&self) -> Option<(usize, &ShownReview)> {
        self.reviews().next_back()
    }

    fn is_reviewer(&self, helper: &HelperId) -> bool {
        self.reviews()
            .any(|(_, review)| review.reviewer().as_ref() == Some(helper))
    }

    pub(crate) fn review_after_fixes(&self) -> Option<(HelperId, u8)> {
        let (at, review) = self.newest_review()?;
        let you_spoke = self.entries[at..].iter().any(|entry| match entry {
            Entry::You { .. } => true,
            Entry::Agent(turn) => {
                let parts = turn.live.parts.iter();
                turn.live.end.is_none() && parts.clone().any(|part| matches!(part, Part::Said(_)))
            }
            Entry::TookOver(_) | Entry::FromSideChat(_) => false,
        });
        let is_waiting = review.is_being_fixed() && self.is_busy() && !you_spoke;
        is_waiting.then(|| Some((review.reviewer()?, review.round())))?
    }

    fn turn_with_id(&mut self, id: &TurnId) -> Option<(usize, &mut Turn)> {
        self.entries
            .iter_mut()
            .enumerate()
            .rev()
            .filter_map(|(at, entry)| Some((at, entry.turn_mut()?)))
            .find(|(_, turn)| turn.live.turn.as_ref() == Some(id))
    }

    fn follow_helper(&mut self, event: &ThreadEvent) -> bool {
        let in_charge = self.in_charge().model.subscription;
        let news = self.helpers.follow(event, in_charge);
        if let ThreadEventBody::HelperModelKnown { helper_id, .. } = &event.event {
            self.show_helper_model(helper_id);
        }
        match news {
            News::NotAboutHelpers => false,
            News::Changed => true,
            News::Talked(talk) if self.is_reviewer(&talk.helper) => true,
            News::Talked(talk) => {
                if let Some(turn) = self.last_turn() {
                    turn.live.talk(talk);
                }
                true
            }
            News::Finished(id, receipt) => {
                self.entries
                    .iter_mut()
                    .rev()
                    .filter_map(Entry::turn_mut)
                    .any(|turn| turn.live.helper_finished(&id, receipt));
                true
            }
        }
    }

    pub(crate) fn helper_runs_on(&mut self, id: &HelperId, agent: Provider) {
        self.helpers.runs_on(id, agent);
        self.show_helper(id, (agent, self.helpers.get(id).and_then(Helper::model)));
    }

    fn show_helper_model(&mut self, id: &HelperId) {
        if let Some(runs_on) = self.helpers.get(id).map(Helper::runs_on) {
            self.show_helper(id, runs_on);
        }
    }

    fn show_helper(&mut self, id: &HelperId, runs_on: (Provider, Option<Model>)) {
        for turn in self.entries.iter_mut().filter_map(Entry::turn_mut) {
            turn.live.helper_runs_on(id, runs_on);
        }
    }

    fn follow_queued(
        &mut self,
        event: &ThreadEvent,
        message_id: &MessageId,
        input: &[MessageInput],
        origin: &MessageOrigin,
    ) -> bool {
        if !matches!(
            origin,
            MessageOrigin::Review { .. }
                | MessageOrigin::RunawayWarning
                | MessageOrigin::Advisor { .. }
        ) {
            self.follow_helper(event);
        }
        match (origin, &self.kind) {
            (MessageOrigin::Review { .. } | MessageOrigin::RunawayWarning, _) => {}
            (MessageOrigin::Advisor { advisor, weight }, _) => {
                let helper = HelperId::new(advisor.as_str().to_owned());
                let agent = self
                    .helpers
                    .own_agent(&helper)
                    .or(self.advisor.runs_on())
                    .unwrap_or(self.in_charge().model.subscription);
                let advice = Talk {
                    helper,
                    name: ADVISOR.into(),
                    agent,
                    model: self.advisor.model_on(agent),
                    kind: TalkKind::Advised(*weight),
                    text: words_in(input).into(),
                    receipt: Receipt::default(),
                };
                self.backend.advice.push((message_id.clone(), advice));
            }
            (MessageOrigin::HelperReport { helper }, _) => {
                let id = HelperId::new(helper.as_str().to_owned());
                let news = self.helpers.reported(&id, after_note(&words_in(input)));
                let news = news.filter(|_| !self.is_reviewer(&id));
                if let (Some(talk), Some(turn)) = (news, self.last_turn()) {
                    turn.live.talk(talk);
                }
            }
            (MessageOrigin::Thread { .. }, ThreadKind::HelperOf { main_agent, .. }) => {
                let words = words_in(input);
                self.hear(Talk::from_main_agent(
                    *main_agent,
                    after_note(&words).to_owned().into(),
                ));
            }
            (MessageOrigin::FinishedPlan, _) => {
                self.settle_open_plan(PlanStage::Started(StartedBy::ThreadPermission))
            }
            (MessageOrigin::Handoff { .. }, _) => return input.len() <= 1,
            (MessageOrigin::FromSideChat { .. }, _) => {
                self.put_before_what_you_sent(Entry::FromSideChat(words_in(input).into()));
            }
            _ => return false,
        }
        true
    }

    fn hear(&mut self, heard: Talk) {
        match self.running_live() {
            Some(live) => live.talk(heard),
            None => self.backend.heard.push(heard),
        }
    }

    fn advice_moved_on(&mut self, id: &MessageId, status: &MessageStatus) -> bool {
        let waiting = &mut self.backend.advice;
        let Some(at) = waiting.iter().position(|(message, _)| message == id) else {
            return false;
        };
        match status {
            MessageStatus::Queued | MessageStatus::Draft | MessageStatus::Submitting => {}
            MessageStatus::Accepted { .. } => {
                let (_, advice) = waiting.remove(at);
                self.hear(advice);
            }
            MessageStatus::Failed { .. }
            | MessageStatus::Unknown { .. }
            | MessageStatus::Cancelled => {
                waiting.remove(at);
            }
        }
        true
    }

    fn put_before_what_you_sent(&mut self, entry: Entry) {
        let Unechoed { messages, turns } = self.backend.unechoed;
        let at = self.entries.len().saturating_sub(messages + turns);
        if let Visit::OnScreenWithNews { from: first } | Visit::Left { entries: first } =
            &mut self.visit
        {
            *first += usize::from(*first > at);
        }
        self.entries.insert(at, entry);
    }

    fn follow_allowance(&mut self, followed: &Followed) {
        let Followed::Event(event) = followed else {
            return;
        };
        self.backend.allowance = match (&event.event, &self.backend.allowance) {
            (
                ThreadEventBody::ThreadPaused {
                    reason: PauseReason::UsageLimit { resets_at, .. },
                },
                _,
            ) => Allowance::UsedUp {
                resets_at: resets_at.clone(),
                goes_on: GoesOn::ByItself,
            },
            (
                ThreadEventBody::ContinuationChanged { continuation },
                Allowance::UsedUp { resets_at, .. },
            ) => Allowance::UsedUp {
                resets_at: continuation.resets_at.clone().or(resets_at.clone()),
                goes_on: GoesOn::from(continuation),
            },
            (
                ThreadEventBody::ThreadPaused { .. }
                | ThreadEventBody::ThreadResumed
                | ThreadEventBody::TurnStarted { .. },
                _,
            ) => Allowance::Available,
            _ => return,
        };
    }

    fn follow_compacting(&mut self, event: &ThreadEvent) -> Option<bool> {
        match &event.event {
            ThreadEventBody::MessageQueued {
                origin: MessageOrigin::Compact,
                ..
            } => {
                self.backend.compacting = CompactAsk::OnItsWay;
                Some(false)
            }
            ThreadEventBody::ContextCompacted { compaction } => {
                self.context = match self.context {
                    ContextLevel::Used(size) => size
                        .after(compaction.size)
                        .map_or(ContextLevel::Unknown, ContextLevel::Used),
                    ContextLevel::Unknown => ContextLevel::Unknown,
                };
                self.compact_ended(CompactEnd::Compacted(compaction.clone()));
                Some(true)
            }
            ThreadEventBody::CompactFailed { error } => {
                self.compact_failed(error.clone().into());
                Some(true)
            }
            _ => None,
        }
    }

    pub(crate) fn compact_failed(&mut self, reason: SharedString) {
        self.backend.compacting = CompactAsk::NotAsked;
        if self.running_live().is_none()
            && let Some(Entry::Agent(turn)) = self.entries.last_mut()
            && turn.live.failed_to_compact(&reason)
        {
            turn.live.compact_ended(CompactEnd::Failed(reason));
            return;
        }
        self.compact_ended(CompactEnd::Failed(reason));
    }

    fn compact_ended(&mut self, end: CompactEnd) {
        if let Some(live) = self.running_live() {
            live.compact_ended(end);
            return;
        }
        let mut turn = Turn::live();
        turn.live.compact_ended(end);
        turn.live.end = Some(live::End::Done);
        self.entries.push(Entry::Agent(turn));
    }

    fn follow_message(&mut self, event: &ThreadEvent) -> Option<bool> {
        match &event.event {
            ThreadEventBody::MessageQueued {
                message_id,
                input,
                origin,
            } => Some(self.echo_message(message_id, written_by_you(input, origin))),
            ThreadEventBody::MessageStatusChanged { message_id, status } => match status {
                MessageStatus::Accepted { turn_id } => Some(self.place_note(message_id, turn_id)),
                MessageStatus::Cancelled | MessageStatus::Draft => {
                    self.backend.compacting = CompactAsk::NotAsked;
                    self.never_ran();
                    None
                }
                _ => None,
            },
            ThreadEventBody::TurnStarted {
                turn_id, origin, ..
            } => {
                let changed = self.echo_turn(origin);
                let compacting = std::mem::take(&mut self.backend.compacting);
                if let Some(live) = self.running_live() {
                    if compacting == CompactAsk::OnItsWay {
                        live.moment = live::Moment::Compacting;
                    }
                    live.began(event.at.instant());
                    live.turn = Some(turn_id.clone());
                }
                Some(changed)
            }
            _ => None,
        }
    }

    fn keep_question_behind_draft(&mut self) {
        if !self.draft.text.trim().is_empty()
            && let Some(sheet) = self.open_sheet_mut()
        {
            sheet.place = SheetPlace::Hidden;
        }
    }

    fn echo_message(&mut self, id: &MessageId, input: &[MessageInput]) -> bool {
        self.start_plan_outside_plan_mode();
        if self.backend.unechoed.messages > 0 {
            self.backend.unechoed.messages -= 1;
            return false;
        }
        let text = words_in(input);
        let files = input
            .iter()
            .filter_map(|part| match part {
                MessageInput::Image { path } | MessageInput::File { path } => {
                    Some(SharedString::from(path.as_str().to_owned()))
                }
                MessageInput::Text { .. } => None,
            })
            .collect();
        let parts_before = self.running_live().map(|live| live.parts.len());
        if let Some(parts_before) = parts_before {
            self.backend.notes.push(NoteOnItsWay {
                message: id.clone(),
                entry: self.entries.len(),
                parts_before,
            });
        }
        self.entries.push(Entry::You {
            text: text.into(),
            files,
        });
        true
    }

    fn place_note(&mut self, message: &MessageId, turn: &TurnId) -> bool {
        let Some(waiting) = self
            .backend
            .notes
            .iter()
            .position(|note| note.message == *message)
        else {
            return false;
        };
        let note = self.backend.notes.remove(waiting);
        let reads_it = |entry: &Entry| matches!(entry, Entry::Agent(at) if at.live.turn.as_ref() == Some(turn));
        let Some(reader) = self.entries.iter().take(note.entry).rposition(reads_it) else {
            return false;
        };
        let Some(Entry::You { text, files }) = self.take_entry(note.entry) else {
            return false;
        };
        if let Entry::Agent(turn) = &mut self.entries[reader] {
            turn.say(note.parts_before, Note { text, files });
        }
        true
    }

    fn take_entry(&mut self, at: usize) -> Option<Entry> {
        if !matches!(self.entries.get(at), Some(Entry::You { .. })) {
            return None;
        }
        for note in &mut self.backend.notes {
            note.entry -= usize::from(note.entry > at);
        }
        if let Visit::OnScreenWithNews { from: first } | Visit::Left { entries: first } =
            &mut self.visit
        {
            *first -= usize::from(*first > at);
        }
        Some(self.entries.remove(at))
    }

    fn echo_turn(&mut self, origin: &TurnOrigin) -> bool {
        if origin.is_messages() && self.backend.unechoed.turns > 0 {
            self.backend.unechoed.turns -= 1;
            return false;
        }
        let mut turn = Turn::live();
        for heard in self.backend.heard.drain(..) {
            turn.live.talk(heard);
        }
        self.entries.push(Entry::Agent(turn));
        true
    }

    pub(crate) fn running_live(&mut self) -> Option<&mut Live> {
        self.entries
            .iter_mut()
            .rev()
            .filter_map(Entry::turn_mut)
            .map(|turn| &mut *turn.live)
            .find(|live| live.end.is_none())
    }

    pub(crate) fn live_step(&self, folder: &Path) -> Option<LiveStep> {
        self.turns().next_back()?.live_step(folder)
    }

    pub(crate) fn doing(&self) -> Option<SharedString> {
        let turn = self.turns().next_back()?;
        (turn.status() == Status::Working).then(|| turn.doing(self.workspace.working_folder()))
    }

    pub(crate) fn last_prompt(&self) -> Option<String> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::You { text, files } => Some(attached::prompt(text, files)),
            Entry::Agent(_) | Entry::TookOver(_) | Entry::FromSideChat(_) => None,
        })
    }

    fn latest_plan(&self) -> Option<(usize, &Proposal, PlanStage)> {
        self.indexed_turns().rev().find_map(|(index, turn)| {
            let (plan, stage) = turn.live.plan()?;
            Some((index, plan, stage))
        })
    }

    pub(crate) fn plan(&self) -> Option<&Proposal> {
        self.latest_plan().map(|(_, plan, _)| plan)
    }

    pub(crate) fn plan_work(&self) -> Option<PlanWork> {
        let (written_in, _, stage) = self.latest_plan()?;
        Some(match (stage, self.is_busy()) {
            (PlanStage::Proposed | PlanStage::Replaced, true) => PlanWork::BeingWritten,
            (PlanStage::Proposed | PlanStage::Replaced, false) => PlanWork::WaitsForYou,
            (PlanStage::Started(_), true) => PlanWork::Building,
            (PlanStage::Started(_), false) if self.every_build_failed(written_in) => {
                PlanWork::BuildFailed
            }
            (PlanStage::Started(_), false) => PlanWork::Started,
        })
    }

    fn every_build_failed(&self, plan_written_in: usize) -> bool {
        let mut builds = self
            .entries
            .iter()
            .skip(plan_written_in + 1)
            .filter_map(Entry::turn)
            .peekable();
        builds.peek().is_some()
            && builds
                .all(|build| matches!(build.live.end, Some(live::End::Failed | live::End::NotSent)))
    }

    fn settle_open_plan(&mut self, stage: PlanStage) {
        for turn in self.entries.iter_mut().filter_map(Entry::turn_mut) {
            turn.live.settle_open_plan(stage);
        }
    }

    pub(crate) fn start_plan_outside_plan_mode(&mut self) {
        if !self.defaults.plan {
            self.settle_open_plan(PlanStage::Started(StartedBy::You));
        }
    }

    pub(crate) fn decisions(&self) -> Vec<Decision> {
        let mut decisions: Vec<Decision> = Vec::new();
        let mut in_plan = 0;
        let mut last_stage = PlanStage::Proposed;
        for entry in &self.entries {
            match entry {
                Entry::Agent(turn) => {
                    for part in &turn.live.parts {
                        match part {
                            Part::Questions {
                                stage:
                                    QuestionStage::Answered(answered)
                                    | QuestionStage::AnsweredInMessage(answered),
                                ..
                            } => decisions.extend(answered.iter().cloned()),
                            Part::Plan { stage, .. } => {
                                if matches!(last_stage, PlanStage::Started(_)) {
                                    decisions.drain(..in_plan);
                                }
                                in_plan = decisions.len();
                                last_stage = *stage;
                            }
                            Part::Said(note) => change_decision(&mut decisions, &note.text),
                            _ => {}
                        }
                    }
                }
                Entry::You { text, .. } => change_decision(&mut decisions, text),
                Entry::TookOver(_) | Entry::FromSideChat(_) => {}
            }
        }
        decisions.truncate(in_plan);
        decisions
    }

    pub(crate) fn asked(&self) -> Option<(Asked, &AnswerSheet)> {
        match (self.open_question(), &self.decision_change) {
            (Some((id, sheet)), _) => Some((Asked::ByAgent(id.clone()), sheet)),
            (None, DecisionChange::Open { decision, sheet }) => Some((
                Asked::AboutDecision(decision.item.question.clone().into()),
                sheet,
            )),
            (None, DecisionChange::Closed) => None,
        }
    }

    pub(crate) fn asked_sheet_mut(&mut self) -> Option<&mut AnswerSheet> {
        if self.open_question().is_some() {
            return self.open_sheet_mut();
        }
        match &mut self.decision_change {
            DecisionChange::Open { sheet, .. } => Some(sheet),
            DecisionChange::Closed => None,
        }
    }

    fn indexed_turns(&self) -> impl DoubleEndedIterator<Item = (usize, &Turn)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| Some((at, entry.turn()?)))
    }

    pub(crate) fn turns(&self) -> impl DoubleEndedIterator<Item = &Turn> {
        self.entries.iter().filter_map(Entry::turn)
    }

    pub(crate) fn last_turn(&mut self) -> Option<&mut Turn> {
        self.entries.iter_mut().rev().find_map(Entry::turn_mut)
    }

    pub(crate) fn status(&self) -> Status {
        self.turns().next_back().map_or(Status::Done, Turn::status)
    }

    pub(crate) fn is_working(&self) -> bool {
        self.status() == Status::Working
    }

    pub(crate) fn needs_you(&self) -> bool {
        if self.kind.is_helper() {
            return self.waiting_approvals().is_some();
        }
        self.status() == Status::Waiting
            || self.open_question().is_some()
            || self.plan_work() == Some(PlanWork::WaitsForYou)
            || self.unopened == Unopened::StoppedWithError
    }

    pub(crate) fn last_reply(&self) -> Option<&str> {
        self.turns().next_back()?.live.last_reply()
    }

    pub(crate) fn last_trouble(&self) -> Option<SharedString> {
        self.turns().next_back()?.live.last_trouble()
    }

    pub(crate) fn waiting_approvals(&self) -> Option<(usize, Vec<&Approval>)> {
        let (entry, turn) = self.indexed_turns().next_back()?;
        let approvals = turn.waiting_approvals();
        (!approvals.is_empty()).then_some((entry, approvals))
    }

    pub(crate) fn waiting_for(&self) -> Option<WaitingFor> {
        let folder = self.workspace.working_folder();
        let turn_waits = self
            .turns()
            .next_back()
            .and_then(|turn| turn.waiting_for(folder));
        let question = || {
            self.open_question()
                .map(|(_, sheet)| WaitingFor::Answer(sheet.headline()))
        };
        turn_waits.or_else(question).or_else(|| {
            (self.plan_work() == Some(PlanWork::WaitsForYou)).then_some(WaitingFor::PlanApproval)
        })
    }

    pub(crate) fn sent_words(&self) -> Vec<SharedString> {
        let mut sent = Vec::new();
        for entry in &self.entries {
            match entry {
                Entry::You { text, .. } => sent.push(text.clone()),
                Entry::Agent(turn) => {
                    sent.extend(turn.live.parts.iter().filter_map(|part| match part {
                        live::Part::Said(note) => Some(note.text.clone()),
                        _ => None,
                    }))
                }
                Entry::TookOver(_) | Entry::FromSideChat(_) => {}
            }
        }
        sent.retain(|text| !text.is_empty());
        sent
    }

    pub(crate) fn open_question(&self) -> Option<(&QuestionId, &AnswerSheet)> {
        self.turns().rev().find_map(Turn::open_question)
    }

    pub(crate) fn replaced_questions(&self) -> impl Iterator<Item = &QuestionId> {
        self.turns().flat_map(|turn| turn.live.replaced_questions())
    }

    pub(crate) fn open_sheet_mut(&mut self) -> Option<&mut AnswerSheet> {
        let id = self.open_question()?.0.clone();
        self.live_asking(&id)?.open_sheet_mut()
    }

    fn live_asking(&mut self, id: &QuestionId) -> Option<&mut Live> {
        self.entries
            .iter_mut()
            .rev()
            .filter_map(Entry::turn_mut)
            .find_map(|turn| {
                turn.live.question_stage_mut(id)?;
                Some(&mut *turn.live)
            })
    }

    pub(crate) fn put_answer_last(&mut self, id: &QuestionId) {
        for turn in self.entries.iter_mut().filter_map(Entry::turn_mut) {
            turn.put_answer_last(id);
        }
    }

    pub(crate) fn question_stage_mut(&mut self, id: &QuestionId) -> Option<&mut QuestionStage> {
        self.entries
            .iter_mut()
            .rev()
            .filter_map(Entry::turn_mut)
            .find_map(|turn| turn.live.question_stage_mut(id))
    }

    pub(crate) fn known_effort(&self) -> Option<Effort> {
        let is_read = self.backend.history != History::Unread;
        let has_levels = !self.defaults.model.efforts.is_empty();
        (is_read && has_levels).then(|| self.defaults.effort())
    }

    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.status(), Status::Working | Status::Waiting)
    }

    pub(crate) fn expects_news(&self) -> bool {
        let goes_on_by_itself = matches!(
            self.backend.allowance,
            Allowance::UsedUp {
                goes_on: GoesOn::ByItself,
                ..
            }
        );
        self.is_busy()
            || goes_on_by_itself
            || self.waiting_for().is_some()
            || self.backend.start != Start::Over
            || self.backend.compacting != CompactAsk::NotAsked
            || !self.reply_mode.queued().is_empty()
            || self.tests.running().is_some()
            || self.helpers.any_at_work()
    }

    pub(crate) fn can_go_again(&self) -> bool {
        self.backend.start == Start::Over
    }

    pub(crate) fn can_start_turn(&self) -> bool {
        !self.is_busy()
            && self.backend.history != History::Unread
            && self.backend.compacting == CompactAsk::NotAsked
            && !self.backend.start.is_being_stopped()
    }
}

fn words_in(input: &[MessageInput]) -> String {
    input
        .iter()
        .filter_map(|part| match part {
            MessageInput::Text { text } => Some(text.as_str()),
            MessageInput::Image { .. } | MessageInput::File { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn written_by_you<'a>(input: &'a [MessageInput], origin: &MessageOrigin) -> &'a [MessageInput] {
    let sent = match origin {
        MessageOrigin::SideChat { .. } | MessageOrigin::Handoff { .. } => {
            input.get(1..).unwrap_or_default()
        }
        _ => input,
    };
    match sent {
        [MessageInput::Text { text }, yours @ ..]
            if !yours.is_empty() && text.as_str().starts_with(TEST_NEWS) =>
        {
            yours
        }
        _ => sent,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    ByAgent(QuestionId),
    AboutDecision(SharedString),
}

fn change_decision(decisions: &mut [Decision], message: &str) {
    let Some((question, answer)) = plan::changed_decision(message) else {
        return;
    };
    for decision in decisions {
        if decision.item.question == question {
            decision.answer = DecidedAnswer::Given(answer.to_owned().into());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Home,
    Thread(ThreadId),
    Settings,
    PullRequests,
    PullRequest(PullPageId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PullPageId(pub(crate) usize);

#[derive(Debug)]
pub(crate) struct Tab {
    history: Vec<Place>,
    at: usize,
}

impl Tab {
    pub(crate) fn new(place: Place) -> Self {
        Self {
            history: vec![place],
            at: 0,
        }
    }

    pub(crate) fn place(&self) -> Place {
        self.history[self.at]
    }

    pub(crate) fn go(&mut self, place: Place) {
        if self.place() == place {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(place);
        self.at += 1;
    }

    pub(crate) fn replace(&mut self, place: Place) {
        self.history[self.at] = place;
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.at + 1 < self.history.len()
    }

    pub(crate) fn back(&mut self) {
        if self.can_go_back() {
            self.at -= 1;
        }
    }

    pub(crate) fn forward(&mut self) {
        if self.can_go_forward() {
            self.at += 1;
        }
    }

    pub(crate) fn forget(&mut self, id: ThreadId) {
        let mut kept: Vec<Place> = Vec::new();
        let mut at = 0;
        for (index, &place) in self.history.iter().enumerate() {
            let repeated = kept.last() == Some(&place);
            if place != Place::Thread(id) && !repeated {
                kept.push(place);
            }
            if index <= self.at && !kept.is_empty() {
                at = kept.len() - 1;
            }
        }
        if kept.is_empty() {
            kept.push(Place::Home);
        }
        self.history = kept;
        self.at = at;
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{
        AgentItem, MessageOrigin, RequiredText, Seq, Timestamp, TurnChanges, TurnOutcome,
    };

    use super::*;

    fn event(body: ThreadEventBody) -> Followed {
        Followed::Event(ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            seq: Seq::new(1),
            at: Timestamp::now().expect("the clock reads"),
            event: body,
        })
    }

    fn queued(text: &str) -> Followed {
        event(ThreadEventBody::MessageQueued {
            message_id: MessageId::new(format!("m-{text}")),
            input: vec![MessageInput::Text {
                text: RequiredText::new(text).expect("not blank"),
            }],
            origin: MessageOrigin::User,
        })
    }

    fn started() -> Followed {
        event(ThreadEventBody::TurnStarted {
            turn_id: TurnId::new("turn".into()),
            origin: TurnOrigin::Messages,
        })
    }

    fn said(text: &str) -> Followed {
        said_in("turn", text)
    }

    fn said_in(turn: &str, text: &str) -> Followed {
        event(ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new(turn.into()),
            item: AgentItem::Message {
                id: format!("i-{text}"),
                text: text.into(),
            },
            reason: None,
        })
    }

    fn completed() -> Followed {
        event(ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges::default(),
            context: None,
            thought_ms: 0,
        })
    }

    fn transcript(thread: &Thread) -> Vec<String> {
        thread
            .entries
            .iter()
            .map(|entry| match entry {
                Entry::You { text, .. } => format!("you: {text}"),
                Entry::Agent(turn) => format!("agent: {}", turn.text()),
                Entry::TookOver(takeover) => takeover.headline().to_string(),
                Entry::FromSideChat(text) => format!("side chat: {text}"),
            })
            .collect()
    }

    #[test]
    fn a_saved_thread_is_rebuilt_from_its_history_turn_by_turn() {
        let mut thread = Thread::new(0, "Saved".into(), Model::default());
        for followed in [
            queued("first"),
            started(),
            said("one"),
            completed(),
            queued("second"),
            started(),
            said("two"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            ["you: first", "agent: one", "you: second", "agent: two"]
        );
        assert!(thread.is_working(), "the last turn has not finished");
    }

    fn accepted(text: &str, turn: &str) -> Followed {
        event(ThreadEventBody::MessageStatusChanged {
            message_id: MessageId::new(format!("m-{text}")),
            status: MessageStatus::Accepted {
                turn_id: TurnId::new(turn.into()),
            },
        })
    }

    fn parts(thread: &Thread, entry: usize) -> Vec<String> {
        let Entry::Agent(turn) = &thread.entries[entry] else {
            panic!("the agent's turn");
        };
        turn.live
            .parts
            .iter()
            .map(|part| match part {
                Part::Said(note) => format!("you: {}", note.text),
                Part::Reply { text, .. } => text.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_message_sent_into_a_running_turn_stays_where_it_was_sent() {
        let mut thread = Thread::new(0, "Steered".into(), Model::default());
        for followed in [
            queued("first"),
            started(),
            accepted("first", "turn"),
            said("one"),
            queued("a note"),
            queued("another"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            ["you: first", "agent: one", "you: a note", "you: another"]
        );
        for followed in [
            said("two"),
            accepted("a note", "turn"),
            accepted("another", "turn"),
            said("three"),
            completed(),
        ] {
            thread.follow(followed);
        }
        assert_eq!(thread.entries.len(), 2);
        assert_eq!(
            parts(&thread, 1),
            ["one", "you: a note", "you: another", "two", "three"]
        );
    }

    #[test]
    fn a_message_the_next_turn_reads_stays_above_that_turn() {
        let mut thread = Thread::new(0, "Queued".into(), Model::default());
        for followed in [
            queued("first"),
            started(),
            said("one"),
            queued("second"),
            completed(),
            event(ThreadEventBody::TurnStarted {
                turn_id: TurnId::new("turn-2".into()),
                origin: TurnOrigin::Messages,
            }),
            accepted("second", "turn-2"),
            said_in("turn-2", "two"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            ["you: first", "agent: one", "you: second", "agent: two"]
        );
    }

    #[test]
    fn a_message_sent_from_this_window_is_not_shown_twice_when_the_engine_echoes_it() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::You {
            text: "hello".into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        for followed in [queued("hello"), started(), said("hi"), completed()] {
            thread.follow(followed);
        }
        assert_eq!(transcript(&thread), ["you: hello", "agent: hi"]);
        thread.follow(queued("from another device"));
        assert_eq!(
            transcript(&thread).last().map(String::as_str),
            Some("you: from another device")
        );
    }

    fn handed_off() -> Followed {
        event(ThreadEventBody::HandedOff {
            from: kratos_protocol::Provider::Claude,
            to: kratos_protocol::Provider::Codex,
            from_model: RequiredText::new("opus"),
            to_model: RequiredText::new("gpt-6-luna"),
        })
    }

    fn summary_and(asked: &[&str]) -> Followed {
        event(ThreadEventBody::MessageQueued {
            message_id: MessageId::new("summary".into()),
            input: std::iter::once(&"The user's task, word for word:\nFix it.\n\nRead the full history with the read_thread tool")
                .chain(asked)
                .map(|text| MessageInput::Text {
                    text: RequiredText::new(text).expect("not blank"),
                })
                .collect(),
            origin: MessageOrigin::Handoff {
                from: kratos_protocol::Provider::Claude,
            },
        })
    }

    #[test]
    fn a_reopened_thread_shows_who_took_over_and_never_the_summary_as_your_words() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        for followed in [
            queued("fix it"),
            started(),
            said("fixed"),
            completed(),
            handed_off(),
            summary_and(&["check it"]),
            started(),
            said("checked"),
            completed(),
            handed_off(),
            summary_and(&[]),
            started(),
            said("going on"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            [
                "you: fix it",
                "agent: fixed",
                "GPT-6-Luna took over from Opus 5.6",
                "you: check it",
                "agent: checked",
                "GPT-6-Luna took over from Opus 5.6",
                "agent: going on",
            ]
        );
    }

    #[test]
    fn a_thread_you_left_still_marks_the_same_entry_as_new_after_a_takeover() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        for followed in [queued("fix it"), started(), said("fixed"), completed()] {
            thread.follow(followed);
        }
        thread.arrive();
        thread.entries.push(Entry::You {
            text: "check it".into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        thread.leave();
        thread.follow(handed_off());
        thread.follow(summary_and(&["check it"]));
        assert_eq!(thread.entries.len(), 5, "your message is there once");
        assert!(matches!(thread.entries[2], Entry::TookOver(_)));
        thread.arrive();
        assert_eq!(thread.first_unseen(), None, "you saw it all being sent");
    }

    #[test]
    fn only_the_hidden_context_of_a_side_chat_is_left_out_of_what_you_wrote() {
        let text = |text: &str| MessageInput::Text {
            text: RequiredText::new(text).expect("not blank"),
        };
        let file = MessageInput::File {
            path: RequiredText::new("C:/notes/api.md").expect("not blank"),
        };
        let aside = MessageOrigin::SideChat {
            parent: kratos_protocol::ThreadId::new("t".into()),
        };
        for hidden in ["[Mori side chat forked from thread t.]", "A packet."] {
            let input = [text(hidden), text("Why?"), file.clone()];
            assert_eq!(written_by_you(&input, &aside), &input[1..]);
        }
        let brought_back = MessageOrigin::FromSideChat {
            side_chat: kratos_protocol::ThreadId::new("side".into()),
        };
        let input = [text("Question: Why?")];
        assert_eq!(written_by_you(&input, &brought_back), &input);
    }

    #[test]
    fn a_side_chat_brought_back_mid_turn_waits_as_a_card_before_its_own_turn() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        let brought_back = event(ThreadEventBody::MessageQueued {
            message_id: MessageId::new("brought".into()),
            input: vec![MessageInput::Text {
                text: RequiredText::new("Question: Why?").expect("not blank"),
            }],
            origin: MessageOrigin::FromSideChat {
                side_chat: kratos_protocol::ThreadId::new("side".into()),
            },
        });
        for followed in [
            queued("fix it"),
            started(),
            brought_back,
            said("fixed"),
            completed(),
            started(),
            said("noted"),
        ] {
            thread.follow(followed);
        }
        assert_eq!(
            transcript(&thread),
            [
                "you: fix it",
                "agent: fixed",
                "side chat: Question: Why?",
                "agent: noted",
            ]
        );
    }

    #[test]
    fn a_failed_send_ends_the_waiting_turn_and_forgets_the_echo() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        thread.send_failed(live::Trouble::not_sent("engine gone"));
        assert!(!thread.is_working());
        assert_eq!(thread.backend, ThreadBackend::default());
    }

    #[test]
    fn running_live_returns_the_latest_unfinished_live_turn() {
        let mut thread = Thread::new(0, "Live".into(), Model::default());
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.entries.push(Entry::Agent(Turn::live()));
        thread
            .running_live()
            .unwrap()
            .parts
            .push(live::Part::Trouble(live::Trouble::new("Second", "")));
        let first_has_parts = match &thread.entries[0] {
            Entry::Agent(turn) => !turn.live.parts.is_empty(),
            _ => false,
        };
        assert!(!first_has_parts);
    }

    #[test]
    fn back_and_forward_walk_the_history_and_going_somewhere_new_drops_what_was_ahead() {
        let mut tab = Tab::new(Place::Home);
        tab.go(Place::Thread(1));
        tab.go(Place::Thread(2));
        tab.back();
        assert_eq!(tab.place(), Place::Thread(1));
        assert!(tab.can_go_forward());
        tab.go(Place::Settings);
        assert!(!tab.can_go_forward(), "the thread that was ahead is gone");
        tab.back();
        tab.back();
        assert_eq!(tab.place(), Place::Home);
        assert!(!tab.can_go_back());
    }

    #[test]
    fn a_deleted_thread_leaves_every_history_it_was_in() {
        let mut tab = Tab::new(Place::Home);
        tab.go(Place::Thread(1));
        tab.go(Place::Thread(2));
        tab.forget(2);
        assert_eq!(tab.place(), Place::Thread(1));
        assert!(!tab.can_go_forward());

        let mut only = Tab::new(Place::Thread(3));
        only.forget(3);
        assert_eq!(only.place(), Place::Home);

        let mut behind = Tab::new(Place::Thread(4));
        behind.go(Place::Home);
        behind.forget(4);
        assert_eq!(behind.place(), Place::Home);
        assert!(!behind.can_go_back());
    }

    #[test]
    fn a_thread_busy_with_a_command_to_allow_needs_you() {
        let mut working = Thread::new(0, "Working".into(), Model::default());
        working.entries.push(Entry::Agent(Turn::live()));
        assert!(working.is_working());
        assert!(working.is_busy());

        let mut waiting = Thread::new(1, "Waiting".into(), Model::default());
        let mut turn = Turn::live();
        turn.live.parts.push(live::Part::Ask {
            approval: crate::approval_box::sample_command("git push"),
            decided: None,
        });
        waiting.entries.push(Entry::Agent(turn));
        assert!(waiting.needs_you());
        assert!(waiting.is_busy());

        let mut done = Thread::new(2, "Done".into(), Model::default());
        let mut finished = Turn::live();
        finished.live.end = Some(crate::live::End::Done);
        done.entries.push(Entry::Agent(finished));
        assert!(!done.is_busy());
    }
}
