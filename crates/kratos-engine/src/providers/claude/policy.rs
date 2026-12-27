use kratos_protocol::{AskReason, Permission, SavedToolRule, ThreadSettings, ToolRule};

use crate::providers::tool_rules::{asked_by, settings_under};
use crate::providers::writes;
pub(super) use crate::providers::writes::Destination;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    OwnCrewPlan,
    File(Destination),
    Command { flagged: bool },
    Read,
    Fetch,
    ProtectedRead,
    Free,
    Unchecked,
    Question,
    ExitPlan,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Allow,
    Ask(AskReason),
    Question,
    Deny,
    Block { tool: String },
}

pub(super) fn decide_under_rule(
    settings: &ThreadSettings,
    action: Action,
    saved: Option<&SavedToolRule>,
) -> Decision {
    let Some(saved) = saved.filter(|_| action != Action::OwnCrewPlan) else {
        return decide(settings, action);
    };
    let is_allowed_by_name =
        action == Action::Unchecked && saved.rule == ToolRule::Allow && !settings.plan_mode;
    if is_allowed_by_name {
        return Decision::Allow;
    }
    match (
        decide(&settings_under(settings, saved.rule), action),
        saved.rule,
    ) {
        (Decision::Deny, _) => Decision::Deny,
        (_, ToolRule::Block) => Decision::Block {
            tool: saved.tool.clone(),
        },
        (Decision::Allow, ToolRule::Ask) => Decision::Ask(asked_by(saved)),
        (decision, _) => decision,
    }
}

pub(super) fn decide(settings: &ThreadSettings, action: Action) -> Decision {
    match action {
        Action::Question => Decision::Question,
        Action::Free | Action::OwnCrewPlan => Decision::Allow,
        Action::Invalid => Decision::Deny,
        _ if settings.runs_without_asking() => Decision::Allow,
        Action::Unchecked => Decision::Ask(AskReason::Unchecked),
        Action::File(destination) => {
            writes::asks(settings, destination).map_or(Decision::Allow, Decision::Ask)
        }
        Action::ProtectedRead
        | Action::ExitPlan
        | Action::Command { .. }
        | Action::Read
        | Action::Fetch => decide_mode(settings, action),
    }
}

