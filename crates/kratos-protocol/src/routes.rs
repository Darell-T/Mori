use crate::crews::CrewRunId;
use crate::{
    ApprovalId, ContinuationId, MessageId, QuestionId, ReviewId, Seq, ThreadId, WorkspaceId,
};

pub const HEALTH: &str = "/api/health";
pub const EVENTS: &str = "/api/events";
pub const USAGE: &str = "/api/usage";
pub const TOOL_RULES: &str = "/api/tool-rules";
pub const HELPER_MODELS: &str = "/api/helper-models";
pub const HELPERS: &str = "/api/helpers";
pub const ADVISOR_SETTINGS: &str = "/api/advisor-settings";
pub const THREAD_ADVISOR: &str = "/api/threads/{id}/advisor";
pub const REVIEWS: &str = "/api/reviews";
pub const REVIEW_SETTINGS: &str = "/api/review-settings";
pub const WORKSPACE_REVIEW_FILE: &str = "/api/workspaces/{id}/review-file";
pub const THREAD_REVIEWS: &str = "/api/threads/{id}/reviews";
pub const REVIEW: &str = "/api/threads/{id}/reviews/{reviewId}";
pub const MODELS: &str = "/api/models";
pub const CLAUDE_CLI: &str = "/api/agents/claude/cli";
pub const CLAUDE_CLI_UPDATE: &str = "/api/agents/claude/cli/update";
pub const AGENTS_GET_READY: &str = "/api/agents/get-ready";
pub const WORKSPACES: &str = "/api/workspaces";
pub const WORKSPACE_WORKTREES: &str = "/api/workspaces/{id}/worktrees";
pub const PROJECT_TESTS: &str = "/api/project-tests";
pub const WORKSPACE_TESTS: &str = "/api/workspaces/{id}/tests";
pub const THREADS: &str = "/api/threads";
pub const THREAD: &str = "/api/threads/{id}";
pub const THREAD_EVENTS: &str = "/api/threads/{id}/events";
pub const THREAD_MESSAGES: &str = "/api/threads/{id}/messages";
pub const THREAD_STOP: &str = "/api/threads/{id}/stop";
pub const THREAD_RESUME: &str = "/api/threads/{id}/resume";
pub const THREAD_SETTINGS: &str = "/api/threads/{id}/settings";
pub const THREAD_SKILLS: &str = "/api/threads/{id}/skills";
pub const THREAD_CONTEXT: &str = "/api/threads/{id}/context";
pub const THREAD_COMPACT: &str = "/api/threads/{id}/compact";
pub const THREAD_ARCHIVE: &str = "/api/threads/{id}/archive";
pub const THREAD_RESTORE: &str = "/api/threads/{id}/restore";
pub const THREAD_HANDOFF: &str = "/api/threads/{id}/handoff";
pub const THREAD_SIDE_CHATS: &str = "/api/threads/{id}/side-chats";
pub const THREAD_PROMOTE: &str = "/api/threads/{id}/promote";
pub const THREAD_DIFF: &str = "/api/threads/{id}/diff";
pub const THREAD_TESTS: &str = "/api/threads/{id}/tests";
pub const THREAD_COMMIT: &str = "/api/threads/{id}/commit";
pub const THREAD_PULL_REQUEST: &str = "/api/threads/{id}/pull-request";
pub const MESSAGE: &str = "/api/threads/{id}/messages/{message_id}";
pub const MESSAGE_STEER: &str = "/api/threads/{id}/messages/{message_id}/steer";
pub const MESSAGE_RETRY: &str = "/api/threads/{id}/messages/{message_id}/retry";
pub const MESSAGE_DISCARD: &str = "/api/threads/{id}/messages/{message_id}/discard";
pub const APPROVAL: &str = "/api/approvals/{id}";
pub const QUESTION: &str = "/api/questions/{id}";
pub const CONTINUATION_SCHEDULE: &str = "/api/continuations/{id}/schedule";
pub const CREW_MCP_TOOLS: &str = "/api/crews/mcp/tools";
pub const CREW_MCP_CALL: &str = "/api/crews/mcp/call";
pub const CREW_RESUME: &str = "/api/crews/runs/{id}/resume";
pub const CREW_CONTRACT_ANSWER: &str = "/api/crews/runs/{id}/contract-answer";
pub const CREW_DISPUTE_RULING: &str = "/api/crews/runs/{id}/dispute-ruling";

