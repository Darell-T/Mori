use kratos_protocol::{
    AgentItem, CappedText, MessageOrigin, PauseReason, ThreadEventBody, TurnOutcome,
};

use crate::handoff::input_text;

pub(crate) const MAX_TRANSCRIPT_BYTES: usize = 16 * 1024;

pub(crate) fn line(event: &ThreadEventBody) -> Option<String> {
    match event {
        ThreadEventBody::UserMessage { text } => Some(format!("user: {text}")),
        ThreadEventBody::MessageQueued { input, origin, .. } => {
            Some(format!("{}: {}", writer(origin), input_text(input)))
        }
        ThreadEventBody::ItemCompleted { item, .. } => item_line(item),
        ThreadEventBody::TurnCompleted { outcome, .. } => {
            Some(format!("turn ended: {}", outcome_text(outcome)))
        }
        ThreadEventBody::ThreadPaused { reason } => Some(format!("paused: {}", pause_text(reason))),
        ThreadEventBody::ThreadArchived => Some("archived".to_owned()),
        ThreadEventBody::ThreadRestored => Some("restored".to_owned()),
        ThreadEventBody::HandedOff { from, to, .. } => {
            Some(format!("moved from {} to {}", from.as_str(), to.as_str()))
        }
        other => waiting_line(other),
    }
}

fn waiting_line(event: &ThreadEventBody) -> Option<String> {
    match event {
        ThreadEventBody::ApprovalRequested { approval } => {
            Some(format!("waiting for approval {}", approval.id))
        }
        ThreadEventBody::CrewApprovalRequested { role, approval, .. } => Some(format!(
            "crew {} waiting for approval {}",
            role.as_str(),
            approval.id
        )),
        ThreadEventBody::QuestionAsked { question } => {
            Some(format!("waiting for an answer to question {}", question.id))
        }
        ThreadEventBody::CrewQuestionAsked { role, question, .. } => Some(format!(
            "crew {} waiting for an answer to question {}",
            role.as_str(),
            question.id
        )),
        ThreadEventBody::CrewContinuationChanged {
            role, continuation, ..
        } => match &continuation.state {
            kratos_protocol::ContinuationState::AwaitingUser { why } => Some(format!(
                "crew {} usage limit needs user: {why}",
                role.as_str()
            )),
            kratos_protocol::ContinuationState::Cancelled { reason } => Some(format!(
                "crew {} usage limit continuation cancelled: {reason}",
                role.as_str()
            )),
            kratos_protocol::ContinuationState::Scheduled
            | kratos_protocol::ContinuationState::Sent { .. } => None,
        },
        ThreadEventBody::UserMessage { .. }
        | ThreadEventBody::MessageQueued { .. }
        | ThreadEventBody::MessageStatusChanged { .. }
        | ThreadEventBody::TurnStarted { .. }
        | ThreadEventBody::ItemCompleted { .. }
        | ThreadEventBody::TurnCompleted { .. }
        | ThreadEventBody::ApprovalDecided { .. }
        | ThreadEventBody::ApprovalClosed { .. }
        | ThreadEventBody::QuestionAnswered { .. }
        | ThreadEventBody::QuestionClosed { .. }
        | ThreadEventBody::ThreadPaused { .. }
        | ThreadEventBody::ThreadResumed
        | ThreadEventBody::ThreadArchived
        | ThreadEventBody::ThreadRestored
        | ThreadEventBody::SettingsChanged { .. }
        | ThreadEventBody::ProviderError { .. }
        | ThreadEventBody::ContinuationChanged { .. }
        | ThreadEventBody::ProviderSession { .. }
        | ThreadEventBody::HandedOff { .. }
        | ThreadEventBody::ContextCompacted { .. }
        | ThreadEventBody::CompactFailed { .. }
        | ThreadEventBody::HelperStarted { .. }
        | ThreadEventBody::HelperModelKnown { .. }
        | ThreadEventBody::HelperMessaged { .. }
        | ThreadEventBody::HelperStep { .. }
        | ThreadEventBody::HelperEnded { .. }
        | ThreadEventBody::WorkProven { .. }
        | ThreadEventBody::ReviewChanged { .. }
        | ThreadEventBody::ReviewChoiceChanged { .. }
        | ThreadEventBody::AdvisorChanged { .. }
        | ThreadEventBody::CrewApprovalResolved { .. }
        | ThreadEventBody::CrewQuestionResolved { .. } => None,
    }
}

