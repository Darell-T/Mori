use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, SystemTime},
};

use gpui::SharedString;
use kratos_protocol::{
    AdviceWeight, AgentItem, Helper as StartedHelper, HelperEnd, HelperId, HelperMessageDirection,
    MessageOrigin, RequiredText, ThreadEvent, ThreadEventBody,
};

use crate::{
    agent::Turn,
    engine,
    helper_tiles::{Telemetry, Tile, Waits},
    live::{End, Lines, Part, WorkClock},
    provider::{Model, ModelIcon, Provider},
    trouble::Trouble,
};

const QUIET_AFTER: Duration = Duration::from_secs(3 * 60);
const MAIN_AGENT: &str = "Main agent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalkKind {
    Asked,
    Told,
    Replied,
    Wondered,
    Finished,
    Failed,
    Heard,
    Advised(AdviceWeight),
}

impl TalkKind {
    pub(crate) fn is_a_bubble(self) -> bool {
        matches!(self, Self::Heard | Self::Advised(_))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub(crate) edited: Lines,
    pub(crate) took: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Talk {
    pub(crate) helper: HelperId,
    pub(crate) name: SharedString,
    pub(crate) agent: Provider,
    pub(crate) model: Option<Model>,
    pub(crate) kind: TalkKind,
    pub(crate) text: SharedString,
    pub(crate) receipt: Receipt,
}

impl Talk {
    pub(crate) fn from_main_agent(
        (agent, model): (Provider, Option<Model>),
        text: SharedString,
    ) -> Self {
        Self {
            helper: HelperId::new(String::new()),
            name: MAIN_AGENT.into(),
            agent,
            model,
            kind: TalkKind::Heard,
            text,
            receipt: Receipt::default(),
        }
    }

    pub(crate) fn icon(&self) -> ModelIcon {
        self.agent.icon_running(self.model)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    Working,
    Done,
    Failed { why: SharedString },
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Condition {
    Failed,
    NeedsApproval,
    HasQuestion,
    WaitsForFixes,
    Quiet { minutes: u64 },
    Working,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    AboveMessageBox,
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Launcher {
    MainAgent,
    Helper(HelperId),
}

pub(crate) struct Helper {
    id: HelperId,
    name: SharedString,
    agent: Provider,
    launcher: Launcher,
    model: Option<RequiredText>,
    run: Run,
    clock: WorkClock,
    heard_at: SystemTime,
    newest_step: String,
    place: Place,
    parts_before_this_run: usize,
    pub(crate) turn: Turn,
}

pub(crate) enum News {
    NotAboutHelpers,
    Changed,
    Talked(Talk),
    Finished(HelperId, Receipt),
}

#[derive(Default)]
pub(crate) struct Helpers {
    list: Vec<Helper>,
    agent: Option<Provider>,
    own_agents: HashMap<HelperId, Provider>,
}

impl Helper {
    fn started(helper: StartedHelper, agent: Provider, at: SystemTime) -> Self {
        Self {
            id: helper.id,
            name: helper.name.as_str().to_owned().into(),
            agent,
            launcher: helper
                .launched_by
                .map_or(Launcher::MainAgent, Launcher::Helper),
            model: None,
            run: Run::Working,
            clock: WorkClock::default(),
            heard_at: at,
            newest_step: String::new(),
            place: Place::Left,
            parts_before_this_run: 0,
            turn: Turn::of_a_helper(),
        }
    }

    fn begin(&mut self, at: SystemTime) {
        self.run = Run::Working;
        self.clock.start_or_go_on(at);
        self.newest_step.clear();
        self.place = Place::AboveMessageBox;
        self.turn.live.end = None;
        self.parts_before_this_run = self.turn.live.parts.len();
    }

    fn end(&mut self, end: HelperEnd, at: SystemTime) {
        self.clock.pause(at);
        self.run = match end {
            HelperEnd::Done => {
                self.turn.live.end = Some(End::Done);
                Run::Done
            }
            HelperEnd::Stopped => {
                self.turn.live.end = Some(End::Stopped);
                Run::Stopped
            }
            HelperEnd::Failed { why } => {
                let trouble = Trouble::of_the_agent(why);
                let why = trouble.reason();
                self.turn.live.fail(trouble);
                Run::Failed { why }
            }
        };
    }

    fn step(&mut self, item: AgentItem, reason: Option<String>, at: SystemTime) {
        if let Some(id) = self.turn.live.step(item, reason, at) {
            self.newest_step = id;
        }
    }

    fn talk(&self, kind: TalkKind, text: SharedString) -> Talk {
        Talk {
            helper: self.id.clone(),
            name: self.name.clone(),
            agent: self.agent,
            model: self.model(),
            kind,
            text,
            receipt: match kind {
                TalkKind::Finished | TalkKind::Failed => self.receipt(),
                TalkKind::Asked
                | TalkKind::Told
                | TalkKind::Replied
                | TalkKind::Wondered
                | TalkKind::Heard
                | TalkKind::Advised(_) => Receipt::default(),
            },
        }
    }

    fn receipt(&self) -> Receipt {
        Receipt {
            edited: self.turn.lines_changed().unwrap_or_default(),
            took: self.clock.so_far(self.heard_at),
        }
    }

    fn message(
        &mut self,
        direction: HelperMessageDirection,
        text: String,
        launcher: Option<Talk>,
    ) -> Talk {
        let count = self.turn.live.parts.len();
        match direction {
            HelperMessageDirection::ToHelper => {
                let kind = if count == 0 {
                    TalkKind::Asked
                } else {
                    TalkKind::Told
                };
                let text = SharedString::from(text);
                let main_agent = || Talk::from_main_agent((self.agent, None), text.clone());
                let heard = Talk {
                    helper: self.id.clone(),
                    text: text.clone(),
                    ..launcher.unwrap_or_else(main_agent)
                };
                self.turn.live.parts.push(Part::Talk(heard));
                self.talk(kind, text)
            }
            HelperMessageDirection::FromHelper => {
                self.turn.live.parts.push(Part::Reply {
                    id: format!("helper-reply-{count}"),
                    text: text.clone(),
                });
                let kind = if self.run == Run::Done {
                    TalkKind::Finished
                } else {
                    TalkKind::Replied
                };
                self.talk(kind, text.into())
            }
        }
    }

    pub(crate) fn model(&self) -> Option<Model> {
        let model = self.model.as_ref()?;
        Some(self.agent.model_known_as(model.as_str()))
    }

    pub(crate) fn runs_on(&self) -> (Provider, Option<Model>) {
        (self.agent, self.model())
    }

    pub(crate) fn icon(&self) -> ModelIcon {
        self.agent.icon_running(self.model())
    }

    fn answer(&self) -> Option<&str> {
        let parts = self.turn.live.parts.iter();
        parts
            .skip(self.parts_before_this_run)
            .rev()
            .find_map(|part| match part {
                Part::Reply { text, .. } => Some(text.as_str()),
                _ => None,
            })
    }

    fn is_working(&self) -> bool {
        self.run == Run::Working
    }

    pub(crate) fn tile(&self, folder: &Path) -> Tile {
        let words = self.turn.step_words(&self.newest_step, folder);
        let found = self.answer().map(first_line);
        Tile {
            id: self.id.clone(),
            name: self.name.clone(),
            agent: self.agent,
            model: self.model(),
            run: self.run.clone(),
            clock: self.clock,
            heard_at: self.heard_at,
            words,
            found: found.unwrap_or_default(),
            edited: self.turn.lines_changed(),
            waits: Waits::Nothing,
            advisor: None,
            telemetry: Telemetry {
                steps: self.turn.live.steps_done(),
                ..Telemetry::default()
            },
        }
    }
}

impl Helpers {
    pub(crate) fn follow(&mut self, event: &ThreadEvent, in_charge: Provider) -> News {
        let at = event.at.instant();
        match &event.event {
            ThreadEventBody::HelperStarted { helper } => {
                self.started(helper.clone(), in_charge, at)
            }
            ThreadEventBody::HelperModelKnown { helper_id, model } => {
                self.with(helper_id, at, |helper| {
                    helper.model = Some(model.clone());
                });
                self.show_model_of(helper_id);
                News::Changed
            }
            ThreadEventBody::HelperMessaged {
                helper_id,
                direction,
                text,
            } => self.messaged(helper_id, *direction, text.text.clone(), at),
            ThreadEventBody::HelperStep {
                helper_id,
                item,
                reason,
            } => self.with(helper_id, at, |helper| {
                helper.step(item.clone(), reason.clone(), at);
            }),
            ThreadEventBody::HelperEnded { helper_id, end } => self.ended(helper_id, end, at),
            ThreadEventBody::HandedOff { from, to, .. } => {
                self.handed_off(engine::subscription_of(*from), engine::subscription_of(*to));
                News::NotAboutHelpers
            }
            ThreadEventBody::MessageQueued {
                origin: MessageOrigin::HelperReport { .. },
                ..
            } => News::NotAboutHelpers,
            ThreadEventBody::MessageQueued { .. } => {
                self.clear_finished();
                News::NotAboutHelpers
            }
            _ => News::NotAboutHelpers,
        }
    }

    fn show_model_of(&mut self, id: &HelperId) {
        let Some(runs_on) = self.get(id).map(Helper::runs_on) else {
            return;
        };
        for helper in &mut self.list {
            helper.turn.live.helper_runs_on(id, runs_on);
        }
    }

    pub(crate) fn runs_on(&mut self, id: &HelperId, agent: Provider) {
        self.own_agents.insert(id.clone(), agent);
        if let Some(helper) = self.get_mut(id) {
            helper.agent = agent;
        }
    }

    pub(crate) fn own_agent(&self, id: &HelperId) -> Option<Provider> {
        self.own_agents.get(id).copied()
    }

    pub(crate) fn moved_to(&mut self, id: &HelperId, agent: Provider, model: Option<RequiredText>) {
        self.own_agents.insert(id.clone(), agent);
        if let Some(helper) = self.get_mut(id).filter(|helper| helper.agent != agent) {
            helper.agent = agent;
            helper.model = model;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(crate) fn any_at_work(&self) -> bool {
        self.list.iter().any(Helper::is_working)
    }

    pub(crate) fn is_at_work(&self, id: &HelperId) -> bool {
        self.get(id).is_some_and(Helper::is_working)
    }

    pub(crate) fn reported(&self, id: &HelperId, words: &str) -> Option<Talk> {
        let helper = self.get(id)?;
        match &helper.run {
            Run::Working => Some(helper.talk(TalkKind::Wondered, words.to_owned().into())),
            Run::Failed { why } => Some(helper.talk(TalkKind::Failed, why.clone())),
            Run::Done if helper.answer().is_none() => {
                Some(helper.talk(TalkKind::Finished, SharedString::default()))
            }
            Run::Done | Run::Stopped => None,
        }
    }

    pub(crate) fn get(&self, id: &HelperId) -> Option<&Helper> {
        self.list.iter().find(|helper| helper.id == *id)
    }

    pub(crate) fn get_mut(&mut self, id: &HelperId) -> Option<&mut Helper> {
        self.list.iter_mut().find(|helper| helper.id == *id)
    }

    pub(crate) fn all(&self, folder: &Path) -> Vec<Tile> {
        self.list.iter().map(|helper| helper.tile(folder)).collect()
    }

    pub(crate) fn above_message_box(&self, folder: &Path) -> Vec<Tile> {
        let is_any_working = self.is_any_working();
        self.list
            .iter()
            .filter(|helper| helper.place == Place::AboveMessageBox)
            .filter(|helper| is_any_working || matches!(helper.run, Run::Failed { .. }))
            .map(|helper| helper.tile(folder))
            .collect()
    }

    fn is_any_working(&self) -> bool {
        self.list.iter().any(Helper::is_working)
    }

    fn clear_finished(&mut self) {
        if !self.is_any_working() {
            for helper in &mut self.list {
                helper.place = Place::Left;
            }
        }
    }

    fn handed_off(&mut self, from: Provider, to: Provider) {
        if self.agent.is_none() {
            for helper in &mut self.list {
                if !self.own_agents.contains_key(&helper.id) {
                    helper.agent = from;
                }
            }
        }
        self.agent = Some(to);
    }

    fn with(&mut self, id: &HelperId, at: SystemTime, change: impl FnOnce(&mut Helper)) -> News {
        let Some(helper) = self.get_mut(id) else {
            return News::Changed;
        };
        helper.heard_at = at;
        change(helper);
        News::Changed
    }

    fn ended(&mut self, id: &HelperId, end: &HelperEnd, at: SystemTime) -> News {
        let news = self.with(id, at, |helper| helper.end(end.clone(), at));
        let finished = self
            .get(id)
            .filter(|helper| helper.run == Run::Done && helper.answer().is_some())
            .map(|helper| (helper.launcher.clone(), helper.receipt()));
        match finished {
            None => news,
            Some((Launcher::MainAgent, receipt)) => News::Finished(id.clone(), receipt),
            Some((Launcher::Helper(launcher), receipt)) => {
                if let Some(launcher) = self.get_mut(&launcher) {
                    launcher.turn.live.helper_finished(id, receipt);
                }
                news
            }
        }
    }

    fn started(&mut self, started: StartedHelper, in_charge: Provider, at: SystemTime) -> News {
        self.clear_finished();
        if self.get(&started.id).is_some() {
            return self.with(&started.id, at, |helper| helper.begin(at));
        }
        let agent = self
            .own_agents
            .get(&started.id)
            .copied()
            .or(self.agent)
            .unwrap_or(in_charge);
        let mut helper = Helper::started(started, agent, at);
        helper.begin(at);
        let asked = helper.talk(TalkKind::Asked, SharedString::default());
        let launcher = helper.launcher.clone();
        self.list.push(helper);
        self.said_to(&launcher, asked)
    }

    fn messaged(
        &mut self,
        id: &HelperId,
        direction: HelperMessageDirection,
        text: String,
        at: SystemTime,
    ) -> News {
        let Some(launcher) = self.get(id).map(|helper| helper.launcher.clone()) else {
            return News::Changed;
        };
        let from = match &launcher {
            Launcher::MainAgent => None,
            Launcher::Helper(id) => self.get(id),
        };
        let from = from.map(|helper| helper.talk(TalkKind::Heard, SharedString::default()));
        let Some(helper) = self.get_mut(id) else {
            return News::Changed;
        };
        helper.heard_at = at;
        let talk = helper.message(direction, text, from);
        self.said_to(&launcher, talk)
    }

    fn said_to(&mut self, launcher: &Launcher, talk: Talk) -> News {
        let launcher = match launcher {
            Launcher::MainAgent => None,
            Launcher::Helper(id) => self.get_mut(id),
        };
        match launcher {
            Some(launcher) => {
                launcher.turn.live.talk(talk);
                News::Changed
            }
            None => News::Talked(talk),
        }
    }
}

impl Condition {
    pub(crate) fn is_running(self) -> bool {
        match self {
            Self::NeedsApproval | Self::HasQuestion | Self::Quiet { .. } | Self::Working => true,
            Self::Failed | Self::Done | Self::Stopped | Self::WaitsForFixes => false,
        }
    }

    pub(crate) fn needs_you(self) -> bool {
        matches!(self, Self::NeedsApproval | Self::HasQuestion)
    }
}

impl Tile {
    pub(crate) fn condition(&self, now: SystemTime) -> Condition {
        if matches!(self.waits, Waits::Fixes { .. }) {
            return Condition::WaitsForFixes;
        }
        match self.run {
            Run::Failed { .. } => Condition::Failed,
            Run::Done => Condition::Done,
            Run::Stopped => Condition::Stopped,
            Run::Working => self.condition_at_work(now),
        }
    }

    fn condition_at_work(&self, now: SystemTime) -> Condition {
        if self.waits.needs_approval() {
            return Condition::NeedsApproval;
        }
        if self.waits == Waits::Answer {
            return Condition::HasQuestion;
        }
        let quiet = now.duration_since(self.heard_at).unwrap_or_default();
        if quiet < QUIET_AFTER {
            Condition::Working
        } else {
            Condition::Quiet {
                minutes: quiet.as_secs() / 60,
            }
        }
    }
}

pub(crate) fn first_line(text: &str) -> SharedString {
    let line = text
        .lines()
        .map(|line| line.trim_start_matches(['#', '>', '-', '*', ' ']))
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    line.replace("**", "")
        .replace('`', "")
        .trim()
        .to_owned()
        .into()
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{Provider as EngineProvider, Seq, ThreadId, Timestamp};

    use super::*;

    fn hear(helpers: &mut Helpers, event: ThreadEventBody) {
        let event = ThreadEvent {
            thread_id: ThreadId::new("t".into()),
            seq: Seq::new(1),
            at: Timestamp::now().expect("the clock reads"),
            event,
        };
        helpers.follow(&event, Provider::OpenAi);
    }

    fn started(name: &str) -> ThreadEventBody {
        ThreadEventBody::HelperStarted {
            helper: StartedHelper {
                id: HelperId::new(name.into()),
                name: RequiredText::new(name).expect("a name"),
                launched_by: None,
            },
        }
    }

    #[test]
    fn a_helper_without_news_for_three_minutes_is_quiet_but_still_works() {
        let mut helpers = Helpers::default();
        hear(&mut helpers, started("Widths"));
        let tile = &helpers.all(Path::new(""))[0];
        let after = |seconds| tile.condition(tile.heard_at + Duration::from_secs(seconds));
        assert_eq!(after(179), Condition::Working);
        assert_eq!(after(180), Condition::Quiet { minutes: 3 });
        assert_eq!(after(330), Condition::Quiet { minutes: 5 });
    }

    #[test]
    fn a_helper_that_failed_says_why_in_short() {
        let mut helpers = Helpers::default();
        hear(&mut helpers, started("Widths"));
        hear(
            &mut helpers,
            ThreadEventBody::HelperEnded {
                helper_id: HelperId::new("Widths".into()),
                end: HelperEnd::Failed {
                    why: "The disk is full".into(),
                },
            },
        );
        let why = "The disk is full".into();
        assert_eq!(helpers.all(Path::new(""))[0].run, Run::Failed { why });
    }

    #[test]
    fn helpers_keep_the_icon_of_the_agent_that_ran_them() {
        let mut helpers = Helpers::default();
        hear(&mut helpers, started("Before"));
        hear(
            &mut helpers,
            ThreadEventBody::HandedOff {
                from: EngineProvider::Claude,
                to: EngineProvider::Codex,
                from_model: None,
                to_model: None,
            },
        );
        hear(&mut helpers, started("After"));
        let agents: Vec<_> = helpers.list.iter().map(|helper| helper.agent).collect();
        assert_eq!(agents, [Provider::Claude, Provider::OpenAi]);
    }

    #[test]
    fn a_model_shows_the_name_people_know() {
        for (raw, shown) in [
            ("claude-opus-5-5-20261101", "Opus 5.5"),
            ("claude-haiku-4-5", "Haiku 4.5"),
            ("claude-next", "claude-next"),
            ("some-model", "some-model"),
        ] {
            assert_eq!(Provider::Claude.model_known_as(raw).name, shown);
        }
    }

    #[test]
    fn the_first_words_of_a_message_are_plain() {
        assert_eq!(
            first_line("\n## **Found** `6` widths\nMore"),
            "Found 6 widths"
        );
    }
}