pub fn threads_in(workspace_id: &WorkspaceId) -> String {
    format!("{THREADS}?workspaceId={}", encode(workspace_id.as_str()))
}

pub fn workspace_worktrees(id: &WorkspaceId) -> String {
    fill(WORKSPACE_WORKTREES, &[id.as_str()])
}

pub fn workspace_tests(id: &WorkspaceId) -> String {
    fill(WORKSPACE_TESTS, &[id.as_str()])
}

pub fn workspace_review_file(id: &WorkspaceId) -> String {
    fill(WORKSPACE_REVIEW_FILE, &[id.as_str()])
}

pub fn thread_advisor(id: &ThreadId) -> String {
    fill(THREAD_ADVISOR, &[id.as_str()])
}

pub fn thread_reviews(id: &ThreadId) -> String {
    fill(THREAD_REVIEWS, &[id.as_str()])
}

pub fn review(thread_id: &ThreadId, review_id: &ReviewId) -> String {
    fill(REVIEW, &[thread_id.as_str(), review_id.as_str()])
}

pub fn thread_tests(id: &ThreadId) -> String {
    fill(THREAD_TESTS, &[id.as_str()])
}

pub fn thread(id: &ThreadId) -> String {
    fill(THREAD, &[id.as_str()])
}

pub fn thread_events_after(id: &ThreadId, after: Seq) -> String {
    format!(
        "{}?after={}",
        fill(THREAD_EVENTS, &[id.as_str()]),
        after.get()
    )
}

pub fn thread_messages(id: &ThreadId) -> String {
    fill(THREAD_MESSAGES, &[id.as_str()])
}

pub fn thread_stop(id: &ThreadId) -> String {
    fill(THREAD_STOP, &[id.as_str()])
}

pub fn thread_resume(id: &ThreadId) -> String {
    fill(THREAD_RESUME, &[id.as_str()])
}

pub fn crew_resume(id: &CrewRunId) -> String {
    fill(CREW_RESUME, &[id.as_str()])
}

pub fn crew_contract_answer(id: &CrewRunId) -> String {
    fill(CREW_CONTRACT_ANSWER, &[id.as_str()])
}

pub fn crew_dispute_ruling(id: &CrewRunId) -> String {
    fill(CREW_DISPUTE_RULING, &[id.as_str()])
}

pub fn thread_settings(id: &ThreadId) -> String {
    fill(THREAD_SETTINGS, &[id.as_str()])
}

pub fn thread_skills(id: &ThreadId) -> String {
    fill(THREAD_SKILLS, &[id.as_str()])
}

pub fn thread_context(id: &ThreadId) -> String {
    fill(THREAD_CONTEXT, &[id.as_str()])
}

pub fn thread_compact(id: &ThreadId) -> String {
    fill(THREAD_COMPACT, &[id.as_str()])
}

pub fn thread_diff(id: &ThreadId) -> String {
    fill(THREAD_DIFF, &[id.as_str()])
}

pub fn thread_commit(id: &ThreadId) -> String {
    fill(THREAD_COMMIT, &[id.as_str()])
}

pub fn thread_pull_request(id: &ThreadId) -> String {
    fill(THREAD_PULL_REQUEST, &[id.as_str()])
}

pub fn thread_archive(id: &ThreadId) -> String {
    fill(THREAD_ARCHIVE, &[id.as_str()])
}

pub fn thread_restore(id: &ThreadId) -> String {
    fill(THREAD_RESTORE, &[id.as_str()])
}

pub fn thread_handoff(id: &ThreadId) -> String {
    fill(THREAD_HANDOFF, &[id.as_str()])
}

pub fn thread_side_chats(id: &ThreadId) -> String {
    fill(THREAD_SIDE_CHATS, &[id.as_str()])
}

pub fn thread_promote(id: &ThreadId) -> String {
    fill(THREAD_PROMOTE, &[id.as_str()])
}

pub fn message(thread_id: &ThreadId, message_id: &MessageId) -> String {
    fill(MESSAGE, &[thread_id.as_str(), message_id.as_str()])
}

pub fn message_steer(thread_id: &ThreadId, message_id: &MessageId) -> String {
    fill(MESSAGE_STEER, &[thread_id.as_str(), message_id.as_str()])
}

