use std::path::Path;

pub fn find_test_command(folder: &Path) -> Option<String> {
    let has = |name: &str| folder.join(name).exists();
    if has("Cargo.toml") {
        return Some("cargo test".to_owned());
    }
    if let Some(command) = script_in_package(folder) {
        return Some(command);
    }
    if has("go.mod") {
        return Some("go test ./...".to_owned());
    }
    let is_python = [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "requirements.txt",
    ]
    .iter()
    .any(|name| has(name));
    let has_python_tests = has("pytest.ini") || has("conftest.py") || (is_python && has("tests"));
    has_python_tests.then(|| "pytest".to_owned())
}

fn script_in_package(folder: &Path) -> Option<String> {
    let package = std::fs::read_to_string(folder.join("package.json")).ok()?;
    let package: serde_json::Value = serde_json::from_str(&package).ok()?;
    let script = package["scripts"]["test"].as_str()?;
    if script.trim().is_empty() || script.contains("no test specified") {
        return None;
    }
    let by_lock_file = [
        ("pnpm-lock.yaml", "pnpm test"),
        ("yarn.lock", "yarn test"),
        ("bun.lock", "bun run test"),
        ("bun.lockb", "bun run test"),
    ];
    let command = by_lock_file
        .iter()
        .find(|(lock_file, _)| folder.join(lock_file).exists())
        .map_or("npm test", |(_, command)| command);
    Some(command.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found_with(files: &[(&str, &str)]) -> Option<String> {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(folder.path().join(name), text).unwrap();
        }
        find_test_command(folder.path())
    }

    #[test]
    fn the_project_files_name_the_command() {
        let script = r#"{"scripts":{"test":"vitest run"}}"#;
        let placeholder = r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#;
        assert_eq!(
            found_with(&[("Cargo.toml", "")]).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            found_with(&[("package.json", script)]).as_deref(),
            Some("npm test")
        );
        assert_eq!(
            found_with(&[("package.json", script), ("pnpm-lock.yaml", "")]).as_deref(),
            Some("pnpm test")
        );
        assert_eq!(
            found_with(&[("go.mod", "")]).as_deref(),
            Some("go test ./...")
        );
        assert_eq!(found_with(&[("pytest.ini", "")]).as_deref(), Some("pytest"));
        assert_eq!(found_with(&[("package.json", placeholder)]), None);
        assert_eq!(found_with(&[("README.md", "cargo test")]), None);
    }
}
