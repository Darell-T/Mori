use kratos_protocol::{AgentItem, CappedText, Message, MessageOrigin, ThreadEventBody};

use super::advice::how_to_answer;
use crate::mcp::transcript_line;

const SHOWN_OUTPUT: usize = 2 * 1024;
const MOST_NEWS: usize = 48 * 1024;

const RULES: &str = "[You are the advisor. You watch another agent work for the user and speak up \
only when it matters. You change nothing, present no plan, ask no questions and start no helpers.]

Each message shows you what is new since the last one. Look at the project's files when you need to \
check a suspicion, with three looks at most.

Speak up only about something concrete that you can point to in what the agent did or in the files, \
such as a wrong turn, something the user asked for that is left out, a much simpler way, or work \
called done that was never tried.
Stay silent when the work is on track. That is the normal case.
Never repeat yourself. Give the agent time to act on what you said.
Never tell the agent what it has already seen, such as a failed test or a compile error.
Never question what the user wants or how big the change is.
Never criticize a step that is only half done.
Never bring up how the agent got there, such as a failed attempt it already recovered from, when the \
result is what the user asked for.";

pub(super) enum Moment {
    StillWorking,
    WaitsForHelpers,
    EndedItsTurn,
}

pub(super) fn first_question(
    news: &str,
    moment: &Moment,
    max_notes: u8,
    custom_rules: Option<&str>,
) -> String {
    let custom = custom_rules
        .map(|custom| format!("\n\n[Additional rules from BABYSITTER.md]\n{custom}"))
        .unwrap_or_default();
    format!(
        "{RULES}{custom}\n\n{}\n\n{}",
        how_to_answer(max_notes),
        question(news, moment)
    )
}

pub(super) fn question(news: &str, moment: &Moment) -> String {
    let heading = match moment {
        Moment::StillWorking => "[The agent is still working. New since your last look:]",
        Moment::WaitsForHelpers => {
            "[The agent started helpers and waits for them. They are still working, and their answers \
start its next turn. It cannot report what they found yet. New since your last look:]"
        }
        Moment::EndedItsTurn => {
            "[The agent ended its turn. Check that it did what was asked. New since your last look:]"
        }
    };
    let news = CappedText::keeping_both_ends(news, MOST_NEWS).text;
    format!("{heading}\n\n{news}")
}

pub(super) fn message_the_agent_got(message: Message) -> Option<String> {
    if matches!(message.origin, MessageOrigin::Advisor { .. }) {
        return None;
    }
    transcript_line(&ThreadEventBody::MessageQueued {
        message_id: message.id,
        input: message.input,
        origin: message.origin,
    })
}

pub(super) fn news_in(event: &ThreadEventBody) -> Option<String> {
    match event {
        ThreadEventBody::ItemCompleted { item, reason, .. } => {
            let line = transcript_line(event)?;
            let why = reason.as_ref().map(|reason| format!("\nwhy: {reason}"));
            let output = output_of(item).map(|output| format!("\noutput:\n{output}"));
            Some(format!(
                "{line}{}{}",
                why.unwrap_or_default(),
                output.unwrap_or_default()
            ))
        }
        ThreadEventBody::MessageQueued { .. } | ThreadEventBody::ApprovalRequested { .. } => None,
        other => transcript_line(other),
    }
}

fn output_of(item: &AgentItem) -> Option<String> {
    match item {
        AgentItem::Command { output, .. } if !output.text.trim().is_empty() => {
            Some(CappedText::keeping_both_ends(&output.text, SHOWN_OUTPUT).text)
        }
        _ => None,
    }
}