fn decide_mode(settings: &ThreadSettings, action: Action) -> Decision {
    match (action, settings.plan_mode, settings.permission) {
        (Action::ProtectedRead, _, _) => Decision::Deny,
        (Action::ExitPlan, true, _) => Decision::Deny,
        (Action::Command { flagged: true }, _, _) => Decision::Ask(AskReason::Dangerous),
        (Action::Read, true, _) | (_, true, Permission::FullAccess) => Decision::Allow,
        (_, true, _) | (_, _, Permission::AskMe) => Decision::Ask(AskReason::AskEveryAction),
        _ => Decision::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_permission_and_plan_mode_obeys_the_complete_tool_table() {
        for permission in Permission::ALL {
            for plan_mode in [false, true] {
                assert_policy_row(permission, plan_mode);
            }
        }
    }

    fn assert_policy_row(permission: Permission, plan_mode: bool) {
        let settings = ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        };
        let (ordinary, read, protected_read, exit_plan) = expected_row(permission, plan_mode);
        assert_eq!(decide(&settings, Action::Read), read);
        assert_eq!(decide(&settings, Action::Free), Decision::Allow);
        assert_eq!(
            decide(&settings, Action::File(Destination::Inside)),
            ordinary
        );
        let looks_around = if permission == Permission::FullAccess {
            Decision::Allow
        } else {
            ordinary
        };
        for action in [Action::Fetch, Action::Command { flagged: false }] {
            assert_eq!(decide(&settings, action), looks_around);
        }
        assert_eq!(decide(&settings, Action::Question), Decision::Question);
        assert_eq!(decide(&settings, Action::Invalid), Decision::Deny);
        assert_eq!(decide(&settings, Action::ProtectedRead), protected_read);
        let runs_all = settings.runs_without_asking();
        let below_full_access = |why| {
            if runs_all {
                Decision::Allow
            } else {
                Decision::Ask(why)
            }
        };
        assert_eq!(
            decide(&settings, Action::Unchecked),
            below_full_access(AskReason::Unchecked)
        );
        assert_eq!(
            decide(
                &settings,
                Action::File(Destination::Protected("credentials".into()))
            ),
            below_full_access(AskReason::ProtectedFolder {
                path: "credentials".into()
            })
        );
        assert_eq!(
            decide(&settings, Action::Command { flagged: true }),
            below_full_access(AskReason::Dangerous)
        );
        assert_eq!(decide(&settings, Action::ExitPlan), exit_plan);
    }

    #[test]
    fn a_tool_rule_holds_in_every_permission() {
        let ruled = Decision::Ask(AskReason::ToolRule {
            tool: "a tool".to_owned(),
        });
        let blocked = Decision::Block {
            tool: "a tool".to_owned(),
        };
        let dangerous = Decision::Ask(AskReason::Dangerous);
        let (plain, flagged) = (
            Action::Command { flagged: false },
            Action::Command { flagged: true },
        );
        for (permission, action, rule, expected) in [
            (Permission::AskMe, &plain, ToolRule::Allow, Decision::Allow),
            (Permission::AskMe, &flagged, ToolRule::Allow, dangerous),
            (
                Permission::AskMe,
                &Action::Unchecked,
                ToolRule::Allow,
                Decision::Allow,
            ),
            (Permission::AskMe, &plain, ToolRule::Block, blocked.clone()),
            (
                Permission::ApproveForMe,
                &plain,
                ToolRule::Ask,
                ruled.clone(),
            ),
            (
                Permission::ApproveForMe,
                &Action::ProtectedRead,
                ToolRule::Allow,
                Decision::Deny,
            ),
            (Permission::FullAccess, &flagged, ToolRule::Ask, ruled),
            (
                Permission::FullAccess,
                &Action::Question,
                ToolRule::Block,
                blocked.clone(),
            ),
            (Permission::FullAccess, &plain, ToolRule::Block, blocked),
            (
                Permission::FullAccess,
                &Action::OwnCrewPlan,
                ToolRule::Block,
                Decision::Allow,
            ),
        ] {
            let settings = ThreadSettings {
                permission,
                plan_mode: false,
                ..ThreadSettings::default()
            };
            let saved = SavedToolRule {
                tool: "a tool".to_owned(),
                rule,
            };
            assert_eq!(
                decide_under_rule(&settings, action.clone(), Some(&saved)),
                expected,
                "{permission:?} {rule:?} {action:?}"
            );
        }
    }

    #[test]
    fn allowing_a_tool_never_skips_the_ask_in_plan_mode() {
        let settings = ThreadSettings {
            permission: Permission::AskMe,
            plan_mode: true,
            ..ThreadSettings::default()
        };
        let allow = SavedToolRule {
            tool: "commands".to_owned(),
            rule: ToolRule::Allow,
        };
        for action in [Action::Command { flagged: false }, Action::Unchecked] {
            let decision = decide_under_rule(&settings, action.clone(), Some(&allow));
            assert!(matches!(decision, Decision::Ask(_)), "{action:?}");
        }
    }

    fn expected_row(
        permission: Permission,
        plan_mode: bool,
    ) -> (Decision, Decision, Decision, Decision) {
        let ordinary = if permission == Permission::AskMe || plan_mode {
            Decision::Ask(AskReason::AskEveryAction)
        } else {
            Decision::Allow
        };
        let read = if plan_mode || permission != Permission::AskMe {
            Decision::Allow
        } else {
            Decision::Ask(AskReason::AskEveryAction)
        };
        let protected = if permission == Permission::FullAccess && !plan_mode {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let exit_plan = if plan_mode {
            Decision::Deny
        } else {
            ordinary.clone()
        };
        (ordinary, read, protected, exit_plan)
    }
}
