use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kratos_protocol::crews::CrewRole;
use kratos_protocol::{Permission, ThreadSettings};

use crate::crews::{ThreadKind, builder_build_dir, run_dir};
use crate::providers::paths::{ProtectedFolders, temp_folder, toml_key};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CrewSandboxAccess {
    Orchestrator {
        role_copy: PathBuf,
        run_dir: PathBuf,
    },
    Builder {
        build_dir: PathBuf,
    },
    Reviewer {
        role_copy: PathBuf,
    },
}

impl CrewSandboxAccess {
    pub(super) fn for_thread(kind: &ThreadKind, folder: &Path, kratos_home: &Path) -> Option<Self> {
        let ThreadKind::Crew(member) = kind else {
            return None;
        };
        match member.role {
            CrewRole::Orchestrator => Some(Self::Orchestrator {
                role_copy: folder.to_path_buf(),
                run_dir: run_dir(kratos_home, &member.run_id),
            }),
            CrewRole::Builder => Some(Self::Builder {
                build_dir: builder_build_dir(kratos_home, &member.run_id, &member.slot_id),
            }),
            CrewRole::Reviewer => Some(Self::Reviewer {
                role_copy: folder.to_path_buf(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    Plan,
    AskMe,
    ApproveForMe,
    FullAccess,
}

impl Profile {
    pub(super) fn for_settings(settings: &ThreadSettings) -> Profile {
        match (settings.plan_mode, settings.permission) {
            (true, _) => Profile::Plan,
            (false, Permission::AskMe) => Profile::AskMe,
            (false, Permission::ApproveForMe) => Profile::ApproveForMe,
            (false, Permission::FullAccess) => Profile::FullAccess,
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Profile::Plan => "kratos-plan",
            Profile::AskMe => "kratos-ask",
            Profile::ApproveForMe => "kratos-approve",
            Profile::FullAccess => ":danger-full-access",
        }
    }

    pub(super) fn can_switch_to(self, next: Profile) -> bool {
        NpmCache::for_profile(self) == NpmCache::for_profile(next)
            && self.is_sandboxed() == next.is_sandboxed()
    }

    fn is_sandboxed(self) -> bool {
        match self {
            Profile::Plan | Profile::AskMe | Profile::ApproveForMe => true,
            Profile::FullAccess => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NpmCache {
    Default,
    SandboxTemp,
}

impl NpmCache {
    pub(super) fn for_profile(profile: Profile) -> Self {
        match profile {
            Profile::AskMe | Profile::ApproveForMe => Self::SandboxTemp,
            Profile::Plan | Profile::FullAccess => Self::Default,
        }
    }

    pub(super) fn path(self) -> Option<PathBuf> {
        match self {
            Self::Default => None,
            Self::SandboxTemp => Some(temp_folder().join("kratos-npm-cache")),
        }
    }
}

fn fs_entry(path: &Path, mode: &str) -> String {
    format!("{}=\"{mode}\"", toml_key(path))
}

fn plan_entries(deny: &str) -> Vec<String> {
    vec![r#"":root"="read""#.to_owned(), deny.to_owned()]
}

fn writable_entries(
    deny: &str,
    temp: &Path,
    crew_access: Option<&CrewSandboxAccess>,
) -> Vec<String> {
    match crew_access {
        None => vec![
            r#"":root"="read""#.to_owned(),
            r#"":workspace_roots"="write""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
        ],
        Some(CrewSandboxAccess::Orchestrator { role_copy, run_dir }) => vec![
            r#"":root"="read""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(role_copy, "write"),
            fs_entry(run_dir, "write"),
        ],
        Some(CrewSandboxAccess::Builder { build_dir }) => vec![
            r#"":root"="read""#.to_owned(),
            r#"":workspace_roots"="write""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(build_dir, "write"),
        ],
        Some(CrewSandboxAccess::Reviewer { role_copy }) => vec![
            r#"":root"="read""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(role_copy, "write"),
        ],
    }
}

pub(super) fn launch_arguments(
    protected: &ProtectedFolders,
    temp: &Path,
    crew_access: Option<&CrewSandboxAccess>,
) -> Vec<OsString> {
    let deny = fs_entry(protected.kratos_home(), "deny");
    let workspaces = writable_entries(&deny, temp, crew_access);
    let tables = [
        (Profile::Plan, plan_entries(&deny)),
        (Profile::AskMe, workspaces.clone()),
        (Profile::ApproveForMe, workspaces),
    ];
    let mut arguments = vec![
        "-c".into(),
        format!("default_permissions=\"{}\"", Profile::Plan.id()).into(),
    ];
    for (profile, entries) in tables {
        arguments.push("-c".into());
        arguments.push(
            format!(
                "permissions.{}.filesystem={{{}}}",
                profile.id(),
                entries.join(", ")
            )
            .into(),
        );
    }
    arguments.push("-c".into());
    arguments.push(
        format!(
            "permissions.{}.network.enabled=true",
            Profile::ApproveForMe.id()
        )
        .into(),
    );
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders() -> ProtectedFolders {
        let root = if cfg!(windows) {
            "C:\\Users\\u"
        } else {
            "/home/u"
        };
        let home = PathBuf::from(root);
        ProtectedFolders::new(home.join(".kratos"), Some(home.join(".codex")), Some(home))
    }

    fn fs_table(arguments: &[String], id: &str) -> String {
        arguments
            .iter()
            .find(|argument| argument.starts_with(&format!("permissions.{id}.filesystem=")))
            .cloned()
            .unwrap()
    }

    #[test]
    fn sandboxed_profiles_write_only_workspaces_and_temp_and_full_access_has_no_sandbox() {
        let folders = folders();
        let arguments: Vec<String> = launch_arguments(&folders, Path::new("/tmp"), None)
            .into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect();
        let deny = format!("{}=\"deny\"", toml_key(folders.kratos_home()));
        let workspaces =
            format!(r#"":root"="read", ":workspace_roots"="write", "/tmp"="write", {deny}"#);

        assert_eq!(
            fs_table(&arguments, "kratos-plan"),
            format!(r#"permissions.kratos-plan.filesystem={{":root"="read", {deny}}}"#)
        );
        for id in ["kratos-ask", "kratos-approve"] {
            assert_eq!(
                fs_table(&arguments, id),
                format!("permissions.{id}.filesystem={{{workspaces}}}")
            );
        }
        assert_eq!(Profile::FullAccess.id(), ":danger-full-access");
        let network: Vec<&String> = arguments
            .iter()
            .filter(|argument| argument.contains("network"))
            .collect();
        assert_eq!(network, ["permissions.kratos-approve.network.enabled=true"]);
    }

    #[test]
    fn crew_sandbox_profiles_grant_only_each_roles_own_paths_while_denying_kratos_home() {
        let folders = folders();
        let deny = fs_entry(folders.kratos_home(), "deny");
        let kratos = folders.kratos_home();
        let run_dir = kratos.join("crews").join("run-1");
        let plan = run_dir.join("plan.md");
        let other_run = kratos.join("crews").join("run-2");
        let orch_copy = kratos
            .join("crew-copies")
            .join("run-1")
            .join("orchestrator");
        let rev_copy = kratos.join("crew-copies").join("run-1").join("reviewer");
        let build_dir = kratos
            .join("crew-copies")
            .join("run-1")
            .join("builds")
            .join("builders")
            .join("builder");

        let cases = [
            (
                CrewSandboxAccess::Orchestrator {
                    role_copy: orch_copy.clone(),
                    run_dir: run_dir.clone(),
                },
                vec![fs_entry(&orch_copy, "write"), fs_entry(&run_dir, "write")],
                vec![
                    fs_entry(&plan, "write"),
                    fs_entry(&orch_copy, "read"),
                    fs_entry(&rev_copy, "write"),
                    fs_entry(&build_dir, "write"),
                    fs_entry(&other_run, "write"),
                ],
                false,
            ),
            (
                CrewSandboxAccess::Builder {
                    build_dir: build_dir.clone(),
                },
                vec![fs_entry(&build_dir, "write")],
                vec![
                    fs_entry(&run_dir, "write"),
                    fs_entry(&plan, "read"),
                    fs_entry(&orch_copy, "write"),
                    fs_entry(&rev_copy, "write"),
                    fs_entry(&other_run, "write"),
                ],
                true,
            ),
            (
                CrewSandboxAccess::Reviewer {
                    role_copy: rev_copy.clone(),
                },
                vec![fs_entry(&rev_copy, "write")],
                vec![
                    fs_entry(&run_dir, "write"),
                    fs_entry(&plan, "read"),
                    fs_entry(&rev_copy, "read"),
                    fs_entry(&orch_copy, "write"),
                    fs_entry(&build_dir, "write"),
                    fs_entry(&other_run, "write"),
                ],
                false,
            ),
        ];

        for (access, expected_entries, forbidden_entries, allows_workspace_write) in cases {
            let arguments: Vec<String> =
                launch_arguments(&folders, Path::new("/tmp"), Some(&access))
                    .into_iter()
                    .map(|argument| argument.into_string().unwrap())
                    .collect();
            for id in ["kratos-ask", "kratos-approve"] {
                let table = fs_table(&arguments, id);
                assert!(table.contains(&deny), "{id}: {table}");
                assert_eq!(
                    table.contains(r#"":workspace_roots"="write""#),
                    allows_workspace_write,
                    "{id}: {table}"
                );
                for entry in &expected_entries {
                    assert!(table.contains(entry), "{id}: missing {entry} in {table}");
                }
                for entry in &forbidden_entries {
                    assert!(
                        !table.contains(entry),
                        "{id}: unexpected {entry} in {table}"
                    );
                }
            }
            let plan = fs_table(&arguments, "kratos-plan");
            assert_eq!(
                plan,
                format!(r#"permissions.kratos-plan.filesystem={{":root"="read", {deny}}}"#)
            );
        }
    }
}
