use std::collections::HashMap;

use kratos_codex_client::types;
use kratos_protocol::{
    AgentItem, Helper, HelperEnd, HelperId, HelperMessageDirection, RequiredText, ThreadEventBody,
    ThreadId, TurnOutcome,
};

use super::actor::Actor;
use super::servers::ServerKey;
use super::threads::ThreadState;
use super::wire;
use crate::providers::helper_news::{HelperNews, message, record_all};

const LONGEST_NAME: usize = 80;
const MOST_HELD_NEWS: usize = 500;
const UNNAMED: &str = "Helper";

enum Announcement {
    Awaited { held: Vec<HelperNews> },
    Made(Helper),
}

enum Work {
    Working { last_words: String },
    Over,
}

impl Work {
    fn begun() -> Work {
        Work::Working {
            last_words: String::new(),
        }
    }
}

struct HelperThread {
    announcement: Announcement,
    work: Work,
}

#[derive(Default)]
pub(super) struct Helpers {
    threads: HashMap<HelperId, HelperThread>,
}

impl Helpers {
    pub(super) fn any_working(&self) -> bool {
        self.threads.values().any(|helper| {
            matches!(helper.announcement, Announcement::Made(_))
                && matches!(helper.work, Work::Working { .. })
        })
    }

    fn mentioned_in(&mut self, speaker: &str, item: &types::ThreadItem) -> Vec<HelperNews> {
        match item {
            types::ThreadItem::SubAgentActivity {
                agent_path,
                agent_thread_id,
                kind: types::SubAgentActivityKind::Started,
                ..
            } => self.announced(
                speaker,
                agent_thread_id,
                name_from_path(agent_path),
                Vec::new(),
            ),
            types::ThreadItem::CollabAgentToolCall {
                tool,
                prompt: Some(prompt),
                receiver_thread_ids,
                model,
                ..
            } if talks_with_helper(item) => {
                let mut news = Vec::new();
                for receiver in receiver_thread_ids {
                    let asked = asked(receiver, prompt);
                    if matches!(tool, types::CollabAgentTool::SpawnAgent) {
                        let introduction = model_known(receiver, model.as_deref())
                            .into_iter()
                            .chain([asked])
                            .collect();
                        let name = name_from_prompt(prompt);
                        news.extend(self.announced(speaker, receiver, name, introduction));
                    } else {
                        news.push(asked);
                    }
                }
                news
            }
            _ => Vec::new(),
        }
    }

    fn announced(
        &mut self,
        speaker: &str,
        native_id: &str,
        name: RequiredText,
        introduction: Vec<HelperNews>,
    ) -> Vec<HelperNews> {
        let speaker = HelperId::new(speaker.to_owned());
        let helper = Helper {
            id: HelperId::new(native_id.to_owned()),
            name,
            launched_by: self.threads.contains_key(&speaker).then_some(speaker),
        };
        let known = self.known_or_new(&helper.id, Work::begun());
        match &mut known.announcement {
            Announcement::Made(_) => introduction,
            Announcement::Awaited { held } => {
                let held = std::mem::take(held);
                known.announcement = Announcement::Made(helper.clone());
                std::iter::once(HelperNews::Started(helper))
                    .chain(introduction)
                    .chain(held)
                    .collect()
            }
        }
    }

    fn known_or_new(&mut self, id: &HelperId, work: Work) -> &mut HelperThread {
        self.threads
            .entry(id.clone())
            .or_insert_with(|| HelperThread {
                announcement: Announcement::Awaited { held: Vec::new() },
                work,
            })
    }

    fn turn_began(&mut self, native_id: &str) -> Vec<HelperNews> {
        let known = self.known_or_new(&HelperId::new(native_id.to_owned()), Work::Over);
        match (
            std::mem::replace(&mut known.work, Work::begun()),
            &known.announcement,
        ) {
            (Work::Over, Announcement::Made(helper)) => vec![HelperNews::Started(helper.clone())],
            (Work::Over | Work::Working { .. }, _) => Vec::new(),
        }
    }

    fn used(&mut self, native_id: &str, item: AgentItem) -> Vec<HelperNews> {
        let id = HelperId::new(native_id.to_owned());
        let Some(helper) = self.threads.get_mut(&id) else {
            return Vec::new();
        };
        match (item, &mut helper.work) {
            (AgentItem::Message { text, .. }, Work::Working { last_words }) => {
                *last_words = text;
                Vec::new()
            }
            (AgentItem::Message { .. }, Work::Over) => Vec::new(),
            (item, _) => self.report(&id, vec![HelperNews::step(id.clone(), item, None)]),
        }
    }

    fn turn_ended(&mut self, native_id: &str, end: HelperEnd) -> Vec<HelperNews> {
        let id = HelperId::new(native_id.to_owned());
        let Some(helper) = self.threads.get_mut(&id) else {
            return Vec::new();
        };
        let Work::Working { last_words } = std::mem::replace(&mut helper.work, Work::Over) else {
            return Vec::new();
        };
        let reply = (!last_words.trim().is_empty()).then(|| {
            HelperNews::Event(message(
                id.clone(),
                HelperMessageDirection::FromHelper,
                last_words.trim(),
            ))
        });
        let ended = HelperNews::Ended(id.clone(), end);
        self.report(&id, reply.into_iter().chain([ended]).collect())
    }

