use std::collections::HashMap;

use kratos_claude_client::{
    Assistant, Background, EndedTask, HelperStarted, HookCallback, TaskStatus, TaskUpdated,
};
use kratos_protocol::{
    AgentItem, Helper, HelperEnd, HelperId, HelperMessageDirection, RequiredText, ThreadEventBody,
    ThreadId,
};
use serde_json::Value;

use super::actor::Actor;
use super::threads::ThreadState;
use super::wire;
use crate::providers::helper_news::{HelperNews, message, record_all};

const HAND_BACK: &str = "SubagentHandback";
const UNNAMED: &str = "Helper";
const NO_REASON: &str = "Claude gave no reason";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Foreground,
    Background,
    Over,
}

impl Run {
    fn started(is_backgrounded: bool) -> Run {
        if is_backgrounded {
            Run::Background
        } else {
            Run::Foreground
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    NotYet,
    Said,
    HandedBack,
}

struct KnownHelper {
    run_id: Option<String>,
    run: Run,
    reply: Reply,
}

impl KnownHelper {
    fn is_from_an_earlier_run(&self, run_id: Option<&str>) -> bool {
        self.run_id
            .as_deref()
            .zip(run_id)
            .is_some_and(|(current, reported)| reported < current)
    }
}

pub(super) struct FollowUp {
    helper_id: HelperId,
    text: String,
}

impl FollowUp {
    pub(super) fn into_event(self) -> ThreadEventBody {
        message(self.helper_id, HelperMessageDirection::ToHelper, &self.text)
    }
}

#[derive(Default)]
pub(super) struct Helpers {
    names_by_call: HashMap<String, String>,
    launched: HashMap<String, HelperId>,
    named: HashMap<String, HelperId>,
    models: HashMap<HelperId, RequiredText>,
    known: HashMap<HelperId, KnownHelper>,
}

impl Helpers {
    pub(super) fn any_working(&self) -> bool {
        self.known.values().any(|helper| helper.run != Run::Over)
    }

    fn known_id(&self, agent_id: &str) -> Option<HelperId> {
        let id = HelperId::new(agent_id.to_owned());
        self.known.contains_key(&id).then_some(id)
    }

    fn launched_by(&self, tool_use_id: &str) -> Option<HelperId> {
        self.launched.get(tool_use_id).cloned()
    }

    fn author(&self, assistant: &Assistant) -> Option<HelperId> {
        match (&assistant.agent_id, &assistant.parent_tool_use_id) {
            (Some(agent_id), _) => self.known_id(agent_id),
            (None, Some(tool_use_id)) => self.launched_by(tool_use_id),
            (None, None) => None,
        }
    }

    fn addressed_as(&self, name: &str) -> Option<HelperId> {
        self.known_id(name)
            .or_else(|| self.named.get(name).cloned())
    }

    pub(super) fn follow_ups(&mut self, assistant: &Assistant) -> HashMap<String, FollowUp> {
        let mut follow_ups = HashMap::new();
        for call in assistant.message["content"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(tool_use_id) = call["id"].as_str() else {
                continue;
            };
            let input = &call["input"];
            match call["name"].as_str() {
                Some("Agent" | "Task") => {
                    if let Some(name) = input["name"].as_str() {
                        self.names_by_call
                            .insert(tool_use_id.to_owned(), name.to_owned());
                    }
                }
                Some("SendMessage") => {
                    let addressee = input["to"].as_str().and_then(|to| self.addressed_as(to));
                    if let Some((helper_id, text)) = addressee.zip(input["message"].as_str()) {
                        let text = text.to_owned();
                        follow_ups.insert(tool_use_id.to_owned(), FollowUp { helper_id, text });
                    }
                }
                _ => {}
            }
        }
        follow_ups
    }

    fn learn(&mut self, task: &Background) -> Vec<HelperNews> {
        match task {
            Background::HelperStarted(started) => self.started(started),
            Background::Updated(updated) => self.updated(updated).into_iter().collect(),
            Background::Ended(ended) => self.ended(ended).into_iter().collect(),
            Background::Running(_) => Vec::new(),
        }
    }

    fn started(&mut self, started: &HelperStarted) -> Vec<HelperNews> {
        let id = HelperId::new(started.task_id.clone());
        let run = Run::started(started.is_backgrounded);
        let helper = Helper {
            id: id.clone(),
            name: RequiredText::new(&started.description)
                .unwrap_or_else(|| RequiredText::new(UNNAMED).expect("the name is not blank")),
            launched_by: started
                .parent_task_id
                .as_deref()
                .and_then(|parent| self.known_id(parent)),
        };
        let mut news = vec![HelperNews::Started(helper)];
        if let Some(call) = &started.tool_use_id {
            self.launched.insert(call.clone(), id.clone());
            if let Some(name) = self.names_by_call.remove(call) {
                self.named.insert(name, id.clone());
            }
        }
        if let Some(known) = self.known.get_mut(&id) {
            known.run_id.clone_from(&started.run_id);
            known.run = run;
            known.reply = Reply::NotYet;
            return news;
        }
        if let Some(prompt) = &started.prompt {
            news.push(HelperNews::Event(message(
                id.clone(),
                HelperMessageDirection::ToHelper,
                prompt,
            )));
        }
        self.known.insert(
            id,
            KnownHelper {
                run_id: started.run_id.clone(),
                run,
                reply: Reply::NotYet,
            },
        );
        news
    }

    fn updated(&mut self, updated: &TaskUpdated) -> Option<HelperNews> {
        let id = self.known_id(&updated.task_id)?;
        let known = self.known.get_mut(&id)?;
        if known.is_from_an_earlier_run(updated.run_id.as_deref()) {
            return None;
        }
        if let Some(is_backgrounded) = updated.patch.is_backgrounded
            && known.run != Run::Over
        {
            known.run = Run::started(is_backgrounded);
        }
        let end = end_of(updated.patch.status?, updated.patch.error.as_deref())?;
        self.end(id, end)
    }

    fn ended(&mut self, ended: &EndedTask) -> Option<HelperNews> {
        let id = self.known_id(&ended.task_id)?;
        if self.known[&id].is_from_an_earlier_run(ended.run_id.as_deref()) {
            return None;
        }
        let end = end_of(ended.status, Some(&ended.summary))?;
        self.end(id, end)
    }

    fn end(&mut self, id: HelperId, end: HelperEnd) -> Option<HelperNews> {
        let known = self.known.get_mut(&id)?;
        if known.run == Run::Over {
            return None;
        }
        known.run = Run::Over;
        Some(HelperNews::Ended(id, end))
    }

    fn main_turn_ended(&mut self) -> Vec<HelperNews> {
        self.known
            .iter_mut()
            .filter(|(_, helper)| helper.run == Run::Foreground)
            .map(|(id, helper)| {
                helper.run = Run::Over;
                HelperNews::Ended(id.clone(), HelperEnd::Stopped)
            })
            .collect()
    }

    fn launching_call_finished(&mut self, response: &Value) -> Vec<HelperNews> {
        let helper = response["agentId"]
            .as_str()
            .and_then(|agent_id| self.known_id(agent_id));
        let Some(id) = helper.filter(|_| response["status"] == "completed") else {
            return Vec::new();
        };
        let report = (self.known[&id].reply == Reply::NotYet)
            .then(|| text_of(&response["content"]))
            .and_then(|text| self.replied(&id, &text, Reply::Said));
        report
            .into_iter()
            .chain(self.end(id, HelperEnd::Done))
            .collect()
    }

    fn launching_call_failed(&mut self, tool_use_id: &str, input: &Value) -> Option<HelperNews> {
        let id = self.launched_by(tool_use_id)?;
        let end = if input["is_interrupt"] == true {
            HelperEnd::Stopped
        } else {
            HelperEnd::Failed {
                why: input["error"].as_str().unwrap_or(NO_REASON).to_owned(),
            }
        };
        self.end(id, end)
    }

    fn stopped_talking(&mut self, input: &Value) -> Option<HelperNews> {
        let id = self.known_id(input["agent_id"].as_str()?)?;
        match (self.known[&id].reply, self.known[&id].run) {
            (Reply::HandedBack, _) | (Reply::Said, Run::Over) => return None,
            (Reply::NotYet, _) | (Reply::Said, Run::Foreground | Run::Background) => {}
        }
        self.replied(&id, input["last_assistant_message"].as_str()?, Reply::Said)
    }

    fn replied(&mut self, id: &HelperId, text: &str, reply: Reply) -> Option<HelperNews> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.known.get_mut(id)?.reply = reply;
        Some(HelperNews::Event(message(
            id.clone(),
            HelperMessageDirection::FromHelper,
            text,
        )))
    }

    fn runs_on(&mut self, id: &HelperId, model: &str) -> Option<HelperNews> {
        let model = RequiredText::new(model)?;
        if self.models.get(id) == Some(&model) {
            return None;
        }
        self.models.insert(id.clone(), model.clone());
        Some(HelperNews::Event(ThreadEventBody::HelperModelKnown {
            helper_id: id.clone(),
            model,
        }))
    }

    fn said(&mut self, assistant: &Assistant) -> Vec<HelperNews> {
        let Some(id) = self.author(assistant) else {
            return Vec::new();
        };
        let model = assistant.message["model"]
            .as_str()
            .and_then(|model| self.runs_on(&id, model));
        let steps = wire::assistant_items(assistant)
            .into_iter()
            .filter(|(item, _)| is_a_step(item))
            .map(|(item, reason)| HelperNews::step(id.clone(), item, reason));
        model.into_iter().chain(steps).collect()
    }

    fn used_tool(
        &mut self,
        agent_id: &str,
        input: &Value,
        finished: Option<AgentItem>,
    ) -> Option<HelperNews> {
        let id = self.known_id(agent_id)?;
        if input["tool_name"] == HAND_BACK && input["hook_event_name"] == "PostToolUse" {
            let report = input["tool_input"]["message"].as_str()?;
            return self.replied(&id, report, Reply::HandedBack);
        }
        let reason = wire::step_reason(&input["tool_input"]);
        finished.map(|item| HelperNews::step(id, item, reason))
    }
}

fn end_of(status: TaskStatus, why: Option<&str>) -> Option<HelperEnd> {
    match status {
        TaskStatus::Pending | TaskStatus::Running | TaskStatus::Unrecognized => None,
        TaskStatus::Completed => Some(HelperEnd::Done),
        TaskStatus::Killed => Some(HelperEnd::Stopped),
        TaskStatus::Failed => why.map(|why| HelperEnd::Failed {
            why: why.to_owned(),
        }),
    }
}

fn is_a_step(item: &AgentItem) -> bool {
    match item {
        AgentItem::Message { .. } => false,
        AgentItem::Other { provider_type, .. } => {
            provider_type.strip_prefix("tool_use:") != Some(HAND_BACK)
        }
        _ => true,
    }
}

fn text_of(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

impl Actor {
    fn helpers_mut(&mut self, thread_id: &ThreadId) -> Option<&mut Helpers> {
        let thread = self.threads.get_mut(thread_id)?;
        Some(&mut thread.open_mut()?.helpers)
    }

    async fn record_helper_news(
        &mut self,
        thread_id: &ThreadId,
        learn: impl FnOnce(&mut Helpers) -> Vec<HelperNews>,
    ) {
        let news = self.helpers_mut(thread_id).map(learn).unwrap_or_default();
        if news.is_empty() {
            return;
        }
        let _ = self.write(thread_id, |write| record_all(write, news)).await;
    }

    pub(super) async fn on_helper_task(&mut self, thread_id: &ThreadId, task: &Background) {
        self.record_helper_news(thread_id, |helpers| helpers.learn(task))
            .await;
    }

    pub(super) async fn on_helper_said(&mut self, thread_id: &ThreadId, assistant: &Assistant) {
        self.record_helper_news(thread_id, |helpers| helpers.said(assistant))
            .await;
    }

    pub(super) async fn on_helper_stopped_talking(
        &mut self,
        thread_id: &ThreadId,
        hook: &HookCallback,
    ) {
        self.record_helper_news(thread_id, |helpers| {
            helpers.stopped_talking(&hook.input).into_iter().collect()
        })
        .await;
    }

    pub(super) async fn on_helper_used_tool(
        &mut self,
        thread_id: &ThreadId,
        agent_id: &str,
        input: &Value,
        finished: Option<AgentItem>,
    ) {
        if let Some((turn, item)) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::running_turn_mut)
            .zip(finished.as_ref())
        {
            turn.changes.record(item);
        }
        self.record_helper_news(thread_id, |helpers| {
            helpers
                .used_tool(agent_id, input, finished)
                .into_iter()
                .collect()
        })
        .await;
    }

    pub(super) async fn on_launching_call_ended(
        &mut self,
        thread_id: &ThreadId,
        hook: &HookCallback,
    ) {
        let call = hook.tool_use_id.as_deref().unwrap_or_default();
        self.record_helper_news(thread_id, |helpers| {
            if hook.input["hook_event_name"] == "PostToolUseFailure" {
                let failed = helpers.launching_call_failed(call, &hook.input);
                failed.into_iter().collect()
            } else {
                helpers.launching_call_finished(&hook.input["tool_response"])
            }
        })
        .await;
    }

    pub(super) async fn stop_helpers_of_ended_turn(&mut self, thread_id: &ThreadId) {
        self.record_helper_news(thread_id, Helpers::main_turn_ended)
            .await;
    }

    pub(super) async fn stop_helpers_of_open_session(&mut self, thread_id: &ThreadId) {
        let helpers = self
            .helpers_mut(thread_id)
            .map(std::mem::take)
            .unwrap_or_default();
        self.stop_helpers_of_closed_session(thread_id, &helpers)
            .await;
    }

    pub(super) async fn stop_helpers_of_closed_session(
        &mut self,
        thread_id: &ThreadId,
        helpers: &Helpers,
    ) {
        if helpers.any_working() {
            let _ = self
                .write(thread_id, |write| write.stop_working_helpers())
                .await;
        }
    }
}
