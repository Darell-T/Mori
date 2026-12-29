use std::{
    fmt::Write as _,
    path::{Component, Path},
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};
use kratos_protocol::{
    Approval, ApprovalRequest, AskReason, ExtraAccess, FileChange, NetworkAccess, PathAccess,
    PathAccessMode,
};

use crate::{
    access::Access,
    agent::{Act, Answer, OnAct},
    as_shown,
    assets::Icon,
    code::CodeStyle,
    composer,
    diff::{self, Diff},
    frost::{floating_shadow, frosted},
    motion,
    provider::Provider,
    theme,
    ui::Fold,
    ui::{self, WindowAction},
};

const CORNER_RADIUS: f32 = 18.;
const TALLEST_BODY: f32 = 260.;
const LINE: f32 = 19.;

struct Asked {
    icon: Icon,
    title: SharedString,
    folder: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct ThreadRules<'a> {
    pub(crate) folder: &'a Path,
    pub(crate) access: Access,
    pub(crate) agent: Provider,
    pub(crate) color: Rgba,
}

impl ThreadRules<'static> {
    pub(crate) fn nowhere() -> Self {
        Self {
            folder: Path::new(""),
            access: Access::default(),
            agent: Provider::default(),
            color: theme::text(),
        }
    }
}

pub(crate) fn summary(request: &ApprovalRequest, folder: &Path) -> SharedString {
    match request {
        ApprovalRequest::Command { command, .. } => as_shown::one_line(&as_shown::command(command)),
        ApprovalRequest::FileChanges { changes, .. } => match changes.as_slice() {
            [change] => format!("Edit {}", as_shown::path(&change.path, folder)).into(),
            changes => format!("Edit {} files", changes.len()).into(),
        },
        ApprovalRequest::Permissions { reason, access } => access_lines(access)
            .into_iter()
            .next()
            .or_else(|| reason.as_deref()?.lines().next().map(str::to_owned))
            .unwrap_or_else(|| "More access".to_owned())
            .into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preview {
    Command,
    Plain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Wish {
    pub(crate) preview: Preview,
    pub(crate) wants: SharedString,
    pub(crate) exactly: SharedString,
    pub(crate) why: Option<SharedString>,
}

pub(crate) fn wish(approval: &Approval, folder: &Path, place: &SharedString) -> Wish {
    let why = match approval.why {
        AskReason::AskEveryAction => agents_reason(&approval.request).map(str::to_owned),
        _ => why(approval, Access::Ask),
    };
    match &approval.request {
        ApprovalRequest::Command {
            command,
            cwd,
            access,
            ..
        } => {
            let also = access_lines(access);
            Wish {
                wants: format!(
                    "Wants to run in {}",
                    other_folder(cwd.as_deref(), folder)
                        .map_or_else(|| place.clone(), short_folder)
                )
                .into(),
                preview: Preview::Command,
                exactly: as_shown::command(command),
                why: also
                    .into_iter()
                    .chain(why)
                    .reduce(|all, line| format!("{all}\n{line}"))
                    .map(SharedString::from),
            }
        }
        ApprovalRequest::FileChanges { changes, .. } => Wish {
            wants: format!("Wants to edit in {place}").into(),
            preview: Preview::Plain,
            exactly: changes
                .iter()
                .map(|change| as_shown::path(&change.path, folder).to_string())
                .collect::<Vec<_>>()
                .join("\n")
                .into(),
            why: why.map(SharedString::from),
        },
        ApprovalRequest::Permissions { reason, access } => {
            let lines = access_lines(access);
            Wish {
                wants: format!("Wants permission in {place}").into(),
                preview: Preview::Plain,
                exactly: if lines.is_empty() {
                    reason
                        .clone()
                        .unwrap_or_else(|| "More access".to_owned())
                        .into()
                } else {
                    lines.join("\n").into()
                },
                why: why.map(SharedString::from),
            }
        }
    }
}

fn other_folder<'a>(cwd: Option<&'a str>, folder: &Path) -> Option<&'a str> {
    cwd.filter(|cwd| !as_shown::is_same_folder(cwd, folder))
}

fn asked(request: &ApprovalRequest, thread: &ThreadRules) -> Asked {
    match request {
        ApprovalRequest::Command { cwd, .. } => Asked {
            icon: Icon::TERMINAL,
            title: "Run command".into(),
            folder: other_folder(cwd.as_deref(), thread.folder).map(str::to_owned),
        },
        ApprovalRequest::FileChanges { changes, .. } => Asked {
            icon: Icon::PEN,
            title: match changes.len() {
                1 => "Edit file".into(),
                count => format!("Edit {count} files").into(),
            },
            folder: None,
        },
        ApprovalRequest::Permissions { .. } => Asked {
            icon: Icon::SHIELD,
            title: "Give permission".into(),
            folder: None,
        },
    }
}

fn agents_reason(request: &ApprovalRequest) -> Option<&str> {
    match request {
        ApprovalRequest::Command { reason, .. } | ApprovalRequest::FileChanges { reason, .. } => {
            reason.as_deref()
        }
        ApprovalRequest::Permissions { access, reason } => reason
            .as_deref()
            .filter(|_| !access_lines(access).is_empty()),
    }
}

fn why_asked(why: &AskReason, access: Access) -> Option<String> {
    Some(match why {
        AskReason::AskEveryAction if access == Access::Ask => return None,
        AskReason::AskEveryAction => format!(
            "The agent started this turn on \u{201c}{}\u{201d}. \u{201c}{}\u{201d} starts with your next message.",
            Access::Ask.name(),
            access.name(),
        ),
        AskReason::Dangerous => "This could delete or change things for good.".to_owned(),
        AskReason::Unchecked => "Kratos can't tell what this would do.".to_owned(),
        AskReason::Escalation => "This goes past what the thread may do.".to_owned(),
        AskReason::ProtectedFolder { path } => format!("{path} is a protected folder."),
        AskReason::ToolRule { tool } => format!("Your settings say to ask before {tool}."),
    })
}

struct Remembered {
    label: &'static str,
    hint: &'static str,
}

fn remembered(request: &ApprovalRequest, agent: Provider) -> Option<Remembered> {
    if agent != Provider::OpenAi {
        return None;
    }
    Some(match request {
        ApprovalRequest::Command { .. } => Remembered {
            label: "Always for this command",
            hint: "Don't ask again in this thread before this exact command. Other commands still ask.",
        },
        ApprovalRequest::FileChanges { changes, .. } if changes.len() == 1 => Remembered {
            label: "Always for this file",
            hint: "Don't ask again in this thread before editing this file. Other files still ask.",
        },
        ApprovalRequest::FileChanges { .. } => Remembered {
            label: "Always for these files",
            hint: "Don't ask again in this thread before editing these files. Other files still ask.",
        },
        ApprovalRequest::Permissions { .. } => Remembered {
            label: "Always in this thread",
            hint: "The agent keeps this permission until the thread ends",
        },
    })
}

fn access_lines(access: &ExtraAccess) -> Vec<String> {
    let paths = access.paths.iter().map(|PathAccess { path, access }| {
        let verb = match access {
            PathAccessMode::Read => "Read",
            PathAccessMode::Write => "Read and change",
            PathAccessMode::Deny => "Keep away from",
        };
        format!("{verb} {path}")
    });
    let network = access.network.iter().map(|network| match network {
        NetworkAccess::Any => "Use the internet".to_owned(),
        NetworkAccess::Host { host, .. } => format!("Connect to {host}"),
    });
    paths.chain(network).collect()
}

fn short_folder(folder: &str) -> SharedString {
    let names: Vec<_> = Path::new(folder)
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect();
    match names.as_slice() {
        [.., parent, name] => format!("{parent}/{name}").into(),
        _ => folder.to_owned().into(),
    }
}

pub(crate) struct Waiting<'a> {
    pub(crate) approval: &'a Approval,
    pub(crate) entry: usize,
    pub(crate) count: usize,
    pub(crate) fold: Fold,
}