    fn report(&mut self, id: &HelperId, news: Vec<HelperNews>) -> Vec<HelperNews> {
        match self
            .threads
            .get_mut(id)
            .map(|helper| &mut helper.announcement)
        {
            Some(Announcement::Awaited { held }) => {
                held.extend(news);
                held.drain(..held.len().saturating_sub(MOST_HELD_NEWS));
                Vec::new()
            }
            Some(Announcement::Made(_)) | None => news,
        }
    }
}

pub(super) fn talks_with_helper(item: &types::ThreadItem) -> bool {
    match item {
        types::ThreadItem::SubAgentActivity { .. } => true,
        types::ThreadItem::CollabAgentToolCall {
            tool,
            receiver_thread_ids,
            status:
                types::CollabAgentToolCallStatus::InProgress
                | types::CollabAgentToolCallStatus::Completed,
            ..
        } => carries_a_message(tool) && !receiver_thread_ids.is_empty(),
        _ => false,
    }
}

fn carries_a_message(tool: &types::CollabAgentTool) -> bool {
    use types::CollabAgentTool as Tool;
    matches!(
        tool,
        Tool::SpawnAgent | Tool::SendInput | Tool::SendMessage | Tool::FollowupTask
    )
}

fn asked(native_id: &str, prompt: &str) -> HelperNews {
    HelperNews::Event(message(
        HelperId::new(native_id.to_owned()),
        HelperMessageDirection::ToHelper,
        prompt,
    ))
}

fn model_known(native_id: &str, model: Option<&str>) -> Option<HelperNews> {
    Some(HelperNews::Event(ThreadEventBody::HelperModelKnown {
        helper_id: HelperId::new(native_id.to_owned()),
        model: RequiredText::new(model?)?,
    }))
}

fn name_from_path(agent_path: &str) -> RequiredText {
    let last = agent_path.rsplit('/').next().unwrap_or_default();
    named(&last.replace('_', " "))
}

fn name_from_prompt(prompt: &str) -> RequiredText {
    let first_line = prompt.trim().lines().next().unwrap_or_default();
    named(&first_line.chars().take(LONGEST_NAME).collect::<String>())
}

fn named(text: &str) -> RequiredText {
    RequiredText::new(text)
        .unwrap_or_else(|| RequiredText::new(UNNAMED).expect("the name is not blank"))
}

fn end_of(turn: &types::Turn) -> HelperEnd {
    match wire::turn_outcome(turn) {
        Some(TurnOutcome::Failed { error }) => HelperEnd::Failed { why: error },
        Some(TurnOutcome::Interrupted) => HelperEnd::Stopped,
        Some(TurnOutcome::Completed) | None => HelperEnd::Done,
    }
}

impl Actor {
    async fn record_helper_news(
        &mut self,
        thread_id: &ThreadId,
        learn: impl FnOnce(&mut Helpers) -> Vec<HelperNews>,
    ) {
        let news = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
            .map(|attached| learn(&mut attached.helpers))
            .unwrap_or_default();
        if !news.is_empty() {
            let _ = self.write(thread_id, |write| record_all(write, news)).await;
        }
    }

    pub(super) async fn on_talk_with_helper(
        &mut self,
        thread_id: &ThreadId,
        completed: &types::ItemCompletedNotification,
    ) {
        self.record_helper_news(thread_id, |helpers| {
            helpers.mentioned_in(&completed.thread_id, &completed.item)
        })
        .await;
    }

    pub(super) async fn on_helper_turn_began(&mut self, key: &ServerKey, native_id: &str) {
        if let ServerKey::Thread(thread_id) = key {
            self.record_helper_news(thread_id, |helpers| helpers.turn_began(native_id))
                .await;
        }
    }

    pub(super) async fn on_helper_turn_ended(
        &mut self,
        key: &ServerKey,
        ended: &types::TurnCompletedNotification,
    ) {
        if let ServerKey::Thread(thread_id) = key {
            self.record_helper_news(thread_id, |helpers| {
                helpers.turn_ended(&ended.thread_id, end_of(&ended.turn))
            })
            .await;
        }
    }

    pub(super) async fn on_helper_thread_closed(&mut self, key: &ServerKey, native_id: &str) {
        if let ServerKey::Thread(thread_id) = key {
            self.record_helper_news(thread_id, |helpers| {
                helpers.turn_ended(native_id, HelperEnd::Stopped)
            })
            .await;
        }
    }

    pub(super) async fn stop_working_helpers(&mut self, thread_id: &ThreadId) {
        let any_working = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::attached)
            .is_some_and(|attached| attached.helpers.any_working());
        if any_working {
            let _ = self
                .write(thread_id, |write| write.stop_working_helpers())
                .await;
        }
    }

    pub(super) async fn on_helper_item(
        &mut self,
        key: &ServerKey,
        completed: &types::ItemCompletedNotification,
    ) {
        let ServerKey::Thread(thread_id) = key else {
            return;
        };
        if talks_with_helper(&completed.item) {
            self.on_talk_with_helper(thread_id, completed).await;
            return;
        }
        let Some(item) = wire::agent_item(&completed.item) else {
            return;
        };
        if let Some(work) = self.turn_work_mut(thread_id) {
            work.changes.record(&item);
        }
        self.record_helper_news(thread_id, |helpers| {
            helpers.used(&completed.thread_id, item)
        })
        .await;
    }
}
