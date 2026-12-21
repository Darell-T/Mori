use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kratos_protocol::crews::CrewRole;
use kratos_protocol::{Permission, ThreadSettings};

use crate::crews::{ThreadKind, builder_build_dir, run_spec_path};
use crate::providers::paths::{ProtectedFolders, temp_folder, toml_key};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CrewSandboxAccess {
    Orchestrator {
        role_copy: PathBuf,
        spec_path: PathBuf,
    },
    Builder {
        build_dir: PathBuf,
        spec_path: PathBuf,
    },
    Reviewer {
        role_copy: PathBuf,
        spec_path: PathBuf,
    },
}

impl CrewSandboxAccess {
    pub(super) fn for_thread(kind: &ThreadKind, folder: &Path, kratos_home: &Path) -> Option<Self> {
        let ThreadKind::Crew(member) = kind else {
            return None;
        };
        let spec_path = run_spec_path(kratos_home, &member.run_id);
        match member.role {
            CrewRole::Orchestrator => Some(Self::Orchestrator {
                role_copy: folder.to_path_buf(),
                spec_path,
            }),
            CrewRole::Builder => Some(Self::Builder {
                build_dir: builder_build_dir(kratos_home, &member.run_id, &member.slot_id),
                spec_path,
            }),
            CrewRole::Reviewer => Some(Self::Reviewer {
                role_copy: folder.to_path_buf(),
                spec_path,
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

fn plan_entries(deny: &str, crew_access: Option<&CrewSandboxAccess>) -> Vec<String> {
    let mut entries = vec![r#"":root"="read""#.to_owned(), deny.to_owned()];
    match crew_access {
        None => {}
        Some(CrewSandboxAccess::Orchestrator {
            role_copy,
            spec_path,
        })
        | Some(CrewSandboxAccess::Reviewer {
            role_copy,
            spec_path,
        }) => {
            entries.push(fs_entry(role_copy, "read"));
            entries.push(fs_entry(spec_path, "read"));
        }
        Some(CrewSandboxAccess::Builder { spec_path, .. }) => {
            entries.push(fs_entry(spec_path, "read"));
        }
    }
    entries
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
        Some(CrewSandboxAccess::Orchestrator {
            role_copy,
            spec_path,
        }) => vec![
            r#"":root"="read""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(role_copy, "read"),
            fs_entry(spec_path, "write"),
        ],
        Some(CrewSandboxAccess::Builder {
            build_dir,
            spec_path,
        }) => vec![
            r#"":root"="read""#.to_owned(),
            r#"":workspace_roots"="write""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(build_dir, "write"),
            fs_entry(spec_path, "read"),
        ],
        Some(CrewSandboxAccess::Reviewer {
            role_copy,
            spec_path,
        }) => vec![
            r#"":root"="read""#.to_owned(),
            fs_entry(temp, "write"),
            deny.to_owned(),
            fs_entry(role_copy, "read"),
            fs_entry(spec_path, "read"),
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
        (Profile::Plan, plan_entries(&deny, crew_access)),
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
        let spec = kratos.join("crews").join("run-1").join("spec.md");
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
                    spec_path: spec.clone(),
                },
                vec![fs_entry(&orch_copy, "read"), fs_entry(&spec, "write")],
                false,
            ),
            (
                CrewSandboxAccess::Builder {
                    build_dir: build_dir.clone(),
                    spec_path: spec.clone(),
                },
                vec![fs_entry(&build_dir, "write"), fs_entry(&spec, "read")],
                true,
            ),
            (
                CrewSandboxAccess::Reviewer {
                    role_copy: rev_copy.clone(),
                    spec_path: spec.clone(),
                },
                vec![fs_entry(&rev_copy, "read"), fs_entry(&spec, "read")],
                false,
            ),
        ];

        for (access, expected_entries, allows_workspace_write) in cases {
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
            }
            let plan = fs_table(&arguments, "kratos-plan");
            assert!(plan.contains(&deny), "plan: {plan}");
            assert!(plan.contains(&fs_entry(&spec, "read")), "plan: {plan}");
            assert!(!plan.contains(&fs_entry(&spec, "write")), "plan: {plan}");
        }
    }
}
