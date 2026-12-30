use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Local, TimeDelta, TimeZone};
use gpui::{
    App, Div, FontWeight, Global, InteractiveElement as _, ParentElement as _, Styled as _, div,
    px, relative,
};
use kratos_protocol::{Allowance, UsageBucket, UsageReport};

use crate::{
    engine,
    provider::{Maker, Model, Provider},
    theme,
};

const LOW_PERCENT: u32 = 25;
const FIVE_HOURS: &str = "5-hour";
const WEEKLY: &str = "Weekly";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Group {
    All,
    Named(String),
}

fn matches_maker(group: &str, maker: Maker) -> bool {
    let names: &[&str] = match maker {
        Maker::Claude => &["claude", "anthropic"],
        Maker::Gemini => &["gemini"],
        Maker::OpenAi => &["gpt", "openai", "codex"],
        Maker::Grok => &["grok"],
        Maker::DeepSeek => &["deepseek"],
        Maker::Unknown => &[],
    };
    let group = group.to_ascii_lowercase();
    names.iter().any(|name| group.contains(name))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Limit {
    pub(crate) group: Group,
    pub(crate) period: String,
    pub(crate) used: f32,
    pub(crate) resets_at: Option<SystemTime>,
}

impl Limit {
    pub(crate) fn left_percent(&self) -> u32 {
        (100. - (self.used.clamp(0., 1.) * 100.).round()).max(0.) as u32
    }

    pub(crate) fn is_low(&self) -> bool {
        self.left_percent() <= LOW_PERCENT
    }

    pub(crate) fn label(&self) -> String {
        match &self.group {
            Group::All => self.period.clone(),
            Group::Named(name) => format!("{} {name}", self.period),
        }
    }

    pub(crate) fn title(&self, now: &DateTime<Local>) -> String {
        match self.resets_at.map(DateTime::<Local>::from) {
            Some(at) if at > *now => format!("{}, resets {}", self.label(), reset_time(&at, now)),
            Some(_) | None => self.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Subscription {
    pub(crate) provider: Provider,
    pub(crate) plan: String,
    pub(crate) blocked: bool,
    pub(crate) limits: Vec<Limit>,
}

impl Subscription {
    pub(crate) fn limits_for(&self, model: Model) -> (Option<&Limit>, Option<&Limit>) {
        let find = |period| {
            let mut limits = self.limits.iter().filter(|limit| limit.period == period);
            limits.clone().find(|limit| {
                matches!(&limit.group, Group::Named(name) if matches_maker(name, model.maker))
            }).or_else(|| limits.find(|limit| limit.group == Group::All))
        };
        (find(FIVE_HOURS), find(WEEKLY))
    }

    pub(crate) fn outage(&self, now: SystemTime) -> Option<Outage> {
        if !self.blocked {
            return None;
        }
        let spent = self.limits.iter().filter(|limit| limit.left_percent() == 0);
        Outage::now(spent.filter_map(|limit| limit.resets_at).max(), now)
    }
}

pub(crate) struct Outage {
    pub(crate) resets_at: Option<SystemTime>,
}

impl Outage {
    pub(crate) fn now(resets_at: Option<SystemTime>, now: SystemTime) -> Option<Self> {
        let is_over = resets_at.is_some_and(|at| at <= now);
        (!is_over).then_some(Self { resets_at })
    }

    pub(crate) fn resets(&self, now: &DateTime<Local>) -> String {
        self.resets_at
            .map(|at| format!("Resets {}.", reset_time(&at.into(), now)))
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(crate) struct Subscriptions(pub(crate) Vec<Subscription>);

impl Global for Subscriptions {}

pub(crate) fn cache_path(settings_path: &Path) -> PathBuf {
    settings_path.with_file_name("usage-cache.json")
}

pub(crate) fn load_cached(path: &Path) -> Vec<Subscription> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(report) = serde_json::from_str::<UsageReport>(&text) else {
        return Vec::new();
    };
    subscriptions(&report)
}

pub(crate) fn save_cached(path: &Path, report: &UsageReport) {
    if report.accounts.is_empty() {
        return;
    }
    let Ok(json) = serde_json::to_string(report) else {
        return;
    };
    let _ = crate::saved::write_atomic(path, json);
}

pub(crate) fn subscriptions(report: &UsageReport) -> Vec<Subscription> {
    report
        .accounts
        .iter()
        .map(|account| {
            let provider = engine::subscription_of(account.provider);
            Subscription {
                provider,
                plan: account
                    .plan
                    .as_deref()
                    .map(|plan| plan_name(provider, plan))
                    .unwrap_or_default(),
                blocked: matches!(account.allowance, Allowance::Blocked),
                limits: account.buckets.iter().flat_map(limits).collect(),
            }
        })
        .filter(|subscription| {
            !subscription.plan.is_empty() || !subscription.limits.is_empty() || subscription.blocked
        })
        .collect()
}

fn plan_name(provider: Provider, plan: &str) -> String {
    let trimmed = plan.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefixes: &[&str] = match provider {
        Provider::Claude => &["claude "],
        Provider::OpenAi => &["openai ", "chatgpt "],
        Provider::Antigravity => &["antigravity ", "google "],
        Provider::GrokBuild => &["grok build ", "grok "],
    };
    let bare = prefixes
        .iter()
        .find_map(|prefix| {
            lower
                .starts_with(prefix)
                .then(|| trimmed[prefix.len()..].trim())
        })
        .unwrap_or(trimmed);
    let mut letters = bare.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn limits(bucket: &UsageBucket) -> impl Iterator<Item = Limit> + '_ {
    let reached = bucket.reached.is_some();
    [&bucket.primary, &bucket.secondary]
        .into_iter()
        .flatten()
        .map(move |window| {
            let used = if reached && window.used_percent >= 100 {
                1.
            } else {
                window.used_percent.clamp(0, 100) as f32 / 100.
            };
            Limit {
                period: period_name(window.window_minutes),
                group: bucket.name.clone().map_or(Group::All, Group::Named),
                used,
                resets_at: window.resets_at.as_ref().map(|at| at.instant()),
            }
        })
}

fn period_name(minutes: Option<i64>) -> String {
    match minutes {
        Some(300) => FIVE_HOURS.to_owned(),
        Some(10_080) => WEEKLY.to_owned(),
        Some(43_200) => "Monthly".to_owned(),
        Some(minutes) if minutes % 1440 == 0 => format!("{}-day", minutes / 1440),
        Some(minutes) => format!("{}-hour", minutes / 60),
        None => "Current".to_owned(),
    }
}

pub(crate) fn reset_time<Zone: TimeZone>(at: &DateTime<Zone>, now: &DateTime<Zone>) -> String
where
    Zone::Offset: std::fmt::Display,
{
    let away = at.clone() - now.clone();
    let format = if away < TimeDelta::hours(24) {
        "%-I:%M %p"
    } else if away < TimeDelta::days(6) {
        "%A"
    } else {
        "%b %-d"
    };
    at.format(format).to_string()
}

pub(crate) fn resume_time<Zone: TimeZone>(at: &DateTime<Zone>, now: &DateTime<Zone>) -> String
where
    Zone::Offset: std::fmt::Display,
{
    let time = reset_time(at, now);
    if at.clone() - now.clone() < TimeDelta::hours(24) {
        format!("at {time}")
    } else {
        time
    }
}

pub(crate) fn subscription(provider: Provider, cx: &App) -> Option<Subscription> {
    cx.try_global::<Subscriptions>()?
        .0
        .iter()
        .find(|entry| entry.provider == provider)
        .cloned()
}

pub(crate) fn plan_of(provider: Provider, cx: &App) -> Option<Div> {
    let known = subscription(provider, cx);
    if known.is_none() && !engine::can_run(provider) {
        return None;
    }
    let plan = known.as_ref().map_or("", |known| known.plan.as_str());
    let name = format!("{} {plan}", provider.name()).trim_end().to_owned();
    let now = Local::now();
    let details: Vec<Div> = match known {
        Some(known) if !known.limits.is_empty() => known
            .limits
            .iter()
            .enumerate()
            .map(|(index, limit)| limit_row(index, limit, &now))
            .collect(),
        Some(known) if known.blocked => {
            vec![div().text_color(theme::orange()).child("Limit reached")]
        }
        Some(_) | None => vec![div().child("Can't read its limits right now")],
    };
    Some(
        div()
            .debug_selector(|| "plan".to_owned())
            .line_height(px(18.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(theme::text_muted())
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(name),
            )
            .children(details),
    )
}

fn limit_row(index: usize, limit: &Limit, now: &DateTime<Local>) -> Div {
    let left = limit.left_percent();
    let (words_color, bar_color) = if limit.is_low() {
        (theme::orange(), theme::orange())
    } else {
        (theme::text(), theme::text_soft())
    };
    div()
        .debug_selector(move || format!("plan-limit-{index}"))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(8.))
                .child(div().min_w_0().truncate().child(limit.title(now)))
                .child(
                    div()
                        .flex_none()
                        .text_color(words_color)
                        .child(format!("{left}% left")),
                ),
        )
        .child(
            div().h(px(3.)).rounded_full().bg(theme::ink(0.12)).child(
                div()
                    .h_full()
                    .w(relative(left as f32 / 100.))
                    .rounded_full()
                    .bg(bar_color),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_report_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(&dir.path().join("app-settings.json"));
        assert!(load_cached(&path).is_empty());
        let report: UsageReport = serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "claude", "account": null, "plan": "Claude Pro", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null,
                "primary": { "usedPercent": 9, "windowMinutes": 300, "resetsAt": null },
                "secondary": { "usedPercent": 99, "windowMinutes": 10080, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .unwrap();
        save_cached(&path, &report);
        let loaded = load_cached(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].provider, Provider::Claude);
        assert_eq!(loaded[0].plan, "Pro");
        let model = Provider::Claude.model_named("Opus 5.6").unwrap();
        let (session, weekly) = loaded[0].limits_for(model);
        assert_eq!(session.unwrap().left_percent(), 91);
        assert_eq!(weekly.unwrap().left_percent(), 1);
    }

    #[test]
    fn antigravity_uses_the_selected_makers_session_and_weekly_limits() {
        let bucket = |name: Option<&str>, used| {
            serde_json::json!({
                "limitId": "models", "name": name,
                "primary": {"usedPercent": used, "windowMinutes": 300},
                "secondary": {"usedPercent": used, "windowMinutes": 10080}
            })
        };
        let report = serde_json::from_value(serde_json::json!({ "accounts": [{
            "provider": "antigravity", "allowance": { "state": "allowed" },
            "buckets": [bucket(Some("Gemini Models"), 100), bucket(Some("Claude Models"), 25)],
            "readAt": "2026-12-12T20:50:11.831Z"
        }]}))
        .unwrap();
        let mut plan = subscriptions(&report).remove(0);
        let agy = Provider::Antigravity;
        let opus = agy.model_known_as("claude-opus-5-5");
        let neon = agy.custom_or_listed("gemini-4-neon", "Gemini Neon");
        for (model, group, left) in [(opus, "Claude Models", 75), (neon, "Gemini Models", 0)] {
            let (session, weekly) = plan.limits_for(model);
            for (limit, period) in [(session, FIVE_HOURS), (weekly, WEEKLY)] {
                let limit = limit.unwrap();
                assert_eq!(limit.label(), format!("{period} {group}"));
                assert_eq!(limit.left_percent(), left);
            }
        }
        let other = agy.model_known_as("grok");
        assert_eq!(plan.limits_for(other), (None, None));
        let generic = serde_json::from_value(bucket(None, 40)).unwrap();
        plan.limits.splice(0..0, limits(&generic));
        assert_eq!(plan.limits_for(other).0.unwrap().left_percent(), 60);
        assert_eq!(plan.limits_for(opus).0.unwrap().left_percent(), 75);
    }

    #[test]
    fn only_the_accounts_the_engine_reports_are_shown_with_their_own_plan() {
        let report: UsageReport = serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "codex", "account": "a", "plan": "free", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "codex", "name": null, "reached": null, "secondary": null,
                "primary": { "usedPercent": 13, "windowMinutes": 43200, "resetsAt": "2026-12-28T04:37:36.000Z" } }],
              "readAt": "2026-12-12T20:50:11.831Z" },
            { "provider": "claude", "account": null, "plan": "Claude Pro", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null,
                "primary": { "usedPercent": 9, "windowMinutes": 300, "resetsAt": null },
                "secondary": { "usedPercent": 99, "windowMinutes": 10080, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" },
            { "provider": "claude", "account": null, "plan": null,
              "allowance": { "state": "unavailable", "reason": "not signed in" },
              "buckets": [], "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .unwrap();
        let shown = subscriptions(&report);
        let summary: Vec<_> = shown
            .iter()
            .map(|entry| {
                let limits: Vec<_> = entry
                    .limits
                    .iter()
                    .map(|limit| (limit.period.as_str(), (limit.used * 100.).round() as i32))
                    .collect();
                (entry.provider, entry.plan.as_str(), limits)
            })
            .collect();
        assert_eq!(
            summary,
            [
                (Provider::OpenAi, "Free", vec![("Monthly", 13)]),
                (Provider::Claude, "Pro", vec![("5-hour", 9), ("Weekly", 99)]),
            ]
        );
        assert_eq!(shown[1].limits[1].left_percent(), 1);
    }

    #[test]
    fn a_reset_is_named_by_its_time_then_its_day_then_its_date() {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).expect("a time");
        let now = at("2026-12-25T13:00:00Z");
        for (reset, words) in [
            ("2026-12-25T16:20:00Z", "4:20 PM"),
            ("2026-12-26T09:05:00Z", "9:05 AM"),
            ("2026-12-28T09:00:00Z", "Monday"),
            ("2027-01-01T13:00:00Z", "Jan 1"),
        ] {
            assert_eq!(reset_time(&at(reset), &now), words);
        }
        assert_eq!(resume_time(&at("2026-12-25T16:20:00Z"), &now), "at 4:20 PM");
        assert_eq!(resume_time(&at("2026-12-28T09:00:00Z"), &now), "Monday");
    }

    #[test]
    fn a_blocked_plan_is_out_until_its_last_spent_limit_resets() {
        let now = SystemTime::now();
        let in_minutes = |minutes: u64| Some(now + std::time::Duration::from_secs(minutes * 60));
        let limit = |used, resets_at| Limit {
            group: Group::All,
            period: "5-hour".into(),
            used,
            resets_at,
        };
        let mut plan = Subscription {
            provider: Provider::Claude,
            plan: "Max".into(),
            blocked: true,
            limits: vec![
                limit(1., in_minutes(5)),
                limit(1., in_minutes(90)),
                limit(0.4, in_minutes(900)),
            ],
        };
        let outage = plan.outage(now).expect("nothing is left");
        assert_eq!(outage.resets_at, in_minutes(90));
        let later = now + std::time::Duration::from_secs(91 * 60);
        assert!(plan.outage(later).is_none(), "the reading is too old");
        plan.blocked = false;
        assert!(plan.outage(now).is_none());
    }

    #[test]
    fn a_reset_that_is_unknown_or_over_is_left_out() {
        let now = Local::now();
        let mut limit = Limit {
            group: Group::All,
            period: "5-hour".into(),
            used: 0.4,
            resets_at: None,
        };
        assert_eq!(limit.title(&now), "5-hour");
        limit.resets_at = Some((now - TimeDelta::minutes(1)).into());
        assert_eq!(limit.title(&now), "5-hour");
        let soon = now + TimeDelta::minutes(5);
        limit.resets_at = Some(soon.into());
        assert_eq!(
            limit.title(&now),
            format!("5-hour, resets {}", soon.format("%-I:%M %p"))
        );
    }
}