pub(crate) fn approval_box(
    waiting: &Waiting,
    thread: &ThreadRules,
    style: &CodeStyle,
    act: &OnAct,
    toggle: WindowAction,
) -> AnyElement {
    let Waiting {
        approval, entry, ..
    } = *waiting;
    let card = div()
        .debug_selector(|| "approval-box".to_owned())
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(CORNER_RADIUS))
        .overflow_hidden()
        .border_1()
        .border_color(composer::border_color(false))
        .bg(theme::composer_surface())
        .shadow(vec![floating_shadow()])
        .when(waiting.fold == Fold::Open, |card| {
            card.child(body(&approval.request, entry, thread.folder, style))
                .children(why_line(approval, thread.access))
                .child(buttons(
                    entry,
                    remembered(&approval.request, thread.agent),
                    act,
                ))
        })
        .child(name_row(waiting, thread, toggle));
    motion::rise_in(
        div()
            .relative()
            .w_full()
            .child(frosted(CORNER_RADIUS, card)),
        SharedString::from(format!("approval-{}", approval.id.as_str())),
        0,
    )
    .into_any_element()
}

fn why(approval: &Approval, access: Access) -> Option<String> {
    let why = [
        agents_reason(&approval.request).map(|said| said.trim().to_owned()),
        why_asked(&approval.why, access),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    (!why.is_empty()).then_some(why)
}

fn why_line(approval: &Approval, access: Access) -> Option<impl IntoElement + use<>> {
    why(approval, access).map(|why| {
        div()
            .debug_selector(|| "approval-why".to_owned())
            .px(px(14.))
            .pt(px(6.))
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(theme::text_muted())
            .child(why)
    })
}

fn name_row(waiting: &Waiting, thread: &ThreadRules, toggle: WindowAction) -> impl IntoElement {
    let request = &waiting.approval.request;
    let asked = asked(request, thread);
    let (fold_icon, explained, folded_away) = match waiting.fold {
        Fold::Open => (Icon::CHEVRON_DOWN, "Fold this away to read the chat", None),
        Fold::Folded => (
            Icon::CHEVRON_RIGHT,
            "Show what the agent asks for",
            Some(summary(request, thread.folder)),
        ),
    };
    div()
        .id(("approval-fold", waiting.entry))
        .debug_selector(|| "approval-fold".to_owned())
        .h(px(32.))
        .px(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .text_size(px(12.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .tooltip(ui::hint(explained))
        .on_click(move |_, window, cx| toggle(window, cx))
        .when(waiting.fold == Fold::Open, |row| {
            row.border_t_1().border_color(theme::divider())
        })
        .child(asked.icon.render(12., theme::text_muted()).flex_none())
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(asked.title),
        )
        .when(waiting.count > 1, |row| {
            row.child(quiet(format!("1 of {}", waiting.count)).flex_none())
        })
        .children(folded_away.map(|summary| quiet(summary).min_w_0().truncate()))
        .children(asked.folder.map(|folder| {
            quiet(format!("in {}", short_folder(&folder)))
                .debug_selector(|| "approval-folder".to_owned())
                .min_w_0()
                .truncate()
        }))
        .child(fold_icon.render(11., theme::text_muted()).flex_none())
}

fn quiet(text: impl Into<SharedString>) -> Div {
    div().text_color(theme::text_muted()).child(text.into())
}

fn body(
    request: &ApprovalRequest,
    entry: usize,
    folder: &Path,
    style: &CodeStyle,
) -> impl IntoElement {
    let shown = div()
        .id(("approval-body", entry))
        .debug_selector(|| "approval-body".to_owned())
        .max_h(px(TALLEST_BODY))
        .overflow_y_scroll();
    let shown = match request {
        ApprovalRequest::Command { command, .. } => shown.child(
            mono(style.command(format!("$ {}", as_shown::command(command)).into()))
                .text_color(style.plain),
        ),
        ApprovalRequest::FileChanges { changes, .. } => shown.children(
            changes
                .iter()
                .enumerate()
                .map(|(index, change)| changed_file(change, (entry, index), folder, style)),
        ),
        ApprovalRequest::Permissions { access, reason } => {
            let lines = access_lines(access);
            if lines.is_empty() {
                shown.child(mono(reason.clone().unwrap_or_default()))
            } else {
                shown.child(mono(lines.join("\n")))
            }
        }
    };
    motion::scrolls_inside(shown)
}

fn mono(text: impl IntoElement) -> Div {
    div()
        .px(px(14.))
        .pt(px(11.))
        .pb(px(3.))
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .line_height(px(LINE))
        .child(text)
}

fn changed_file(
    change: &FileChange,
    (entry, index): (usize, usize),
    folder: &Path,
    style: &CodeStyle,
) -> impl IntoElement {
    let changed = Diff::of(change);
    let columns = diff::read_only(&changed, style);
    let mut left_out = String::new();
    if change.diff.omitted_bytes > 0 {
        let _ = write!(
            left_out,
            "The rest of this change is too long to show ({} KB).",
            change.diff.omitted_bytes.div_ceil(1024)
        );
    }
    let mut code = div()
        .id((SharedString::from(format!("approval-code-{entry}")), index))
        .flex_1()
        .min_w_0()
        .flex()
        .overflow_x_scroll()
        .child(columns.code.flex_none().min_w_full());
    code.style().restrict_scroll_to_axis = Some(true);
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .pt(px(10.))
                .pb(px(6.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .min_w_0()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(12.))
                        .debug_selector(move || format!("approval-file-{index}"))
                        .child(as_shown::path(&change.path, folder)),
                )
                .child(diff::counts(&changed)),
        )
        .child(div().flex().child(columns.gutter.flex_none()).child(code))
        .when(!left_out.is_empty(), |file| {
            file.child(
                div()
                    .px(px(14.))
                    .pt(px(8.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(left_out),
            )
        })
}

fn buttons(entry: usize, remembered: Option<Remembered>, act: &OnAct) -> impl IntoElement {
    let answer = |answer: Answer| {
        let act = act.clone();
        move |_: &gpui::ClickEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
            act(entry, Act::Answer(answer), window, cx);
        }
    };
    ui::button_row()
        .child(
            ui::wide_button(("deny", entry), "Deny")
                .debug_selector(|| "approval-deny".to_owned())
                .tooltip(ui::hint(
                    "Type a message first and the agent gets it with your no",
                ))
                .on_click(answer(Answer::Deny)),
        )
        .children(remembered.map(|Remembered { label, hint }| {
            ui::wide_button(("always-allow", entry), label)
                .flex_none()
                .debug_selector(|| "approval-always".to_owned())
                .tooltip(ui::hint(hint))
                .on_click(answer(Answer::AlwaysAllow))
        }))
        .child(
            ui::primary_button(("allow", entry), "Allow")
                .flex_1()
                .justify_center()
                .debug_selector(|| "approval-allow".to_owned())
                .on_click(answer(Answer::Allow)),
        )
}

#[cfg(test)]
pub(crate) fn sample_command(command: &str) -> Approval {
    Approval {
        id: kratos_protocol::ApprovalId::new("a1".to_owned()),
        turn_id: kratos_protocol::TurnId::new("turn".to_owned()),
        item_id: None,
        request: ApprovalRequest::Command {
            command: command.to_owned(),
            cwd: Some("/home/me/code/kratos".to_owned()),
            reason: None,
            access: ExtraAccess::default(),
        },
        why: AskReason::AskEveryAction,
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{CappedText, FileChangeKind};

    use super::*;

    fn change(path: &str) -> FileChange {
        FileChange {
            path: path.to_owned(),
            kind: FileChangeKind::Update { move_path: None },
            diff: CappedText::new("@@ -1,1 +1,1 @@\n-a\n+b\n", 100),
        }
    }

    #[test]
    fn each_kind_of_request_says_what_it_asks_for() {
        let nowhere = Path::new("");
        let edit = |changes| ApprovalRequest::FileChanges {
            changes,
            reason: None,
        };
        assert_eq!(summary(&edit(vec![change("a.rs")]), nowhere), "Edit a.rs");
        assert_eq!(
            summary(&edit(vec![change("a.rs"), change("b.rs")]), nowhere),
            "Edit 2 files"
        );
        let access = ExtraAccess {
            paths: vec![PathAccess {
                path: "/data".into(),
                access: PathAccessMode::Write,
            }],
            network: Some(NetworkAccess::Any),
        };
        assert_eq!(
            access_lines(&access),
            ["Read and change /data", "Use the internet"]
        );
        let permission = ApprovalRequest::Permissions {
            reason: Some("To read the data".into()),
            access,
        };
        assert_eq!(summary(&permission, nowhere), "Read and change /data");
        assert_eq!(agents_reason(&permission), Some("To read the data"));
    }

    #[test]
    fn only_command_previews_use_shell_syntax() {
        let mut approval = sample_command("bash -lc 'cargo test'");
        let folder = Path::new("");
        let place = SharedString::default();
        let command = wish(&approval, folder, &place);
        assert_eq!(command.preview, Preview::Command);
        assert_eq!(command.exactly, "cargo test");
        approval.request = ApprovalRequest::FileChanges {
            changes: vec![change("cargo")],
            reason: None,
        };
        assert_eq!(wish(&approval, folder, &place).preview, Preview::Plain);
        approval.request = ApprovalRequest::Permissions {
            reason: Some("Run tests".into()),
            access: ExtraAccess::default(),
        };
        assert_eq!(wish(&approval, folder, &place).preview, Preview::Plain);
    }

    #[test]
    fn a_long_folder_is_shown_by_its_last_two_names() {
        assert_eq!(short_folder("/home/me/code/kratos"), "code/kratos");
        assert_eq!(short_folder("kratos"), "kratos");
    }

    #[test]
    fn a_reason_is_given_only_when_the_screen_does_not_already_say_it() {
        let every = AskReason::AskEveryAction;
        assert_eq!(why_asked(&every, Access::Ask), None);
        assert_eq!(
            why_asked(&every, Access::Approve).as_deref(),
            Some(
                "The agent started this turn on \u{201c}Ask me\u{201d}. \u{201c}Approve for me\u{201d} starts with your next message."
            )
        );
        for access in Access::ALL {
            assert!(why_asked(&AskReason::Dangerous, access).is_some());
        }
    }

    #[test]
    fn always_says_only_what_the_agent_will_remember() {
        let edit = |changes| ApprovalRequest::FileChanges {
            changes,
            reason: None,
        };
        let label = |request: &ApprovalRequest, agent| {
            remembered(request, agent).map(|remembered| remembered.label)
        };
        let command = sample_command("cargo test").request;
        let one = edit(vec![change("a.rs")]);
        let two = edit(vec![change("a.rs"), change("b.rs")]);
        assert_eq!(
            [&command, &one, &two].map(|request| label(request, Provider::OpenAi)),
            [
                Some("Always for this command"),
                Some("Always for this file"),
                Some("Always for these files")
            ]
        );
        assert_eq!(
            [&command, &one, &two].map(|request| label(request, Provider::Claude)),
            [None; 3],
            "Claude remembers nothing, so allowing always would be the same as allowing once"
        );
    }

    #[test]
    fn a_command_names_its_folder_only_when_it_is_another_one() {
        let request = sample_command("cargo test").request;
        let folder = |thread: &str| {
            let rules = ThreadRules {
                folder: Path::new(thread),
                ..ThreadRules::nowhere()
            };
            asked(&request, &rules).folder
        };
        assert_eq!(folder("/home/me/code/kratos"), None);
        assert_eq!(
            folder("/home/me/code/other").as_deref(),
            Some("/home/me/code/kratos")
        );
    }

    #[test]
    fn a_waiting_request_is_named_without_its_shell_or_its_folder() {
        let folder = Path::new("/work/demo");
        let command = sample_command("bash -lc 'python -m unittest'").request;
        assert_eq!(summary(&command, folder), "python -m unittest");
        let edit = ApprovalRequest::FileChanges {
            changes: vec![change("/work/demo/src/convert.py")],
            reason: None,
        };
        assert_eq!(summary(&edit, folder), "Edit src/convert.py");
        let outside = ApprovalRequest::FileChanges {
            changes: vec![change("/etc/hosts")],
            reason: None,
        };
        assert_eq!(summary(&outside, folder), "Edit /etc/hosts");
    }
}
