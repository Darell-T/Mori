use gpui::{
    AnyElement, Div, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_base::input::TextareaState;
use kratos_protocol::{RequiredText, SavedToolRule, SetToolRule, ToolKind, ToolRule};

use crate::{
    settings_page::{Change, OnChange, on_pick, option_button, row as row_of, section, segmented},
    text_box::TextBox,
    theme, ui,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToolRuleList {
    Unavailable,
    NotLoaded {
        problem: SharedString,
    },
    Loaded(Vec<SavedToolRule>),
    NotSaved {
        saved: Vec<SavedToolRule>,
        problem: SharedString,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolRuleChange {
    Set { row: usize, rule: Option<ToolRule> },
    AddTyped(ToolRule),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToolRow {
    tool: SharedString,
    title: SharedString,
    detail: &'static str,
    rule: Option<ToolRule>,
}

impl ToolRuleList {
    pub(crate) fn fail(&mut self, problem: &str) {
        let problem = SharedString::from(problem.to_owned());
        *self = match self.saved() {
            Some(saved) => Self::NotSaved {
                saved: saved.to_vec(),
                problem,
            },
            None => Self::NotLoaded { problem },
        };
    }

    fn saved(&self) -> Option<&[SavedToolRule]> {
        match self {
            Self::Loaded(saved) | Self::NotSaved { saved, .. } => Some(saved),
            Self::Unavailable | Self::NotLoaded { .. } => None,
        }
    }

    fn message(&self) -> Option<SharedString> {
        match self {
            Self::Unavailable => {
                Some("Kratos's engine isn't connected, so rules can't be shown.".into())
            }
            Self::NotLoaded { problem } => Some(format!("Rules didn't load: {problem}").into()),
            Self::NotSaved { problem, .. } => {
                Some(format!("That rule wasn't saved: {problem}").into())
            }
            Self::Loaded(_) => None,
        }
    }

    pub(crate) fn request(&self, change: ToolRuleChange, typed: &str) -> Option<SetToolRule> {
        let saved = self.saved()?;
        let (tool, rule) = match change {
            ToolRuleChange::Set { row, rule } => {
                (rows(saved).into_iter().nth(row)?.tool.to_string(), rule)
            }
            ToolRuleChange::AddTyped(rule) => (typed.to_owned(), Some(rule)),
        };
        Some(SetToolRule {
            tool: RequiredText::new(&tool)?,
            rule,
        })
    }
}

fn rows(saved: &[SavedToolRule]) -> Vec<ToolRow> {
    let is_kind =
        |rule: &SavedToolRule, kind: ToolKind| rule.tool.eq_ignore_ascii_case(kind.as_str());
    let kinds = ToolKind::ALL.into_iter().map(|kind| {
        let (title, detail) = described(kind);
        ToolRow {
            tool: kind.as_str().into(),
            title: title.into(),
            detail,
            rule: saved
                .iter()
                .find(|rule| is_kind(rule, kind))
                .map(|rule| rule.rule),
        }
    });
    let named = saved
        .iter()
        .filter(|rule| !ToolKind::ALL.iter().any(|&kind| is_kind(rule, kind)))
        .map(|rule| ToolRow {
            tool: rule.tool.clone().into(),
            title: rule.tool.clone().into(),
            detail: described_by_name(&rule.tool),
            rule: Some(rule.rule),
        });
    kinds.chain(named).collect()
}

fn described(kind: ToolKind) -> (&'static str, &'static str) {
    match kind {
        ToolKind::Commands => (
            "Run commands",
            "Codex runs simple read-only commands, like ls, without checking this.",
        ),
        ToolKind::Edits => (
            "Edit files",
            "Covers the edit tools, except Claude's own plan file. Antigravity edits files in the folder without checking this. A command can still change files.",
        ),
        ToolKind::Reads => (
            "Read files",
            "Claude checks this. Antigravity checks it only outside the folder. A command can still read files, and that is how Codex reads them.",
        ),
        ToolKind::Web => (
            "Use the web",
            "Claude and Antigravity check this. A command can still use the web, and Codex searches it without checking this.",
        ),
    }
}

fn described_by_name(tool: &str) -> &'static str {
    let is_codex_tool = ["shell", "apply_patch"]
        .iter()
        .any(|name| tool.eq_ignore_ascii_case(name));
    if is_codex_tool {
        "Codex only."
    } else {
        "Claude and Antigravity each have their own tool names. Codex checks rules by name only for shell and apply_patch."
    }
}

fn rule_name(rule: Option<ToolRule>) -> &'static str {
    match rule {
        None => "Default",
        Some(ToolRule::Allow) => "Allow",
        Some(ToolRule::Ask) => "Ask first",
        Some(ToolRule::Block) => "Block",
    }
}

pub(crate) fn tool_rules_section(
    list: &ToolRuleList,
    tool_name: &Entity<TextareaState>,
    on_change: &OnChange,
) -> Div {
    let mut content: Vec<AnyElement> = list.message().map(message).into_iter().collect();
    if let Some(saved) = list.saved() {
        let rows = rows(saved).into_iter().enumerate();
        content.extend(rows.map(|(index, row)| tool_row(index, row, on_change)));
        content.push(add_row(tool_name, on_change));
    }
    section(
        "Tool rules",
        "Your rules apply in every permission, but a Yolo agent that can run commands could still get around them. Default follows the thread's permission.",
        content,
    )
}

fn message(text: SharedString) -> AnyElement {
    div()
        .text_color(theme::text_muted())
        .child(text)
        .into_any_element()
}

fn tool_row(index: usize, row: ToolRow, on_change: &OnChange) -> AnyElement {
    let choices = std::iter::once(None).chain(ToolRule::ALL.map(Some));
    let buttons = choices.enumerate().map(|(choice, rule)| {
        let id = ("tool-rule", index * 4 + choice);
        option_button(id, rule == row.rule, div().child(rule_name(rule)))
            .on_click(on_pick(
                on_change,
                Change::ToolRule(ToolRuleChange::Set { row: index, rule }),
            ))
            .into_any_element()
    });
    row_of(
        row.title,
        row.detail,
        div()
            .debug_selector(move || format!("tool-rule-{index}"))
            .child(segmented(buttons)),
    )
}

fn add_row(tool_name: &Entity<TextareaState>, on_change: &OnChange) -> AnyElement {
    let buttons = ToolRule::ALL.map(|rule| {
        ui::pill_button(
            ("add-tool-rule", rule as usize),
            None,
            rule_name(Some(rule)),
        )
        .on_click(on_pick(
            on_change,
            Change::ToolRule(ToolRuleChange::AddTyped(rule)),
        ))
    });
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(theme::on_glass())
                .child(div().flex_1().child(TextBox::new(tool_name))),
        )
        .children(buttons)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::{AppContext as _, Context, Render, TestAppContext, Window};

    use super::*;
    use crate::settings_page::PAGE_WIDTH;

    struct RulesPreview {
        list: ToolRuleList,
        tool_name: Entity<TextareaState>,
    }

    impl Render for RulesPreview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let noop: OnChange = Rc::new(|_, _, _| {});
            div()
                .w(px(PAGE_WIDTH))
                .child(tool_rules_section(&self.list, &self.tool_name, &noop))
        }
    }

    #[gpui::test]
    fn the_choices_of_every_row_stay_on_one_line_inside_the_page(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|window, cx| RulesPreview {
            list: ToolRuleList::Loaded(vec![saved(
                "mcp__a_server_with_a_long_name__a_tool_with_an_even_longer_name",
                ToolRule::Ask,
            )]),
            tool_name: cx.new(|cx| ui::textarea((1, 1), "Exact name", window, cx)),
        });
        for selector in [
            "tool-rule-0",
            "tool-rule-1",
            "tool-rule-2",
            "tool-rule-3",
            "tool-rule-4",
        ] {
            let bounds = cx.debug_bounds(selector).expect("the row is drawn");
            assert_eq!(bounds.size.height, px(36.), "{selector}");
            assert!(bounds.right() <= px(PAGE_WIDTH), "{selector}: {bounds:?}");
        }
    }

    fn saved(tool: &str, rule: ToolRule) -> SavedToolRule {
        SavedToolRule {
            tool: tool.to_owned(),
            rule,
        }
    }

    #[test]
    fn every_kind_has_a_row_and_a_named_tool_follows_them() {
        let rows = rows(&[
            saved("Edits", ToolRule::Block),
            saved("mcp__github__create_issue", ToolRule::Ask),
        ]);
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.tool.as_ref(), row.rule))
            .collect();
        assert_eq!(
            shown,
            [
                ("commands", None),
                ("edits", Some(ToolRule::Block)),
                ("reads", None),
                ("web", None),
                ("mcp__github__create_issue", Some(ToolRule::Ask)),
            ]
        );
    }

    #[test]
    fn a_rule_by_name_says_which_agent_follows_it() {
        for (tool, agent) in [
            ("Shell", "Codex only."),
            ("apply_patch", "Codex only."),
            ("Bash", "Claude and Antigravity"),
            ("mcp__github__create_issue", "Claude and Antigravity"),
        ] {
            let named = rows(&[saved(tool, ToolRule::Block)]).pop().unwrap();
            assert!(named.detail.starts_with(agent), "{tool}: {}", named.detail);
        }
    }

    #[test]
    fn a_click_names_the_tool_of_its_row_and_a_blank_name_saves_nothing() {
        let list = ToolRuleList::Loaded(vec![saved("Agent", ToolRule::Ask)]);
        let clear = ToolRuleChange::Set { row: 4, rule: None };
        let request = list.request(clear, "").unwrap();
        assert_eq!((request.tool.as_str(), request.rule), ("Agent", None));

        let add = ToolRuleChange::AddTyped(ToolRule::Block);
        let request = list.request(add, " WebSearch ").unwrap();
        assert_eq!(
            (request.tool.as_str(), request.rule),
            ("WebSearch", Some(ToolRule::Block))
        );
        assert_eq!(list.request(add, "  "), None);
        assert_eq!(ToolRuleList::Unavailable.request(add, "WebSearch"), None);
    }

    #[test]
    fn a_rule_that_did_not_save_keeps_the_saved_ones_on_the_page() {
        let mut list = ToolRuleList::Loaded(vec![saved("web", ToolRule::Block)]);
        list.fail("timed out");
        assert_eq!(list.saved(), Some(&[saved("web", ToolRule::Block)][..]));
        assert!(list.message().unwrap().contains("timed out"));

        let mut unloaded = ToolRuleList::Unavailable;
        unloaded.fail("timed out");
        assert_eq!(unloaded.saved(), None);
    }

    #[test]
    fn tool_rule_descriptions_are_true_for_antigravity() {
        let rows = rows(&[saved("Bash", ToolRule::Block)]);
        let detail = |tool: &str| {
            rows.iter()
                .find(|row| row.tool.as_ref() == tool)
                .expect("row exists")
                .detail
        };
        assert!(
            detail("edits").contains("Antigravity"),
            "Edit files rule does not warn that Antigravity edits folder files without asking: {:?}",
            detail("edits"),
        );
        for tool in ["reads", "web", "Bash"] {
            assert!(
                !detail(tool).starts_with("Claude only."),
                "{tool} rule claims Claude only even though Antigravity checks it: {:?}",
                detail(tool),
            );
        }
    }
}
