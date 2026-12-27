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
    helper_tiles::{Tile, Waits},
    live::{End, Part, WorkClock},
    provider::Provider,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Talk {
    pub(crate) helper: HelperId,
    pub(crate) name: SharedString,
    pub(crate) agent: Provider,
    pub(crate) kind: TalkKind,
    pub(crate) text: SharedString,
}

impl Talk {
    pub(crate) fn from_main_agent(agent: Provider, text: SharedString) -> Self {
        Self {
            helper: HelperId::new(String::new()),
            name: MAIN_AGENT.into(),
            agent,
            kind: TalkKind::Heard,
            text,
        }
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
            kind,
            text,
        }
    }

    fn message(&mut self, direction: HelperMessageDirection, text: String, from: &str) -> Talk {
        let parts = &mut self.turn.live.parts;
        let count = parts.len();
        match direction {
            HelperMessageDirection::ToHelper => {
                let kind = if count == 0 {
                    TalkKind::Asked
                } else {
                    TalkKind::Told
                };
                let text = SharedString::from(text);
                let heard = Talk {
                    name: from.to_owned().into(),
                    ..self.talk(TalkKind::Heard, text.clone())
                };
                self.turn.live.parts.push(Part::Talk(heard));
                self.talk(kind, text)
            }
            HelperMessageDirection::FromHelper => {
                parts.push(Part::Reply {
                    id: format!("helper-reply-{count}"),
                    text: text.clone(),
                });
                self.talk(TalkKind::Replied, text.into())
            }
        }
    }

    pub(crate) fn model(&self) -> SharedString {
        self.model
            .as_ref()
            .map(|model| shown_model(self.agent, model))
            .unwrap_or_default()
    }

    #[expect(dead_code, reason = "the reviewer line shows its agent next")]
    pub(crate) fn agent(&self) -> Provider {
        self.agent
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
                })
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
            ThreadEventBody::HelperEnded { helper_id, end } => {
                self.with(helper_id, at, |helper| helper.end(end.clone(), at))
            }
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

    pub(crate) fn runs_on(&mut self, id: &HelperId, agent: Provider) {
        self.own_agents.insert(id.clone(), agent);
        if let Some(helper) = self.get_mut(id) {
            helper.agent = agent;
        }
    }

    #[expect(dead_code, reason = "advice shows the agent of its advisor next")]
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
            Launcher::Helper(id) => self.get(id).map(|helper| helper.name.clone()),
        };
        let from = from.unwrap_or_else(|| MAIN_AGENT.into());
        let Some(helper) = self.get_mut(id) else {
            return News::Changed;
        };
        helper.heard_at = at;
        let talk = helper.message(direction, text, &from);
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

pub(crate) fn shown_model(agent: Provider, model: &RequiredText) -> SharedString {
    let raw = model.as_str();
    if let Some(known) = agent.find_model(|known| known.engine_name == Some(raw)) {
        return known.name.into();
    }
    claude_model(raw).unwrap_or_else(|| raw.to_owned()).into()
}

fn claude_model(raw: &str) -> Option<String> {
    const DATE_DIGITS: usize = 8;
    let mut words = raw.strip_prefix("claude-")?.split('-');
    let family = words.next()?;
    let is_version = |word: &&str| {
        !word.is_empty()
            && word.len() < DATE_DIGITS
            && word.bytes().all(|byte| byte.is_ascii_digit())
    };
    let version: Vec<&str> = words.take_while(is_version).collect();
    let (first, rest) = family.split_at_checked(1)?;
    (!version.is_empty()).then(|| format!("{}{rest} {}", first.to_uppercase(), version.join(".")))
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
            let model = RequiredText::new(raw).expect("a model");
            assert_eq!(shown_model(Provider::Claude, &model), shown);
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