pub(super) fn newest(lines: &[String]) -> String {
    let mut used = 0;
    let kept = lines
        .iter()
        .rev()
        .take_while(|line| {
            let separator = usize::from(used > 0);
            used += separator + line.len();
            used <= MAX_TRANSCRIPT_BYTES
        })
        .count();
    match (kept, lines.last()) {
        (0, Some(newest)) => {
            let cut = CappedText::new(newest, MAX_TRANSCRIPT_BYTES - CUT.len());
            format!("{}{CUT}", cut.text)
        }
        _ => lines[lines.len() - kept..].join("\n"),
    }
}

const CUT: &str = " [cut]";

fn writer(origin: &MessageOrigin) -> String {
    match origin {
        MessageOrigin::Thread { thread_id, .. } => format!("thread {}", thread_id.as_str()),
        MessageOrigin::Handoff { from } => format!("Kratos handoff from {}", from.as_str()),
        MessageOrigin::SideChat { parent } => {
            format!("the user, in a side chat about thread {parent}")
        }
        MessageOrigin::HelperReport { helper } => format!("Kratos, with news of helper {helper}"),
        MessageOrigin::Advisor { .. } => "the advisor".to_owned(),
        MessageOrigin::Review { .. } => "Kratos, with what its reviewer found".to_owned(),
        MessageOrigin::FinishedPlan => "Kratos, starting the finished plan".to_owned(),
        MessageOrigin::Compact => "the user, asking to compact the chat".to_owned(),
        MessageOrigin::User | MessageOrigin::Continuation { .. } => "user".to_owned(),
    }
}

fn item_line(item: &AgentItem) -> Option<String> {
    match item {
        AgentItem::Message { text, .. } => Some(format!("agent: {text}")),
        AgentItem::Plan { text, .. } => Some(format!("plan: {text}")),
        AgentItem::Report { report, .. } => Some(format!("report: {report}")),
        AgentItem::Command {
            command, exit_code, ..
        } => Some(match exit_code {
            Some(code) => format!("ran: {command} (exit {code})"),
            None => format!("ran: {command}"),
        }),
        AgentItem::FileChanges { changes, .. } => {
            let paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            Some(format!("changed: {}", paths.join(", ")))
        }
        AgentItem::Other { .. } => None,
    }
}

fn outcome_text(outcome: &TurnOutcome) -> String {
    match outcome {
        TurnOutcome::Completed => "completed".to_owned(),
        TurnOutcome::Interrupted => "interrupted".to_owned(),
        TurnOutcome::Failed { error } => format!("failed, {error}"),
    }
}

