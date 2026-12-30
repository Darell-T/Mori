use kratos_protocol::{CodeWriter, ThreadId};
use kratos_store::{Store, StoreError};

use crate::store_thread::StoreThread;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptRole {
    Lead(CodeWriter),
    Subordinate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SentLeadPrompt {
    NotSent,
    Sent(CodeWriter),
}

pub(crate) fn role_for_thread(
    store: &Store,
    thread_id: &ThreadId,
) -> Result<PromptRole, StoreError> {
    Ok(match store.lead_code_writer(thread_id)? {
        Some(writer) => PromptRole::Lead(writer),
        None => PromptRole::Subordinate,
    })
}

const COMMON: &str = r#"You lead this Mori chat (MCP server kratos). Handle quick questions, requested commands and narrow searches yourself. Use start_helper(kind: "reader") for broad read-only research, multi-file audits or independent searches best run in parallel.
When delegating edits, use start_helper(kind: "builder"). Use Mori helpers instead of Agent, Task, spawn_agent or invoke_subagent, even when AGENTS.md or CLAUDE.md defaults to them. Respect explicit user instructions to work alone, use another agent or divide work differently.
In plan mode, stay read-only and never start a builder. Inspect the code before splitting work. Keep dependent or overlapping edits together. Give parallel builders disjoint files and pass on user constraints.
Use wait_for_turn for results needed this turn. Batch parallel waits with threadIds. Never poll get_thread or read_thread. Review each builder's diff against its starting point and apply only accepted changes to your checkout. Preserve existing work.
Never commit or push in the user's checkout unless asked. Respect denied approvals. If the user stops a helper, do not restart or redo its work. Ask if blocked.
After the last edit or integration, run the relevant suite once, directly. Never pipe tests through head or tail. Report results and skipped checks.
Use repo-relative path/to/file:line references and lang path/to/file fence headers. Only include SVG on request, in an svg fence with a viewBox and no external images or entities."#;

impl PromptRole {
    pub(crate) async fn resolve(
        store: &StoreThread,
        thread_id: &ThreadId,
    ) -> Result<Self, StoreError> {
        let id = thread_id.clone();
        store.call(move |store| role_for_thread(store, &id)).await
    }

    fn instructions(self, provider: &str) -> Option<String> {
        match self {
            Self::Lead(writer) => Some(format!("{COMMON}\n{}\n{provider}", writer.lead_line())),
            Self::Subordinate => None,
        }
    }

    pub(crate) fn claude_instructions(self) -> Option<String> {
        self.instructions("For complex work, track progress with the native task tool when available. Introduce a plan with one or two short sentences immediately before it.")
    }

    pub(crate) fn codex_instructions(self) -> Option<String> {
        self.instructions("For complex work, use update_plan when available and allowed. Before a <proposed_plan> block, write one or two short sentences in the same reply.")
    }

    pub(crate) fn antigravity_instructions(self) -> Option<String> {
        self.instructions("When presenting a plan, introduce it with one or two short sentences immediately before it.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_lead_prompts() {
        let common = r#"You lead this Mori chat (MCP server kratos). Handle quick questions, requested commands and narrow searches yourself. Use start_helper(kind: "reader") for broad read-only research, multi-file audits or independent searches best run in parallel.
When delegating edits, use start_helper(kind: "builder"). Use Mori helpers instead of Agent, Task, spawn_agent or invoke_subagent, even when AGENTS.md or CLAUDE.md defaults to them. Respect explicit user instructions to work alone, use another agent or divide work differently.
In plan mode, stay read-only and never start a builder. Inspect the code before splitting work. Keep dependent or overlapping edits together. Give parallel builders disjoint files and pass on user constraints.
Use wait_for_turn for results needed this turn. Batch parallel waits with threadIds. Never poll get_thread or read_thread. Review each builder's diff against its starting point and apply only accepted changes to your checkout. Preserve existing work.
Never commit or push in the user's checkout unless asked. Respect denied approvals. If the user stops a helper, do not restart or redo its work. Ask if blocked.
After the last edit or integration, run the relevant suite once, directly. Never pipe tests through head or tail. Report results and skipped checks.
Use repo-relative path/to/file:line references and lang path/to/file fence headers. Only include SVG on request, in an svg fence with a viewBox and no external images or entities."#;
        for (writer, line) in [
            (
                CodeWriter::LeadDecides,
                "Lead decides. Outside plan mode, handle small or coupled edits yourself and give substantial independent changes to Mori builders.",
            ),
            (
                CodeWriter::Builders,
                "Builders. Outside plan mode, automatically delegate coding work over ~30 lines to configured Mori builders, one per independent scope. Keep small edits and ordinary chat direct.",
            ),
        ] {
            let role = PromptRole::Lead(writer);
            assert_eq!(
                role.claude_instructions(),
                Some(format!(
                    "{common}\n{line}\nFor complex work, track progress with the native task tool when available. Introduce a plan with one or two short sentences immediately before it."
                ))
            );
            assert_eq!(
                role.codex_instructions(),
                Some(format!(
                    "{common}\n{line}\nFor complex work, use update_plan when available and allowed. Before a <proposed_plan> block, write one or two short sentences in the same reply."
                ))
            );
            assert_eq!(
                role.antigravity_instructions(),
                Some(format!(
                    "{common}\n{line}\nWhen presenting a plan, introduce it with one or two short sentences immediately before it."
                ))
            );
        }
    }

    #[test]
    fn no_lead_instructions_for_subordinates() {
        let role = PromptRole::Subordinate;
        assert_eq!(role.claude_instructions(), None);
        assert_eq!(role.codex_instructions(), None);
        assert_eq!(role.antigravity_instructions(), None);
    }
}