pub fn message_retry(thread_id: &ThreadId, message_id: &MessageId) -> String {
    fill(MESSAGE_RETRY, &[thread_id.as_str(), message_id.as_str()])
}

pub fn message_discard(thread_id: &ThreadId, message_id: &MessageId) -> String {
    fill(MESSAGE_DISCARD, &[thread_id.as_str(), message_id.as_str()])
}

pub fn approval(id: &ApprovalId) -> String {
    fill(APPROVAL, &[id.as_str()])
}

pub fn question(id: &QuestionId) -> String {
    fill(QUESTION, &[id.as_str()])
}

pub fn continuation_schedule(id: &ContinuationId) -> String {
    fill(CONTINUATION_SCHEDULE, &[id.as_str()])
}

fn fill(pattern: &str, ids: &[&str]) -> String {
    let mut path = String::new();
    let mut rest = pattern;
    for id in ids {
        let (before, placeholder) = rest.split_once('{').expect("a placeholder per id");
        let (_, after) = placeholder.split_once('}').expect("a closed placeholder");
        path.push_str(before);
        path.push_str(&encode(id));
        rest = after;
    }
    assert!(
        !rest.contains('{'),
        "an id for every placeholder in {pattern}"
    );
    path.push_str(rest);
    path
}

fn encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builder_fills_each_id_into_its_route_encoded() {
        let thread_id = ThreadId::new("a/b c".to_owned());
        let message_id = MessageId::new("m?1".to_owned());
        assert_eq!(
            message_steer(&thread_id, &message_id),
            "/api/threads/a%2Fb%20c/messages/m%3F1/steer"
        );
        assert_eq!(
            thread_events_after(&thread_id, Seq::new(7)),
            "/api/threads/a%2Fb%20c/events?after=7"
        );
        assert_eq!(
            threads_in(&WorkspaceId::new("w&x=1".to_owned())),
            "/api/threads?workspaceId=w%26x%3D1"
        );
        assert_eq!(
            approval(&ApprovalId::new("é".to_owned())),
            "/api/approvals/%C3%A9"
        );
    }

    #[test]
    fn every_builder_names_as_many_ids_as_its_route_has_placeholders() {
        let (thread_id, message_id) = (
            ThreadId::new("t".to_owned()),
            MessageId::new("m".to_owned()),
        );
        let built = [
            (THREAD, thread(&thread_id)),
            (THREAD_MESSAGES, thread_messages(&thread_id)),
            (THREAD_STOP, thread_stop(&thread_id)),
            (THREAD_RESUME, thread_resume(&thread_id)),
            (CREW_RESUME, crew_resume(&CrewRunId::new("t".to_owned()))),
            (
                CREW_CONTRACT_ANSWER,
                crew_contract_answer(&CrewRunId::new("t".to_owned())),
            ),
            (
                CREW_DISPUTE_RULING,
                crew_dispute_ruling(&CrewRunId::new("t".to_owned())),
            ),
            (THREAD_SETTINGS, thread_settings(&thread_id)),
            (THREAD_SKILLS, thread_skills(&thread_id)),
            (THREAD_CONTEXT, thread_context(&thread_id)),
            (THREAD_TESTS, thread_tests(&thread_id)),
            (THREAD_COMPACT, thread_compact(&thread_id)),
            (THREAD_HANDOFF, thread_handoff(&thread_id)),
            (THREAD_SIDE_CHATS, thread_side_chats(&thread_id)),
            (THREAD_PROMOTE, thread_promote(&thread_id)),
            (MESSAGE, message(&thread_id, &message_id)),
            (MESSAGE_STEER, message_steer(&thread_id, &message_id)),
            (MESSAGE_RETRY, message_retry(&thread_id, &message_id)),
            (MESSAGE_DISCARD, message_discard(&thread_id, &message_id)),
            (APPROVAL, approval(&ApprovalId::new("t".to_owned()))),
            (QUESTION, question(&QuestionId::new("t".to_owned()))),
            (
                CONTINUATION_SCHEDULE,
                continuation_schedule(&ContinuationId::new("t".to_owned())),
            ),
        ];
        for (route, path) in built {
            let expected = route.replace("{id}", "t").replace("{message_id}", "m");
            assert_eq!(path, expected);
        }
    }
}