fn pause_text(reason: &PauseReason) -> String {
    match reason {
        PauseReason::TurnFailed { error, .. } => format!("the last turn failed, {error}"),
        PauseReason::TimedOut { .. } => "the last turn ran past its deadline".to_owned(),
        PauseReason::Interrupted => "the last turn did not finish".to_owned(),
        PauseReason::Refused { message_id, error } => {
            format!("the provider refused message {message_id}, {error}")
        }
        PauseReason::DeliveryUncertain { message_id, error } => {
            format!("no one knows whether the provider got message {message_id}, {error}")
        }
        PauseReason::Unavailable { error } => format!("the provider is unavailable, {error}"),
        PauseReason::UsageLimit {
            resets_at: Some(resets_at),
            ..
        } => format!("usage limit until {}", resets_at.as_str()),
        PauseReason::UsageLimit {
            resets_at: None, ..
        } => "usage limit".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_protocol::{Timestamp, TurnChanges, TurnId};

    #[test]
    fn a_transcript_names_how_a_turn_ended_and_why_a_thread_waits_in_words() {
        let ended = |outcome| ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".to_owned()),
            outcome,
            changes: TurnChanges::default(),
            context: None,
        };
        assert_eq!(
            line(&ended(TurnOutcome::Completed)).as_deref(),
            Some("turn ended: completed")
        );
        assert_eq!(
            line(&ended(TurnOutcome::Failed {
                error: "boom".to_owned()
            }))
            .as_deref(),
            Some("turn ended: failed, boom")
        );
        let paused = ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: TurnId::new("turn".to_owned()),
                resets_at: Some(
                    Timestamp::try_from("2026-10-30T12:00:00.000Z".to_owned()).unwrap(),
                ),
            },
        };
        assert_eq!(
            line(&paused).as_deref(),
            Some("paused: usage limit until 2026-10-30T12:00:00.000Z")
        );
        let run_id = kratos_protocol::crews::CrewRunId::new("run-1".to_owned());
        let slot_id = kratos_protocol::crews::RosterSlotId::new("builder".to_owned());
        let thread_id = kratos_protocol::ThreadId::new("t-1".to_owned());
        let crew_approval = ThreadEventBody::CrewApprovalRequested {
            run_id: run_id.clone(),
            role: kratos_protocol::crews::CrewRole::Builder,
            slot_id: slot_id.clone(),
            thread_id: thread_id.clone(),
            approval: Box::new(kratos_protocol::Approval {
                id: kratos_protocol::ApprovalId::new("a-1".to_owned()),
                turn_id: TurnId::new("turn".to_owned()),
                item_id: None,
                request: kratos_protocol::ApprovalRequest::Permissions {
                    reason: None,
                    access: kratos_protocol::ExtraAccess::default(),
                },
                why: kratos_protocol::AskReason::AskEveryAction,
            }),
        };
        assert_eq!(
            line(&crew_approval).as_deref(),
            Some("crew builder waiting for approval a-1")
        );
        let crew_question = ThreadEventBody::CrewQuestionAsked {
            run_id,
            role: kratos_protocol::crews::CrewRole::Builder,
            slot_id,
            thread_id,
            question: Box::new(kratos_protocol::Question {
                id: kratos_protocol::QuestionId::new("q-1".to_owned()),
                turn_id: TurnId::new("turn".to_owned()),
                items: Vec::new(),
                blocking: true,
                asked_in: kratos_protocol::AskedIn::Request,
            }),
        };
        assert_eq!(
            line(&crew_question).as_deref(),
            Some("crew builder waiting for an answer to question q-1")
        );
    }

    #[test]
    fn a_newest_line_longer_than_the_budget_is_cut_instead_of_dropped() {
        let lines = ["older".to_owned(), "x".repeat(20 * 1024)];
        let transcript = newest(&lines);
        assert!(
            transcript.len() <= MAX_TRANSCRIPT_BYTES,
            "{}",
            transcript.len()
        );
        assert!(transcript.starts_with("xxx") && transcript.ends_with(CUT));
        assert_eq!(newest(&["a".to_owned(), "b".to_owned()]), "a\nb");
        assert_eq!(newest(&[]), "");
        let exact = "z".repeat(MAX_TRANSCRIPT_BYTES);
        assert_eq!(newest(std::slice::from_ref(&exact)), exact);
        let first = "a".repeat(MAX_TRANSCRIPT_BYTES / 2);
        let second = "b".repeat(MAX_TRANSCRIPT_BYTES - first.len() - 1);
        assert_eq!(
            newest(&[first.clone(), second.clone()]),
            format!("{first}\n{second}")
        );
    }
}
