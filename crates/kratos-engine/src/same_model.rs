use chrono::NaiveDate;
use kratos_protocol::{AccountUsage, Allowance, OfferedModel, Provider};

use crate::scheduler::spent_window;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanonicalModel {
    ClaudeOpus46,
    ClaudeSonnet46,
    ClaudeOpus45,
    ClaudeSonnet45,
    ClaudeHaiku45,
}

fn without_suffix(id: &str) -> &str {
    if let Some(base) = id.strip_suffix("-thinking") {
        return base;
    }
    match id.rsplit_once('-') {
        Some((base, date))
            if date.len() == 8 && NaiveDate::parse_from_str(date, "%Y%m%d").is_ok() =>
        {
            base
        }
        _ => id,
    }
}

pub(crate) fn canonical_model(provider: Provider, model: &str) -> Option<CanonicalModel> {
    if provider == Provider::Codex {
        return None;
    }
    match without_suffix(&model.to_ascii_lowercase()) {
        "claude-opus-4-6" => Some(CanonicalModel::ClaudeOpus46),
        "claude-sonnet-4-6" => Some(CanonicalModel::ClaudeSonnet46),
        "claude-opus-4-5" => Some(CanonicalModel::ClaudeOpus45),
        "claude-sonnet-4-5" => Some(CanonicalModel::ClaudeSonnet45),
        "claude-haiku-4-5" => Some(CanonicalModel::ClaudeHaiku45),
        _ => None,
    }
}

pub(crate) fn matching_offered_model(
    provider: Provider,
    target: CanonicalModel,
    offered: &[OfferedModel],
) -> Option<&OfferedModel> {
    offered
        .iter()
        .find(|model| canonical_model(provider, &model.id) == Some(target))
}

pub(crate) fn fallback_providers(from: Provider) -> &'static [Provider] {
    match from {
        Provider::Claude => &[Provider::Antigravity],
        Provider::Antigravity => &[Provider::Claude],
        Provider::Codex => &[],
    }
}

fn applies_to(limit: &str, model: &str) -> bool {
    match limit {
        "unified" | "five_hour" | "seven_day" => true,
        "seven_day_opus" => model.starts_with("claude-opus-") || model == "opus",
        "seven_day_sonnet" => model.starts_with("claude-sonnet-") || model == "sonnet",
        _ => false,
    }
}

pub(crate) fn antigravity_bucket_for(model: &str) -> Option<&'static str> {
    match model.to_ascii_lowercase().split_once('-') {
        Some(("claude", _)) => Some("Claude Models"),
        Some(("gemini", _)) => Some("Gemini Models"),
        _ => None,
    }
}

pub(crate) fn provider_has_quota_for(
    provider: Provider,
    model: &str,
    account: &AccountUsage,
) -> bool {
    if account.provider != provider || account.allowance != Allowance::Allowed {
        return false;
    }
    if provider == Provider::Antigravity {
        let group = antigravity_bucket_for(model);
        return account
            .buckets
            .iter()
            .find(|bucket| Some(bucket.limit_id.as_str()) == group)
            .is_some_and(|bucket| spent_window(bucket).is_none());
    }
    let model = model.to_ascii_lowercase();
    account
        .buckets
        .iter()
        .filter(|bucket| applies_to(&bucket.limit_id, &model))
        .all(|bucket| spent_window(bucket).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Provider::{Antigravity, Claude, Codex};
    use kratos_protocol::{Timestamp, UsageBucket, UsageWindow};

    #[test]
    fn only_known_versions_match_across_providers() {
        for id in [
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "claude-opus-4-5",
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
        ] {
            let target = canonical_model(Claude, id).unwrap();
            let thinking = format!("{id}-thinking");
            assert_eq!(canonical_model(Antigravity, &thinking), Some(target));
            assert_eq!(
                canonical_model(Claude, &format!("{}-20251001", id.to_uppercase())),
                Some(target)
            );
            assert_eq!(canonical_model(Codex, id), None);
        }
        for unknown in [
            "gpt-5.4",
            "gemini-4-neon",
            "custom",
            "",
            "claude-opus-4-6-custom",
            "claude-opus-4-6-20251301",
            "sonnet",
        ] {
            assert_eq!(canonical_model(Claude, unknown), None);
            assert_eq!(canonical_model(Antigravity, unknown), None);
        }
    }

    #[test]
    fn returns_only_the_offered_id_for_the_same_version() {
        let offered = ["claude-sonnet-4-5", "CLAUDE-sonnet-4-6-thinking"].map(|id| OfferedModel {
            id: id.into(),
            name: id.into(),
            efforts: vec![],
        });
        assert_eq!(
            matching_offered_model(Antigravity, CanonicalModel::ClaudeSonnet46, &offered),
            Some(&offered[1])
        );
        assert!(matching_offered_model(Claude, CanonicalModel::ClaudeOpus46, &offered).is_none());
    }

    fn bucket(id: &str, used_percent: i32) -> UsageBucket {
        UsageBucket {
            limit_id: id.into(),
            name: None,
            reached: None,
            secondary: None,
            primary: Some(UsageWindow {
                used_percent,
                window_minutes: None,
                resets_at: None,
            }),
        }
    }

    fn usage(provider: Provider, buckets: Vec<UsageBucket>) -> AccountUsage {
        AccountUsage {
            provider,
            allowance: Allowance::Allowed,
            buckets,
            read_at: Timestamp::now().unwrap(),
            account: None,
            plan: None,
        }
    }

    #[test]
    fn antigravity_buckets_go_by_the_model_family() {
        for (model, bucket) in [
            ("claude-opus-4-6-thinking", Some("Claude Models")),
            ("CLAUDE-sonnet-5-5", Some("Claude Models")),
            ("gemini-4-neon", Some("Gemini Models")),
            ("claude", None),
            ("gpt-5.4", None),
            ("", None),
        ] {
            assert_eq!(antigravity_bucket_for(model), bucket, "{model}");
        }
    }

    #[test]
    fn antigravity_requires_the_specific_group_to_be_available() {
        let mut account = usage(
            Antigravity,
            vec![bucket("Gemini Models", 100), bucket("Claude Models", 50)],
        );
        let opus = "claude-opus-4-6-thinking";
        assert!(provider_has_quota_for(Antigravity, opus, &account));
        assert!(!provider_has_quota_for(
            Antigravity,
            "gemini-4-neon",
            &account
        ));
        assert!(!provider_has_quota_for(
            Antigravity,
            "other-model",
            &account
        ));
        account.buckets[0] = bucket("Gemini Models", 50);
        account.buckets[1].reached = Some("weekly".into());
        assert!(!provider_has_quota_for(Antigravity, opus, &account));
        account.buckets[1] = bucket("Claude Models", 100);
        assert!(!provider_has_quota_for(Antigravity, opus, &account));
        account.buckets.pop();
        assert!(!provider_has_quota_for(Antigravity, opus, &account));
    }

    #[test]
    fn checks_shared_and_model_specific_windows() {
        let mut account = usage(Claude, vec![bucket("seven_day_opus", 100)]);
        assert!(!provider_has_quota_for(Claude, "claude-opus-4-6", &account));
        assert!(provider_has_quota_for(
            Claude,
            "claude-sonnet-4-6",
            &account
        ));
        let mut unified = bucket("unified", 40);
        unified.secondary = bucket("weekly", 100).primary;
        account.buckets.push(unified);
        assert!(!provider_has_quota_for(
            Claude,
            "claude-sonnet-4-6",
            &account
        ));
    }
}
