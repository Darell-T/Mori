use std::path::Path;

use crate::providers::instructions::PromptRole;

pub(super) fn added_instructions(
    role: PromptRole,
    codex_home: Option<&Path>,
    folder: &Path,
) -> Result<Option<String>, String> {
    let Some(mori) = role.codex_instructions() else {
        return Ok(None);
    };
    let Some(home) = codex_home else {
        return Ok(Some(mori));
    };
    let user = config(home)?;
    let project = trusted(&user, folder)
        .then(|| config(&folder.join(".codex")))
        .transpose()?;
    let instructions = project
        .as_ref()
        .and_then(developer)
        .or_else(|| developer(&user));
    Ok(Some(match instructions {
        Some(text) if !text.trim().is_empty() => format!("{text}\n\n{mori}"),
        _ => mori,
    }))
}

fn config(dir: &Path) -> Result<toml::Value, String> {
    let path = dir.join("config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(toml::Value::Table(Default::default()));
        }
        Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
    };
    toml::from_str::<toml::Value>(&text)
        .map_err(|error| format!("Could not parse {}: {}", path.display(), error.message()))
}

fn developer(config: &toml::Value) -> Option<&str> {
    config
        .get("developer_instructions")
        .and_then(toml::Value::as_str)
}

fn trusted(user: &toml::Value, folder: &Path) -> bool {
    let Some(projects) = user.get("projects").and_then(toml::Value::as_table) else {
        return false;
    };
    let decision = |dir: &Path| {
        let key = project_key(dir.to_str()?);
        projects
            .iter()
            .filter(|(path, _)| project_key(path) == key)
            .filter_map(|(_, entry)| entry.get("trust_level"))
            .map(|level| level.as_str() == Some("trusted"))
            .reduce(|a, b| a && b)
    };
    let Ok(canonical) = folder.canonicalize() else {
        return decision(folder) == Some(true);
    };
    let exact = [decision(folder), decision(&canonical)];
    if exact.contains(&Some(false)) {
        return false;
    }
    exact.contains(&Some(true)) || canonical.ancestors().skip(1).find_map(decision) == Some(true)
}

#[cfg(windows)]
fn project_key(path: &str) -> String {
    let path = path.replace('/', "\\").to_ascii_lowercase();
    if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
        return format!(r"\\{}", unc.trim_end_matches('\\'));
    }
    let key = path.strip_prefix(r"\\?\").unwrap_or(&path);
    if key.len() == 3 && key.ends_with(":\\") {
        return key.to_owned();
    }
    key.trim_end_matches('\\').to_owned()
}

#[cfg(not(windows))]
fn project_key(path: &str) -> &Path {
    Path::new(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_protocol::CodeWriter;
    use std::fs;

    const LEAD: PromptRole = PromptRole::Lead(CodeWriter::Builders);

    #[test]
    fn only_top_level_strings_precede_the_lead_prompt_verbatim() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let folder = home.join("repo");
        let added = || {
            added_instructions(LEAD, Some(home), &folder)
                .unwrap()
                .unwrap()
        };
        let mori = LEAD.codex_instructions().unwrap();
        assert_eq!(added(), mori);
        let config = home.join("config.toml");
        for ignored in [
            "# developer_instructions = 'comment'",
            "[other]\ndeveloper_instructions = 'nested'",
            "developer_instructions = 1",
            "developer_instructions = '   '",
        ] {
            fs::write(&config, ignored).unwrap();
            assert_eq!(added(), mori);
        }
        let text = "  first\nsecond\n";
        fs::write(
            &config,
            format!("developer_instructions = \"\"\"{text}\"\"\""),
        )
        .unwrap();
        assert_eq!(added(), format!("{text}\n\n{mori}"));
        assert_eq!(
            added_instructions(PromptRole::Subordinate, Some(home), &folder),
            Ok(None)
        );
        fs::write(&config, "developer_instructions = [").unwrap();
        assert!(
            added_instructions(LEAD, Some(home), &folder)
                .unwrap_err()
                .contains("config.toml")
        );
        assert_eq!(
            added_instructions(PromptRole::Subordinate, Some(home), &folder),
            Ok(None)
        );
    }

    fn trust(path: &Path, level: &str) -> String {
        format!(
            "[projects.{}]\ntrust_level = '{level}'\n",
            serde_json::to_string(path).unwrap()
        )
    }

    #[test]
    fn project_override_requires_trust_and_exact_denial_overrides_an_ancestor() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let folder = home.join("repo");
        let project = folder.join(".codex").join("config.toml");
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        let added = |projects: &str| {
            fs::write(
                home.join("config.toml"),
                format!("developer_instructions = 'user'\n{projects}"),
            )
            .unwrap();
            added_instructions(LEAD, Some(home), &folder)
        };
        let mori = LEAD.codex_instructions().unwrap();
        let user = Ok(Some(format!("user\n\n{mori}")));
        let local = Ok(Some(format!("local\n\n{mori}")));
        let exact = trust(&folder, "trusted");
        let parent = trust(home, "trusted");
        fs::write(&project, "developer_instructions = 'local'").unwrap();
        assert_eq!(added(""), user);
        assert_eq!(added(&trust(&home.join("rep"), "trusted")), user);
        assert_eq!(added(&exact), local);
        assert_eq!(
            added(&trust(&folder.canonicalize().unwrap(), "trusted")),
            local
        );
        assert_eq!(added(&parent), local);
        assert_eq!(added(&(parent + &trust(&folder, "untrusted"))), user);
        fs::write(&project, "[nested]\ndeveloper_instructions = 'wrong'").unwrap();
        assert_eq!(added(&exact), user);
        fs::write(&project, "developer_instructions = ' '").unwrap();
        assert_eq!(added(&exact), Ok(Some(mori)));
        fs::write(&project, "invalid = [").unwrap();
        assert_eq!(added(""), user);
        assert!(
            added(&exact)
                .unwrap_err()
                .contains(&project.display().to_string())
        );
    }
}
