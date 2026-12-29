use std::{fs, path::Path};

use crate::{saved::PanelAction, terminal::ShellFamily};

const RUN_TESTS: &str = "Run tests";
const FORMAT_AND_LINT: &str = "Format & lint";
const RUNNERS: [(&str, &str); 5] = [
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("package-lock.json", "npm"),
];

pub(crate) fn presets(project: &Path, shell: Option<ShellFamily>) -> Vec<PanelAction> {
    let has = |name: &str| project.join(name).is_file();
    let (test, tidy) = if has("Cargo.toml") {
        known("cargo test", ["cargo fmt", "cargo clippy"])
    } else if has("package.json") {
        node(project)
    } else if has("go.mod") {
        known("go test ./...", ["go fmt ./...", "go vet ./..."])
    } else if has("pyproject.toml") {
        known("pytest", ["ruff format", "ruff check"])
    } else {
        return Vec::new();
    };
    let tidy = (!tidy.is_empty()).then(|| tidy.join(one_after_another(shell)));
    [(RUN_TESTS, test), (FORMAT_AND_LINT, tidy)]
        .into_iter()
        .filter_map(|(name, command)| {
            Some(PanelAction {
                name: name.to_owned(),
                command: command?,
            })
        })
        .collect()
}

fn known(test: &str, tidy: [&str; 2]) -> (Option<String>, Vec<String>) {
    (Some(test.to_owned()), tidy.map(str::to_owned).to_vec())
}

fn one_after_another(shell: Option<ShellFamily>) -> &'static str {
    match shell {
        Some(ShellFamily::PowerShell) => "; ",
        Some(
            ShellFamily::CommandPrompt
            | ShellFamily::GitBash
            | ShellFamily::Wsl
            | ShellFamily::Unix,
        )
        | None => " && ",
    }
}

fn node(project: &Path) -> (Option<String>, Vec<String>) {
    let package = fs::read_to_string(project.join("package.json")).unwrap_or_default();
    let package: serde_json::Value = serde_json::from_str(&package).unwrap_or_default();
    let runner = RUNNERS
        .into_iter()
        .find(|(lock, _)| project.join(lock).is_file())
        .map_or("npm", |(_, runner)| runner);
    let script = |name: &str| {
        package["scripts"][name]
            .is_string()
            .then(|| format!("{runner} run {name}"))
    };
    let tidy = ["format", "lint"].into_iter().filter_map(script).collect();
    (script("test"), tidy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(files: &[(&str, &str)], shell: ShellFamily) -> Vec<String> {
        let project = tempfile::tempdir().expect("a project");
        for (name, text) in files {
            fs::write(project.path().join(name), text).expect("a file");
        }
        presets(project.path(), Some(shell))
            .into_iter()
            .map(|preset| preset.command)
            .collect()
    }

    #[test]
    fn presets_come_from_what_the_project_has() {
        assert_eq!(
            offered(&[("Cargo.toml", "")], ShellFamily::Unix),
            ["cargo test", "cargo fmt && cargo clippy"]
        );
        assert_eq!(
            offered(&[("Cargo.toml", "")], ShellFamily::PowerShell),
            ["cargo test", "cargo fmt; cargo clippy"],
            "Windows PowerShell has no &&"
        );
        let package = r#"{"scripts": {"test": "vitest", "lint": "eslint ."}}"#;
        assert_eq!(
            offered(
                &[("package.json", package), ("pnpm-lock.yaml", "")],
                ShellFamily::Unix
            ),
            ["pnpm run test", "pnpm run lint"]
        );
        assert!(offered(&[("package.json", "{")], ShellFamily::Unix).is_empty());
        assert!(offered(&[], ShellFamily::Unix).is_empty());
    }
}
