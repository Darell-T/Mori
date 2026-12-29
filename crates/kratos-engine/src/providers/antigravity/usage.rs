use std::ffi::OsString;
use std::process::Stdio;
use std::time::Duration;

use kratos_process::OwnedChild;
use kratos_process::output::read_tail;
use kratos_protocol::{AccountUsage, Allowance, OfferedModel, Timestamp, UsageBucket, UsageWindow};
use serde::Deserialize;
use tokio::process::Command;

use super::{AntigravitySettings, PROVIDER, models};

const READ_TIMEOUT: Duration = Duration::from_secs(10);
const LARGEST_ANSWER_BYTES: usize = 256 * 1024;
const FIVE_HOURS_IN_MINUTES: i64 = 5 * 60;
const WEEK_IN_MINUTES: i64 = 7 * 24 * 60;
const LIMIT_REACHED: &str = "rate_limit_reached";

#[derive(Deserialize)]
struct Answer {
    command: AnsweredCommand,
}

#[derive(Deserialize)]
struct AnsweredCommand {
    data: UsageData,
}

#[derive(Deserialize)]
struct UsageData {
    groups: Vec<ModelGroup>,
}

#[derive(Deserialize)]
struct ModelGroup {
    name: String,
    buckets: Vec<GroupWindow>,
}

#[derive(Deserialize)]
struct GroupWindow {
    window: String,
    remaining_fraction: f64,
    reset_time: Option<Timestamp>,
}

pub(super) async fn read_usage(
    settings: &AntigravitySettings,
    now: Timestamp,
) -> Result<AccountUsage, String> {
    let answer = ask_agy(settings, &settings.usage_args, "usage").await?;
    account_usage(&answer, now)
}

pub(super) async fn read_models(
    settings: &AntigravitySettings,
) -> Result<Vec<OfferedModel>, String> {
    let answer = ask_agy(settings, &settings.models_args, "models").await?;
    Ok(models::offered(&String::from_utf8_lossy(&answer)))
}

async fn ask_agy(
    settings: &AntigravitySettings,
    args: &[OsString],
    subject: &str,
) -> Result<Vec<u8>, String> {
    tokio::time::timeout(READ_TIMEOUT, answer_of(settings, args, subject))
        .await
        .map_err(|_| format!("Antigravity took too long to report its {subject}"))?
}

async fn answer_of(
    settings: &AntigravitySettings,
    args: &[OsString],
    subject: &str,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new(&settings.program);
    command
        .args(args)
        .env("BROWSER", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (name, value) in &settings.env_set {
        command.env(name, value);
    }
    let failed =
        |error: std::io::Error| format!("Kratos could not read Antigravity's {subject}: {error}");
    let mut child = OwnedChild::spawn(command).map_err(failed)?;
    let answer = match child.take_stdout() {
        Some(stdout) => read_tail(stdout, LARGEST_ANSWER_BYTES).await,
        None => Vec::new(),
    };
    let status = child.wait().await.map_err(failed)?;
    if status.success() {
        Ok(answer)
    } else {
        Err(format!(
            "Antigravity could not report its {subject} ({status}). Check that it is signed in"
        ))
    }
}

fn account_usage(answer: &[u8], now: Timestamp) -> Result<AccountUsage, String> {
    let answer: Answer = serde_json::from_slice(answer)
        .map_err(|error| format!("Kratos could not understand Antigravity's usage: {error}"))?;
    let buckets: Vec<UsageBucket> = answer.command.data.groups.iter().map(bucket).collect();
    let every_group_is_spent =
        !buckets.is_empty() && buckets.iter().all(|bucket| bucket.reached.is_some());
    Ok(AccountUsage {
        provider: PROVIDER,
        account: None,
        plan: None,
        allowance: if every_group_is_spent {
            Allowance::Blocked
        } else {
            Allowance::Allowed
        },
        buckets,
        read_at: now,
    })
}

fn bucket(group: &ModelGroup) -> UsageBucket {
    let mut windows = group.buckets.iter().map(window);
    let is_spent = group
        .buckets
        .iter()
        .any(|window| window.remaining_fraction <= 0.0);
    UsageBucket {
        limit_id: group.name.clone(),
        name: Some(group.name.clone()),
        primary: windows.next(),
        secondary: windows.next(),
        reached: is_spent.then(|| LIMIT_REACHED.to_owned()),
    }
}

fn window(window: &GroupWindow) -> UsageWindow {
    UsageWindow {
        used_percent: used_percent(window.remaining_fraction),
        window_minutes: match window.window.as_str() {
            "5h" => Some(FIVE_HOURS_IN_MINUTES),
            "weekly" => Some(WEEK_IN_MINUTES),
            _ => None,
        },
        resets_at: window.reset_time.clone(),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is clamped to 0 through 100 first"
)]
fn used_percent(remaining_fraction: f64) -> i32 {
    let used = ((1.0 - remaining_fraction) * 100.0).clamp(0.0, 100.0);
    if remaining_fraction > 0.0 {
        used.round().min(99.0) as i32
    } else {
        100
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(groups: serde_json::Value) -> Result<AccountUsage, String> {
        let answer = json!({ "command": { "name": "usage", "data": { "groups": groups } } });
        account_usage(answer.to_string().as_bytes(), Timestamp::now().unwrap())
    }

    fn group(name: &str, five_hours: f64) -> serde_json::Value {
        json!({ "name": name, "buckets": [
            { "window": "5h", "remaining_fraction": five_hours, "reset_time": "2035-01-15T14:00:00Z" },
            { "window": "weekly", "remaining_fraction": 0.5, "reset_time": "2035-01-20T14:00:00Z" },
        ]})
    }

    #[test]
    fn one_spent_model_group_does_not_block_the_other() {
        let usage = read(json!([
            group("Gemini Models", 0.0),
            group("Claude Models", 0.75)
        ]))
        .unwrap();

        assert_eq!(usage.allowance, Allowance::Allowed);
        assert!(usage.buckets[0].reached.is_some());
        let open = &usage.buckets[1];
        assert_eq!(open.reached, None);
        let five_hours = open.primary.as_ref().unwrap();
        assert_eq!(five_hours.used_percent, 25);
        assert_eq!(five_hours.window_minutes, Some(300));
        assert_eq!(
            five_hours.resets_at.as_ref().unwrap().as_str(),
            "2035-01-15T14:00:00Z"
        );
        assert_eq!(
            open.secondary.as_ref().unwrap().window_minutes,
            Some(10_080)
        );
    }

    #[test]
    fn a_nearly_spent_limit_never_reads_as_spent() {
        assert_eq!(used_percent(0.001), 99);
        assert_eq!(used_percent(0.0), 100);
        assert_eq!(used_percent(1.0), 0);
    }

    #[test]
    fn an_answer_in_another_shape_is_an_error() {
        assert!(account_usage(b"please sign in", Timestamp::now().unwrap()).is_err());
    }
}
