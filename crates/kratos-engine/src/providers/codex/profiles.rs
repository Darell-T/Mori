use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kratos_protocol::{Permission, ThreadSettings};

use crate::providers::paths::{ProtectedFolders, temp_folder, toml_key};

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

fn writable_entries(deny: &str, temp: &Path) -> Vec<String> {
    vec![
        r#"":root"="read""#.to_owned(),
        r#"":workspace_roots"="write""#.to_owned(),
        fs_entry(temp, "write"),
        deny.to_owned(),
    ]
}

pub(super) fn launch_arguments(protected: &ProtectedFolders, temp: &Path) -> Vec<OsString> {
    let deny = fs_entry(protected.kratos_home(), "deny");
    let workspaces = writable_entries(&deny, temp);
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
        let arguments: Vec<String> = launch_arguments(&folders, Path::new("/tmp"))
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
}
