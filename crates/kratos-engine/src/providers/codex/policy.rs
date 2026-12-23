use std::path::Path;

use kratos_codex_client::types;
use kratos_command_safety::{
    DangerousCommandPlatform, reads_commands_from_input, split_command_text,
};
use kratos_protocol::{
    AskReason, ExtraAccess, FileChange, FileChangeKind, Permission, SavedToolRule, ThreadSettings,
    ToolRule,
};

use super::profiles::Profile;
use crate::crews::ThreadKind;
use crate::providers::ProtectedFolders;
use crate::providers::danger;
use crate::providers::tool_rules::{asked_by, settings_under};
use crate::providers::writes::{self, Destination};

pub(super) const APPROVAL_POLICY: types::AskForApproval = types::AskForApproval::Untrusted;
pub(super) const APPROVALS_REVIEWER: types::ApprovalsReviewer = types::ApprovalsReviewer::User;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    Ask(AskReason),
    Decline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SandboxWidening {
    #[default]
    None,
    Paths,
    Network,
    PathsAndNetwork,
}

impl SandboxWidening {
    pub(super) fn from_access(has_reason: bool, access: &ExtraAccess) -> Self {
        match (
            has_reason || !access.paths.is_empty(),
            access.network.is_some(),
        ) {
            (false, false) => Self::None,
            (true, false) => Self::Paths,
            (false, true) => Self::Network,
            (true, true) => Self::PathsAndNetwork,
        }
    }

    fn denies(self, settings: &ThreadSettings) -> bool {
        matches!(self, Self::Paths) && Profile::for_settings(settings) != Profile::FullAccess
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CommandRequest<'a> {
    pub command: Option<&'a str>,
    pub widening: SandboxWidening,
}

pub(super) fn decide_under_rule(
    settings: &ThreadSettings,
    saved: Option<&SavedToolRule>,
    decide: impl FnOnce(&ThreadSettings) -> Verdict,
) -> Verdict {
    let Some(saved) = saved else {
        return decide(settings);
    };
    let verdict = decide(&settings_under(settings, saved.rule));
    match (verdict, saved.rule) {
        (_, ToolRule::Block) => Verdict::Decline,
        (Verdict::Accept, ToolRule::Ask) => Verdict::Ask(asked_by(saved)),
        (verdict, _) => verdict,
    }
}

pub(super) fn decide_command(
    settings: &ThreadSettings,
    request: &CommandRequest<'_>,
    platform: DangerousCommandPlatform,
) -> Verdict {
    if request.widening.denies(settings) {
        return Verdict::Decline;
    }
    if settings.runs_without_asking() {
        return Verdict::Accept;
    }
    if asks_every_action(settings.permission) {
        return Verdict::Ask(AskReason::AskEveryAction);
    }
    if request.widening != SandboxWidening::None {
        return Verdict::Ask(AskReason::Escalation);
    }
    command_verdict(request.command, platform)
}

fn command_verdict(command: Option<&str>, platform: DangerousCommandPlatform) -> Verdict {
    let Some(words) = command.and_then(split_command_text) else {
        return Verdict::Ask(AskReason::Unchecked);
    };
    if danger::is_dangerous(&words, platform) {
        return Verdict::Ask(AskReason::Dangerous);
    }
    if reads_commands_from_input(&words) {
        return Verdict::Ask(AskReason::Unchecked);
    }
    Verdict::Accept
}

pub(super) fn decide_patch_for_thread(
    settings: &ThreadSettings,
    saved_rule: Option<&SavedToolRule>,
    changes: Option<&[FileChange]>,
    asks_for_root: bool,
    folder: &Path,
    protected: &ProtectedFolders,
    kind: &ThreadKind,
) -> Verdict {
    if !asks_for_root
        && let Some(changes) = changes
        && !changes.is_empty()
    {
        let remaining: Vec<FileChange> = changes
            .iter()
            .filter(|change| {
                !changed_paths(change)
                    .all(|path| writes::is_orchestrator_plan(&folder.join(path), protected, kind))
            })
            .cloned()
            .collect();
        if remaining.is_empty() {
            return Verdict::Accept;
        }
        return decide_under_rule(settings, saved_rule, |settings| {
            decide_patch(settings, Some(&remaining), asks_for_root, folder, protected)
        });
    }
    decide_under_rule(settings, saved_rule, |settings| {
        decide_patch(settings, changes, asks_for_root, folder, protected)
    })
}

pub fn decide_patch(
    settings: &ThreadSettings,
    changes: Option<&[FileChange]>,
    asks_for_root: bool,
    folder: &Path,
    protected: &ProtectedFolders,
) -> Verdict {
    if settings.runs_without_asking() {
        return Verdict::Accept;
    }
    let Some(changes) = changes else {
        return Verdict::Ask(AskReason::Unchecked);
    };
    let Ok(lands) = patch_destination(changes, folder, protected) else {
        return Verdict::Ask(AskReason::Unchecked);
    };
    if let Some(reason) = writes::asks(settings, lands) {
        return Verdict::Ask(reason);
    }
    if asks_for_root {
        return Verdict::Ask(AskReason::Escalation);
    }
    Verdict::Accept
}

fn patch_destination(
    changes: &[FileChange],
    folder: &Path,
    protected: &ProtectedFolders,
) -> std::io::Result<Destination> {
    let mut lands = Destination::Inside;
    for path in changes.iter().flat_map(changed_paths) {
        match writes::destination(&folder.join(path), folder, protected)? {
            Destination::Inside => {}
            Destination::Outside => lands = Destination::Outside,
            guarded @ Destination::Protected(_) => return Ok(guarded),
        }
    }
    Ok(lands)
}

pub(super) fn decide_permissions(settings: &ThreadSettings, access: &ExtraAccess) -> Verdict {
    if SandboxWidening::from_access(false, access).denies(settings) {
        return Verdict::Decline;
    }
    if settings.runs_without_asking() {
        return Verdict::Accept;
    }
    Verdict::Ask(AskReason::Escalation)
}

fn asks_every_action(permission: Permission) -> bool {
    match permission {
        Permission::AskMe => true,
        Permission::ApproveForMe | Permission::FullAccess => false,
    }
}

fn changed_paths(change: &FileChange) -> impl Iterator<Item = &str> {
    let moved_to = match &change.kind {
        FileChangeKind::Update {
            move_path: Some(path),
        } => Some(path.as_str()),
        _ => None,
    };
    std::iter::once(change.path.as_str()).chain(moved_to)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kratos_protocol::CappedText;

    use super::*;

    const POSIX: DangerousCommandPlatform = DangerousCommandPlatform::Posix;

    fn settings(permission: Permission, plan_mode: bool) -> ThreadSettings {
        ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        }
    }

