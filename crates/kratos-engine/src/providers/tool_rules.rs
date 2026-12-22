use kratos_protocol::{AskReason, Permission, SavedToolRule, ThreadSettings, ToolKind, ToolRule};

pub(super) fn rule_for<'a>(
    saved: &'a [SavedToolRule],
    tool: &str,
    kind: Option<ToolKind>,
) -> Option<&'a SavedToolRule> {
    let named = |name: &str| {
        saved
            .iter()
            .find(|rule| rule.tool.eq_ignore_ascii_case(name))
    };
    named(tool).or_else(|| kind.and_then(|kind| named(kind.as_str())))
}

pub(super) fn settings_under(settings: &ThreadSettings, rule: ToolRule) -> ThreadSettings {
    let permission = match rule {
        ToolRule::Allow => settings.permission.max(Permission::ApproveForMe),
        ToolRule::Ask | ToolRule::Block => settings.permission,
    };
    ThreadSettings {
        permission,
        ..settings.clone()
    }
}

pub(super) fn asked_by(rule: &SavedToolRule) -> AskReason {
    AskReason::ToolRule {
        tool: rule.tool.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(tool: &str, rule: ToolRule) -> SavedToolRule {
        SavedToolRule {
            tool: tool.to_owned(),
            rule,
        }
    }

    #[test]
    fn a_rule_for_the_exact_tool_wins_over_the_rule_for_its_kind() {
        let rules = [
            saved("web", ToolRule::Block),
            saved("websearch", ToolRule::Allow),
        ];
        let rule = |tool, kind| rule_for(&rules, tool, kind).map(|saved| saved.rule);

        assert_eq!(
            rule("WebSearch", Some(ToolKind::Web)),
            Some(ToolRule::Allow)
        );
        assert_eq!(rule("WebFetch", Some(ToolKind::Web)), Some(ToolRule::Block));
        assert_eq!(rule("Bash", Some(ToolKind::Commands)), None);
        assert_eq!(rule("mcp__github__create_issue", None), None);
    }

    #[test]
    fn allowing_a_tool_lifts_ask_me_but_never_reaches_full_access() {
        for (from, expected) in [
            (Permission::AskMe, Permission::ApproveForMe),
            (Permission::ApproveForMe, Permission::ApproveForMe),
            (Permission::FullAccess, Permission::FullAccess),
        ] {
            let settings = ThreadSettings {
                permission: from,
                plan_mode: true,
                ..ThreadSettings::default()
            };
            let lifted = settings_under(&settings, ToolRule::Allow);
            assert_eq!(lifted.permission, expected);
            assert!(lifted.plan_mode);
        }
    }
}
