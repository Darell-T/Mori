use super::*;

pub(crate) use crate::ui::pill_button as button;

pub(crate) fn notice(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(12.))
        .text_color(theme::text_muted())
        .child(text.into())
}

pub(crate) fn state_mark(pull: &PullRequest) -> (Icon, Rgba) {
    match pull.state {
        State::Merged => (Icon::PR_MERGED, merged_color()),
        State::Closed => (Icon::PR_CLOSED, theme::coral()),
        State::Open if pull.draft => (Icon::PR_DRAFT, theme::text_muted()),
        State::Open => (Icon::PR_OPEN, theme::green()),
    }
}

pub(crate) fn state_name(pull: &PullRequest) -> &'static str {
    match pull.state {
        State::Merged => "Merged",
        State::Closed => "Closed",
        State::Open if pull.draft => "Draft",
        State::Open => "Open",
    }
}

pub(crate) fn outcome_mark(outcome: Outcome) -> (Icon, Rgba) {
    match outcome {
        Outcome::Passed => (Icon::CHECK_PASSED, theme::green()),
        Outcome::Failed => (Icon::CHECK_FAILED, theme::coral()),
        Outcome::Running => (Icon::CHECK_RUNNING, running_color()),
    }
}

pub(crate) fn checks_mark(pull: &PullRequest) -> Option<(Icon, Rgba)> {
    if pull.count(Outcome::Failed) > 0 {
        Some(outcome_mark(Outcome::Failed))
    } else if pull.count(Outcome::Running) > 0 {
        Some(outcome_mark(Outcome::Running))
    } else if pull.checks.is_empty() {
        None
    } else {
        Some(outcome_mark(Outcome::Passed))
    }
}

pub(crate) fn size(pull: &PullRequest) -> Div {
    div()
        .flex()
        .gap(px(6.))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.5))
        .child(
            div()
                .text_color(theme::green())
                .child(format!("+{}", pull.added)),
        )
        .child(
            div()
                .text_color(theme::coral())
                .child(format!("−{}", pull.removed)),
        )
}

pub(crate) fn checks_note(pull: &PullRequest) -> Option<(String, Rgba)> {
    let failed: Vec<&str> = pull
        .checks
        .iter()
        .filter(|check| check.outcome == Outcome::Failed)
        .map(|check| check.name.as_str())
        .collect();
    let running = pull.count(Outcome::Running);
    if !failed.is_empty() {
        Some((format!("{} failed", listing(&failed)), theme::coral()))
    } else if running > 0 {
        let total = pull.checks.len();
        Some((
            format!("{running} of {total} checks running"),
            running_color(),
        ))
    } else {
        None
    }
}

pub(super) fn listing(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

pub(crate) fn ago(stamp: &str, now: i64) -> String {
    let Some(then) = seconds_since_1970(stamp) else {
        return String::new();
    };
    let seconds = (now - then).max(0);
    match seconds {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..2_592_000 => format!("{}d", seconds / 86_400),
        _ => format!("{}mo", seconds / 2_592_000),
    }
}

pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub(crate) fn seconds_since_1970(stamp: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|time| time.timestamp())
}
