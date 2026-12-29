use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::{
    provider::Provider,
    usage::{Limit, Subscription},
};

const NEARLY_OUT_PERCENT: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedAlert {
    provider: Provider,
    period: String,
    resets_at: Option<SystemTime>,
}

impl ClosedAlert {
    fn is_about(&self, provider: Provider, limit: &Limit) -> bool {
        self.provider == provider && self.period == limit.label()
    }

    fn has_reset(&self, now: SystemTime) -> bool {
        self.resets_at.is_some_and(|at| at <= now)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ClosedAlerts(Vec<ClosedAlert>);

impl ClosedAlerts {
    pub(crate) fn close(&mut self, provider: Provider, limit: &Limit) {
        self.0.retain(|closed| !closed.is_about(provider, limit));
        self.0.push(ClosedAlert {
            provider,
            period: limit.label(),
            resets_at: limit.resets_at,
        });
    }

    pub(crate) fn forget_recovered(&mut self, subscriptions: &[Subscription]) {
        self.0.retain(|closed| {
            !subscriptions.iter().any(|subscription| {
                subscription.limits.iter().any(|limit| {
                    closed.is_about(subscription.provider, limit) && !is_nearly_out(limit)
                })
            })
        });
    }

    fn contains(&self, provider: Provider, limit: &Limit, now: SystemTime) -> bool {
        self.0
            .iter()
            .any(|closed| closed.is_about(provider, limit) && !closed.has_reset(now))
    }
}

fn is_nearly_out(limit: &Limit) -> bool {
    limit.left_percent() <= NEARLY_OUT_PERCENT
}

pub(crate) fn nearly_out<'a>(
    subscription: &'a Subscription,
    closed: &ClosedAlerts,
    now: SystemTime,
) -> Option<&'a Limit> {
    subscription
        .limits
        .iter()
        .filter(|limit| is_nearly_out(limit) && limit.resets_at.is_none_or(|at| at > now))
        .filter(|limit| !closed.contains(subscription.provider, limit, now))
        .min_by_key(|limit| limit.left_percent())
}

pub(crate) fn nearly_out_title(provider: Provider, limit: &Limit) -> String {
    let label = limit.label();
    let mut letters = label.chars();
    let period: String = letters
        .next()
        .map(|first| first.to_lowercase().chain(letters).collect())
        .unwrap_or_default();
    format!(
        "{}% of your {period} {} limit left",
        limit.left_percent(),
        provider.name()
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn limit(period: &str, used: f32, resets_at: Option<SystemTime>) -> Limit {
        Limit {
            group: crate::usage::Group::All,
            period: period.to_owned(),
            used,
            resets_at,
        }
    }

    fn claude(limits: Vec<Limit>) -> Subscription {
        Subscription {
            provider: Provider::Claude,
            plan: "Max".into(),
            blocked: false,
            limits,
        }
    }

    #[test]
    fn the_limit_with_the_least_left_is_named_from_ten_percent_down() {
        let now = SystemTime::now();
        let closed = ClosedAlerts::default();
        let calm = claude(vec![limit("5-hour", 0.89, None)]);
        assert_eq!(nearly_out(&calm, &closed, now), None);
        let low = claude(vec![
            limit("Weekly", 0.9, None),
            limit("5-hour", 0.92, None),
        ]);
        let found = nearly_out(&low, &closed, now).expect("a limit is nearly out");
        assert_eq!(
            nearly_out_title(Provider::Claude, found),
            "8% of your 5-hour Claude limit left"
        );
    }

    #[test]
    fn a_reading_from_before_the_reset_warns_about_nothing() {
        let now = SystemTime::now();
        let old = claude(vec![limit("5-hour", 0.95, Some(now - HOUR))]);
        assert_eq!(nearly_out(&old, &ClosedAlerts::default(), now), None);
    }

    #[test]
    fn closing_one_model_groups_alert_leaves_the_other_visible() {
        let mut gemini = limit("5-hour", 1., None);
        gemini.group = crate::usage::Group::Named("Gemini Models".into());
        let mut opus = limit("5-hour", 0.95, None);
        opus.group = crate::usage::Group::Named("Claude Models".into());
        let mut closed = ClosedAlerts::default();
        closed.close(Provider::Antigravity, &gemini);
        let plan = Subscription {
            provider: Provider::Antigravity,
            plan: "Pro".into(),
            blocked: false,
            limits: vec![gemini, opus],
        };
        let found = nearly_out(&plan, &closed, SystemTime::now()).unwrap();
        assert_eq!(found.label(), "5-hour Claude Models");
    }

    #[test]
    fn a_closed_alert_stays_closed_until_that_limit_resets() {
        let now = SystemTime::now();
        let low = |resets_at| claude(vec![limit("5-hour", 0.92, Some(resets_at))]);
        let mut closed = ClosedAlerts::default();
        closed.close(Provider::Claude, &low(now + HOUR).limits[0]);
        let a_minute_later = low(now + HOUR + Duration::from_secs(60));
        assert_eq!(nearly_out(&a_minute_later, &closed, now), None);
        let next_window = low(now + HOUR * 6);
        assert!(nearly_out(&next_window, &closed, now + HOUR * 2).is_some());
    }

    #[test]
    fn a_limit_that_recovered_can_warn_again() {
        let now = SystemTime::now();
        let low = claude(vec![limit("5-hour", 0.95, None)]);
        let mut closed = ClosedAlerts::default();
        closed.close(Provider::Claude, &low.limits[0]);
        closed.forget_recovered(std::slice::from_ref(&low));
        assert_eq!(nearly_out(&low, &closed, now), None);
        closed.forget_recovered(&[claude(vec![limit("5-hour", 0.1, None)])]);
        assert!(nearly_out(&low, &closed, now).is_some());
    }
}
