use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use gpui::SharedString;
use serde::Deserialize;

const SKILL_FILE: &str = "SKILL.md";
const SKILL_FOLDERS: [&str; 3] = [".agents/skills", ".claude/skills", ".codex/skills"];
const PLUGIN_SETTINGS: &str = ".claude/settings.json";
const INSTALLED_PLUGINS: &str = ".claude/plugins/installed_plugins.json";
const DEEPEST: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Skill {
    pub(crate) name: SharedString,
    pub(crate) about: SharedString,
    pub(crate) file: SharedString,
}

pub(crate) fn is_skill(file: &str) -> bool {
    file.rsplit(['/', '\\']).next() == Some(SKILL_FILE)
}

pub(crate) fn on_this_computer(project: &Path, home: Option<&Path>) -> Vec<Skill> {
    let usual = [Some(project), home]
        .into_iter()
        .flatten()
        .flat_map(|root| SKILL_FOLDERS.map(|folder| root.join(folder)));
    let from_plugins = home.map(plugin_folders).unwrap_or_default();
    let mut skills = BTreeMap::new();
    for folder in usual.chain(from_plugins) {
        for skill in skills_in(&folder) {
            skills.entry(skill.name.clone()).or_insert(skill);
        }
    }
    skills.into_values().collect()
}

fn skills_in(folder: &Path) -> Vec<Skill> {
    let mut files = Vec::new();
    collect(folder, DEEPEST, &mut files);
    files.iter().filter_map(|file| read(file)).collect()
}

fn collect(folder: &Path, deeper: usize, files: &mut Vec<PathBuf>) {
    let file = folder.join(SKILL_FILE);
    if file.is_file() {
        files.push(file);
        return;
    }
    if deeper == 0 {
        return;
    }
    let mut inner: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    inner.sort();
    for folder in inner {
        collect(&folder, deeper - 1, files);
    }
}

fn read(file: &Path) -> Option<Skill> {
    let facts = facts(&fs::read_to_string(file).ok()?);
    if facts
        .get("user-invocable")
        .is_some_and(|said| said == "false")
    {
        return None;
    }
    let folder = file.parent()?.file_name()?.to_string_lossy().into_owned();
    let name = facts
        .get("name")
        .filter(|name| !name.is_empty() && !name.contains(char::is_whitespace))
        .cloned()
        .unwrap_or(folder);
    Some(Skill {
        name: name.into(),
        about: facts.get("description").cloned().unwrap_or_default().into(),
        file: file.to_string_lossy().into_owned().into(),
    })
}

fn facts(text: &str) -> BTreeMap<String, String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let mut facts = BTreeMap::new();
    if lines.next().map(str::trim) != Some("---") {
        return facts;
    }
    let mut last = String::new();
    for line in lines.take_while(|line| line.trim() != "---") {
        if line.starts_with(char::is_whitespace) {
            let value: &mut String = facts.entry(last.clone()).or_default();
            if !value.is_empty() {
                value.push(' ');
            }
            value.push_str(line.trim());
        } else if let Some((key, value)) = line.split_once(':') {
            key.trim().clone_into(&mut last);
            facts.insert(last.clone(), first_line_of(value));
        }
    }
    facts
}

fn first_line_of(value: &str) -> String {
    let value = value.trim();
    if value.starts_with(['>', '|']) {
        return String::new();
    }
    value.trim_matches(['"', '\'']).to_owned()
}

#[derive(Deserialize)]
struct PluginSettings {
    #[serde(default, rename = "enabledPlugins")]
    enabled: BTreeMap<String, bool>,
}

#[derive(Deserialize)]
struct InstalledPlugins {
    plugins: BTreeMap<String, Vec<InstalledPlugin>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledPlugin {
    install_path: PathBuf,
}

fn plugin_folders(home: &Path) -> Vec<PathBuf> {
    let settings: Option<PluginSettings> = json(&home.join(PLUGIN_SETTINGS));
    let installed: Option<InstalledPlugins> = json(&home.join(INSTALLED_PLUGINS));
    let (Some(settings), Some(installed)) = (settings, installed) else {
        return Vec::new();
    };
    installed
        .plugins
        .into_iter()
        .filter(|(name, _)| settings.enabled.get(name) == Some(&true))
        .flat_map(|(_, copies)| copies)
        .map(|copy| copy.install_path.join("skills"))
        .collect()
}

fn json<T: for<'de> Deserialize<'de>>(file: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(file: &Path, text: &str) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn skill(root: &Path, folder: &str, about: &str) {
        let name = folder.rsplit('/').next().unwrap();
        write(
            &root.join(folder).join(SKILL_FILE),
            &format!("---\nname: {name}\ndescription: {about}\n---\nDo it."),
        );
    }

    fn listed(skills: &[Skill]) -> Vec<(&str, &str)> {
        skills
            .iter()
            .map(|skill| (skill.name.as_ref(), skill.about.as_ref()))
            .collect()
    }

    #[test]
    fn every_agents_skills_make_one_list_and_the_projects_own_wins() {
        let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        skill(project.path(), ".claude/skills/review", "This project's");
        skill(home.path(), ".codex/skills/review", "Codex's");
        skill(home.path(), ".codex/skills/commit", "Codex's");
        skill(home.path(), ".agents/skills/commit", "Shared");
        skill(home.path(), ".claude/skills/synced/tools/docs", "Deeper");
        skill(home.path(), ".claude/skills/.trash/old", "Deleted");
        assert_eq!(
            listed(&on_this_computer(project.path(), Some(home.path()))),
            [
                ("commit", "Shared"),
                ("docs", "Deeper"),
                ("review", "This project's")
            ]
        );
    }

    #[test]
    fn only_plugins_that_are_on_add_skills() {
        let home = tempfile::tempdir().unwrap();
        skill(home.path(), "on/skills/brief", "On");
        skill(home.path(), "off/skills/noise", "Off");
        let at = |folder: &str| serde_json::json!([{ "installPath": home.path().join(folder) }]);
        write(
            &home.path().join(INSTALLED_PLUGINS),
            &serde_json::json!({ "plugins": { "a@x": at("on"), "b@x": at("off") } }).to_string(),
        );
        write(
            &home.path().join(PLUGIN_SETTINGS),
            r#"{ "enabledPlugins": { "a@x": true, "b@x": false } }"#,
        );
        let skills = on_this_computer(&home.path().join("project"), Some(home.path()));
        assert_eq!(listed(&skills), [("brief", "On")]);
    }

    #[test]
    fn a_description_over_several_lines_reads_as_one() {
        let said = facts("---\nname: a\ndescription: >-\n  Look over\n  the changes\n---\nname: b");
        assert_eq!(said["description"], "Look over the changes");
        assert_eq!(said["name"], "a");
        assert_eq!(
            facts("---\ndescription: \"Quoted: yes\"\n---")["description"],
            "Quoted: yes"
        );
        assert!(facts("No header").is_empty());
    }

    #[test]
    fn a_skill_only_the_agent_may_start_is_not_listed() {
        let home = tempfile::tempdir().unwrap();
        write(
            &home.path().join(".claude/skills/quiet/SKILL.md"),
            "---\nname: quiet\nuser-invocable: false\n---",
        );
        assert!(on_this_computer(home.path(), None).is_empty());
    }
}
