use kratos_claude_client::{
    Claude, CompactBoundary, CompactProgress, CompactTrigger, ContextCategory, ContextRead,
};
use kratos_protocol::{
    CompactStart, CompactedSize, Compaction, ContextItem, ContextPart, ContextReport, LiveUpdate,
    MessageId, ThreadEventBody, ThreadId,
};

use super::ProviderError;
use super::actor::{Actor, Reply};
use super::threads::ThreadState;

#[derive(Default)]
pub(super) struct Compacting {
    asked: Asked,
    summary: String,
}

#[derive(Default, PartialEq, Eq)]
enum Asked {
    #[default]
    No,
    Waiting,
    Settled,
}

impl Compacting {
    pub(super) fn asked() -> Compacting {
        Compacting {
            asked: Asked::Waiting,
            summary: String::new(),
        }
    }

    pub(super) fn was_asked(&self) -> bool {
        self.asked != Asked::No
    }

    pub(super) fn is_unanswered(&self) -> bool {
        self.asked == Asked::Waiting
    }

    pub(super) fn keep_summary(&mut self, summary: &str) {
        summary.trim().clone_into(&mut self.summary);
    }

    fn settle(&mut self) -> Option<String> {
        if self.asked == Asked::Waiting {
            self.asked = Asked::Settled;
        }
        let summary = std::mem::take(&mut self.summary);
        (!summary.is_empty()).then_some(summary)
    }
}

fn compaction(boundary: CompactBoundary, summary: Option<String>) -> Compaction {
    Compaction {
        started: match boundary.trigger {
            CompactTrigger::Manual => CompactStart::Asked,
            CompactTrigger::Auto => CompactStart::Automatic,
        },
        size: CompactedSize::of(Some(boundary.pre_tokens), boundary.post_tokens),
        summary,
    }
}

impl Actor {
    pub(super) async fn on_compact(&mut self, thread_id: &ThreadId, progress: CompactProgress) {
        self.begin_compact_turn(thread_id).await;
        let event = match progress {
            CompactProgress::Began => {
                if let Some(turn_id) = self.threads[thread_id].running_id().cloned() {
                    self.hub
                        .publish(thread_id, LiveUpdate::Compacting { turn_id });
                }
                return;
            }
            CompactProgress::Compacted(boundary) => ThreadEventBody::ContextCompacted {
                compaction: compaction(boundary, self.settle_compact(thread_id)),
            },
            CompactProgress::Failed { .. } if self.threads[thread_id].is_stopping() => return,
            CompactProgress::Failed { error } => {
                self.settle_compact(thread_id);
                ThreadEventBody::CompactFailed { error }
            }
        };
        let _ = self
            .write(thread_id, move |write| write.append(event).map(drop))
            .await;
    }

    fn settle_compact(&mut self, thread_id: &ThreadId) -> Option<String> {
        self.threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
            .and_then(|open| open.work.compacting.settle())
    }

    async fn begin_compact_turn(&mut self, thread_id: &ThreadId) {
        let thread = &self.threads[thread_id];
        if thread.running_id().is_some() {
            return;
        }
        if let Some(message_id) = thread.compact_message() {
            let _ = self.record_run(thread_id, vec![message_id], None).await;
        }
    }

    pub(super) fn read_context(&self, thread_id: &ThreadId, reply: Reply<ContextReport>) {
        let open = self.threads.get(thread_id).and_then(ThreadState::open);
        let Some(claude) = open.map(|open| open.claude.clone()) else {
            let _ = reply.send(Err(ProviderError::Unavailable(
                "Claude is not running".into(),
            )));
            return;
        };
        tokio::spawn(async move {
            let _ = reply.send(context_of(&claude).await);
        });
    }
}

impl ThreadState {
    pub(super) fn compact_message(&self) -> Option<MessageId> {
        self.open()?.work.compact_message()
    }
}

async fn context_of(claude: &Claude) -> Result<ContextReport, ProviderError> {
    claude.context().await.map(report).map_err(|error| {
        ProviderError::Unavailable(format!(
            "Claude did not say what fills its context: {error}"
        ))
    })
}

fn report(read: ContextRead) -> ContextReport {
    let mut parts: Vec<ContextPart> = read
        .categories
        .iter()
        .filter(|category| category.kind == "used" && category.tokens >= 1.)
        .map(|category| ContextPart {
            name: category.name.clone(),
            tokens: whole(category.tokens),
            items: items(category, &read),
        })
        .collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.tokens));
    ContextReport::Reported {
        used_tokens: whole(read.total_tokens),
        window_tokens: whole(read.max_tokens),
        compacts_at_tokens: read
            .auto_compact_threshold
            .filter(|_| read.is_auto_compact_enabled)
            .map(whole),
        parts,
    }
}

fn items(category: &ContextCategory, read: &ContextRead) -> Vec<ContextItem> {
    let tools = |tools: &[kratos_claude_client::ContextTool]| {
        listed(tools.iter().map(|tool| (&tool.name, tool.tokens)))
    };
    match category.id.as_str() {
        "memory_files" => listed(
            read.memory_files
                .iter()
                .map(|file| (&file.path, file.tokens)),
        ),
        "mcp_tools" => tools(&read.mcp_tools),
        "system_tools" => tools(&read.system_tools),
        "system_prompt" => tools(&read.system_prompt_sections),
        "skills" => tools(&read.skills.skill_frontmatter),
        "custom_agents" => listed(
            read.agents
                .iter()
                .map(|agent| (&agent.agent_type, agent.tokens)),
        ),
        _ => Vec::new(),
    }
}

fn listed<'a>(items: impl Iterator<Item = (&'a String, f64)>) -> Vec<ContextItem> {
    let mut items: Vec<ContextItem> = items
        .filter(|(_, tokens)| *tokens >= 1.)
        .map(|(name, tokens)| ContextItem {
            name: name.clone(),
            tokens: whole(tokens),
        })
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.tokens));
    items
}

fn whole(tokens: f64) -> i64 {
    tokens.round() as i64
}