    fn command(text: &str) -> CommandRequest<'_> {
        CommandRequest {
            command: Some(text),
            widening: SandboxWidening::None,
        }
    }

    fn protected() -> ProtectedFolders {
        let home = PathBuf::from("/home/u");
        ProtectedFolders::new(home.join(".kratos"), Some(home.join(".codex")), Some(home))
    }

    fn change(path: &str, kind: FileChangeKind) -> FileChange {
        FileChange {
            path: path.to_owned(),
            kind,
            diff: CappedText::new("", 0),
        }
    }

    #[test]
    fn each_permission_asks_about_what_it_should() {
        let cases = [
            (
                "/bin/bash -lc 'cargo test'",
                Permission::AskMe,
                Verdict::Ask(AskReason::AskEveryAction),
            ),
            (
                "/bin/bash -lc 'cargo test'",
                Permission::ApproveForMe,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'cargo test'",
                Permission::FullAccess,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'rm -rf build'",
                Permission::ApproveForMe,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc 'rm -rf build'",
                Permission::FullAccess,
                Verdict::Accept,
            ),
            (
                "/bin/bash -lc bash",
                Permission::ApproveForMe,
                Verdict::Ask(AskReason::Unchecked),
            ),
            (
                "/bin/bash -lc 'unclosed",
                Permission::ApproveForMe,
                Verdict::Ask(AskReason::Unchecked),
            ),
        ];
        for (text, permission, expected) in cases {
            for plan_mode in [false, true] {
                let verdict =
                    decide_command(&settings(permission, plan_mode), &command(text), POSIX);
                assert_eq!(
                    verdict, expected,
                    "{text} under {permission:?}, plan {plan_mode}"
                );
            }
        }
    }

    #[test]
    fn full_access_runs_every_command_without_asking() {
        let full_access = settings(Permission::FullAccess, false);
        for text in [
            "powershell.exe -Command 'Start-Process https://example.com'",
            "/bin/bash -lc bash",
            "/bin/bash -lc 'unclosed",
        ] {
            assert_eq!(
                decide_command(
                    &full_access,
                    &command(text),
                    DangerousCommandPlatform::Windows
                ),
                Verdict::Accept,
                "{text}"
            );
        }
    }

    #[test]
    fn opening_a_web_address_asks_under_approve_for_me_and_a_delete_does_not() {
        let approve_for_me = settings(Permission::ApproveForMe, false);
        for (text, expected) in [
            (
                "powershell.exe -Command 'Start-Process https://example.com'",
                Verdict::Ask(AskReason::Dangerous),
            ),
            (
                r"powershell.exe -Command 'Remove-Item -Recurse -Force C:\Users\me'",
                Verdict::Accept,
            ),
        ] {
            assert_eq!(
                decide_command(
                    &approve_for_me,
                    &command(text),
                    DangerousCommandPlatform::Windows
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_request_for_more_access_runs_without_asking_under_full_access() {
        let escalations = [
            CommandRequest {
                widening: SandboxWidening::Paths,
                ..command("/bin/bash -lc ls")
            },
            CommandRequest {
                widening: SandboxWidening::Network,
                ..command("/bin/bash -lc 'curl example.com'")
            },
        ];
        for request in escalations {
            let verdict = decide_command(&settings(Permission::FullAccess, false), &request, POSIX);
            assert_eq!(verdict, Verdict::Accept, "{request:?}");
        }
        let network = ExtraAccess {
            network: Some(kratos_protocol::NetworkAccess::Any),
            ..ExtraAccess::default()
        };
        for (permission, expected) in [
            (Permission::FullAccess, Verdict::Accept),
            (
                Permission::ApproveForMe,
                Verdict::Ask(AskReason::Escalation),
            ),
        ] {
            assert_eq!(
                decide_permissions(&settings(permission, false), &network),
                expected
            );
        }
    }

    #[test]
    fn a_tool_rule_holds_in_every_permission() {
        let saved = |rule| SavedToolRule {
            tool: "commands".to_owned(),
            rule,
        };
        let ruled = Verdict::Ask(AskReason::ToolRule {
            tool: "commands".to_owned(),
        });
        let every = Verdict::Ask(AskReason::AskEveryAction);
        let dangerous = Verdict::Ask(AskReason::Dangerous);
        let (tests, web) = (
            "/bin/bash -lc 'cargo test'",
            "powershell.exe -Command 'Start-Process https://example.com'",
        );
        for (permission, text, rule, expected) in [
            (Permission::AskMe, tests, ToolRule::Allow, Verdict::Accept),
            (Permission::AskMe, web, ToolRule::Allow, dangerous.clone()),
            (Permission::AskMe, tests, ToolRule::Ask, every),
            (Permission::AskMe, tests, ToolRule::Block, Verdict::Decline),
            (
                Permission::ApproveForMe,
                tests,
                ToolRule::Ask,
                ruled.clone(),
            ),
            (Permission::ApproveForMe, web, ToolRule::Ask, dangerous),
            (
                Permission::ApproveForMe,
                tests,
                ToolRule::Block,
                Verdict::Decline,
            ),
            (
                Permission::FullAccess,
                web,
                ToolRule::Allow,
                Verdict::Accept,
            ),
            (Permission::FullAccess, web, ToolRule::Ask, ruled),
            (
                Permission::FullAccess,
                tests,
                ToolRule::Block,
                Verdict::Decline,
            ),
        ] {
            let verdict = decide_under_rule(
                &settings(permission, false),
                Some(&saved(rule)),
                |settings| {
                    decide_command(settings, &command(text), DangerousCommandPlatform::Windows)
                },
            );
            assert_eq!(verdict, expected, "{permission:?} {rule:?} {text}");
        }
    }

    #[test]
    fn allowing_commands_never_lets_one_leave_the_sandbox() {
        let leaving = CommandRequest {
            widening: SandboxWidening::Paths,
            ..command("/bin/bash -lc 'touch ~/Desktop/a'")
        };
        let allow = SavedToolRule {
            tool: "commands".to_owned(),
            rule: ToolRule::Allow,
        };
        let verdict = decide_under_rule(
            &settings(Permission::AskMe, false),
            Some(&allow),
            |settings| decide_command(settings, &leaving, POSIX),
        );
        assert_eq!(verdict, Verdict::Decline);
    }

    #[test]
    fn a_sandboxed_thread_declines_a_request_to_leave_the_sandbox_without_asking() {
        let leaving = CommandRequest {
            widening: SandboxWidening::Paths,
            ..command("/bin/bash -lc 'touch ~/Desktop/a'")
        };
        let network = CommandRequest {
            widening: SandboxWidening::PathsAndNetwork,
            ..command("/bin/bash -lc 'curl example.com'")
        };
        let sandboxed = [
            settings(Permission::AskMe, false),
            settings(Permission::ApproveForMe, false),
            settings(Permission::ApproveForMe, true),
            settings(Permission::FullAccess, true),
        ];
        for settings in &sandboxed {
            let verdict = decide_command(settings, &leaving, POSIX);
            assert_eq!(verdict, Verdict::Decline, "{settings:?} {leaving:?}");
            let verdict = decide_command(settings, &network, POSIX);
            assert!(
                matches!(verdict, Verdict::Ask(_)),
                "{settings:?} {verdict:?}"
            );
        }
    }

    #[test]
    fn a_patch_into_a_protected_folder_asks_below_full_access() {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        let folder = home.join("work/repo");
        std::fs::create_dir_all(&folder).unwrap();
        let protected = ProtectedFolders::new(home.join(".kratos"), None, Some(home.clone()));
        let into_ssh = [change(
            &home.join(".ssh/config").to_string_lossy(),
            FileChangeKind::Add,
        )];
        let moved_into_kratos = [change(
            "notes.md",
            FileChangeKind::Update {
                move_path: Some("../../.kratos/notes.md".into()),
            },
        )];
        for changes in [&into_ssh[..], &moved_into_kratos] {
            let decide = |permission| {
                decide_patch(
                    &settings(permission, false),
                    Some(changes),
                    false,
                    &folder,
                    &protected,
                )
            };
            for permission in [Permission::AskMe, Permission::ApproveForMe] {
                assert!(
                    matches!(
                        decide(permission),
                        Verdict::Ask(AskReason::ProtectedFolder { .. })
                    ),
                    "{permission:?} {changes:?}"
                );
            }
            assert_eq!(decide(Permission::FullAccess), Verdict::Accept);
        }
    }

    #[test]
    fn under_approve_for_me_a_patch_outside_the_workspace_asks_as_a_claude_write_does() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&target).unwrap();
        let root = tempfile::Builder::new()
            .prefix("patch-scope-")
            .tempdir_in(target)
            .unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        assert!(!base.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
        let folder = base.join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        let protected = ProtectedFolders::new(base.join(".kratos"), None, None);
        let inside = [change("src/lib.rs", FileChangeKind::Add)];
        let outside = [change("../profile.ps1", FileChangeKind::Add)];
        for (permission, changes, expected) in [
            (Permission::ApproveForMe, &inside[..], Verdict::Accept),
            (
                Permission::ApproveForMe,
                &outside[..],
                Verdict::Ask(AskReason::Escalation),
            ),
            (Permission::FullAccess, &outside[..], Verdict::Accept),
        ] {
            let verdict = decide_patch(
                &settings(permission, false),
                Some(changes),
                false,
                &folder,
                &protected,
            );
            assert_eq!(verdict, expected, "{permission:?} {changes:?}");
        }
    }

    #[test]
    fn a_patch_asks_under_ask_me_and_plan_mode_and_when_its_files_are_unknown() {
        let folder = Path::new("/work/repo");
        let inside = [change(
            "src/main.rs",
            FileChangeKind::Update { move_path: None },
        )];
        let decide = |permission, plan_mode, changes| {
            decide_patch(
                &settings(permission, plan_mode),
                changes,
                false,
                folder,
                &protected(),
            )
        };

        assert_eq!(
            decide(Permission::AskMe, false, Some(&inside[..])),
            Verdict::Ask(AskReason::AskEveryAction)
        );
        assert_eq!(
            decide(Permission::FullAccess, true, Some(&inside[..])),
            Verdict::Ask(AskReason::AskEveryAction)
        );
        assert_eq!(
            decide(Permission::ApproveForMe, false, None),
            Verdict::Ask(AskReason::Unchecked)
        );
        assert_eq!(
            decide(Permission::ApproveForMe, false, Some(&inside[..])),
            Verdict::Accept
        );
    }

    #[test]
    fn only_an_orchestrator_patching_its_own_plan_is_accepted_without_asking() {
        use kratos_protocol::crews::{CrewRole, CrewRunId, RosterSlotId};
        use kratos_protocol::{ThreadId, Timestamp};
        use kratos_store::CrewMemberRecord;

        let root = tempfile::tempdir().unwrap();
        let kratos_home = std::fs::canonicalize(root.path()).unwrap().join("kratos");
        let plan = kratos_home.join("crews").join("run-1").join("plan.md");
        let other_plan = kratos_home.join("crews").join("run-2").join("plan.md");
        let folder = root.path().join("role-copy");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::create_dir_all(other_plan.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&plan, "").unwrap();
        std::fs::write(&other_plan, "").unwrap();
        let protected = ProtectedFolders::new(kratos_home.clone(), None, None);

        let member = |role| {
            ThreadKind::Crew(CrewMemberRecord {
                run_id: CrewRunId::new("run-1".to_owned()),
                slot_id: RosterSlotId::new("slot".to_owned()),
                role,
                thread_id: ThreadId::new("t-1".to_owned()),
                created_at: Timestamp::try_from("2026-12-20T00:00:00.000Z".to_owned()).unwrap(),
            })
        };

        let plan_patch = [change(&plan.to_string_lossy(), FileChangeKind::Add)];
        let other_plan_patch = [change(&other_plan.to_string_lossy(), FileChangeKind::Add)];
        let token_patch = [change(
            &kratos_home.join("client-token").to_string_lossy(),
            FileChangeKind::Add,
        )];
        let mixed_patch = [
            change(&plan.to_string_lossy(), FileChangeKind::Add),
            change("other.txt", FileChangeKind::Add),
        ];

        for permission in Permission::ALL {
            assert_eq!(
                decide_patch_for_thread(
                    &settings(permission, false),
                    None,
                    Some(&plan_patch),
                    false,
                    &folder,
                    &protected,
                    &member(CrewRole::Orchestrator),
                ),
                Verdict::Accept
            );
        }
        assert!(matches!(
            decide_patch_for_thread(
                &settings(Permission::AskMe, false),
                None,
                Some(&other_plan_patch),
                false,
                &folder,
                &protected,
                &member(CrewRole::Orchestrator),
            ),
            Verdict::Ask(AskReason::ProtectedFolder { .. })
        ));
        assert!(matches!(
            decide_patch_for_thread(
                &settings(Permission::AskMe, false),
                None,
                Some(&token_patch),
                false,
                &folder,
                &protected,
                &member(CrewRole::Orchestrator),
            ),
            Verdict::Ask(AskReason::ProtectedFolder { .. })
        ));
        assert!(matches!(
            decide_patch_for_thread(
                &settings(Permission::AskMe, false),
                None,
                Some(&mixed_patch),
                false,
                &folder,
                &protected,
                &member(CrewRole::Orchestrator),
            ),
            Verdict::Ask(AskReason::AskEveryAction)
        ));
        for role in [CrewRole::Builder, CrewRole::Reviewer] {
            assert!(matches!(
                decide_patch_for_thread(
                    &settings(Permission::AskMe, false),
                    None,
                    Some(&plan_patch),
                    false,
                    &folder,
                    &protected,
                    &member(role),
                ),
                Verdict::Ask(AskReason::ProtectedFolder { .. })
            ));
        }
    }
}
