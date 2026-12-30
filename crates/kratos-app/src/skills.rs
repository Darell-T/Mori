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
pub(crate) enum SkillSource {
    File(SharedString),
    SlashCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Skill {
    pub(crate) name: SharedString,
    pub(crate) about: SharedString,
    pub(crate) source: SkillSource,
}

impl Skill {
    pub(crate) fn file(&self) -> Option<&SharedString> {
        match &self.source {
            SkillSource::File(path) => Some(path),
            SkillSource::SlashCommand => None,
        }
    }
}

pub(crate) fn is_skill(file: &str) -> bool {
    file.rsplit(['/', '\\']).next() == Some(SKILL_FILE)
}

pub(crate) fn on_this_computer(project: &Path, home: Option<&Path>) -> Vec<Skill> {
    let mut folders = usual_folders(project, home);
    let mut disabled = Vec::new();
    if let Some(home) = home {
        folders.push(home.join(".codex/skills/.system"));
        codex_config(home, &mut folders, &mut disabled);
        folders.extend(child_skills(&home.join(".gemini/config/plugins")));
        folders.push(home.join(".gemini/antigravity/builtin/skills"));
        folders.extend(plugin_folders(home));
    }
    let mut skills = BTreeMap::new();
    for folder in folders {
        for skill in skills_in(&folder, &disabled) {
            skills.entry(skill.name.clone()).or_insert(skill);
        }
    }
    skills.into_values().collect()
}

fn usual_folders(project: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let project = (!project.as_os_str().is_empty()).then_some(project);
    [project, home]
        .into_iter()
        .flatten()
        .flat_map(|root| SKILL_FOLDERS.map(|folder| root.join(folder)))
        .collect()
}

fn child_skills(root: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("plugin-backup-")
        })
        .map(|entry| entry.path().join("skills"))
        .collect();
    folders.sort();
    folders
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        return path
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
            .into();
    }
    path.to_owned()
}

fn codex_config(home: &Path, folders: &mut Vec<PathBuf>, disabled: &mut Vec<PathBuf>) {
    let Ok(config) = fs::read_to_string(home.join(".codex/config.toml")) else {
        return;
    };
    let mut lines = config
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .peekable();
    while let Some(header) = lines.next() {
        if !header.starts_with('[') {
            continue;
        }
        let mut fields = BTreeMap::new();
        while let Some(line) = lines.next_if(|line| !line.starts_with('[')) {
            if let Some((key, value)) = line.split_once('=') {
                fields.insert(key.trim(), value.trim());
            }
        }
        let header = header.split('#').next().unwrap_or_default().trim();
        let enabled = fields
            .get("enabled")
            .and_then(|v| v.split('#').next())
            .map(str::trim);
        match (header, enabled) {
            ("[[skills.config]]", Some("false")) => {
                if let Some(path) = fields.get("path").and_then(|v| config_path(v)) {
                    disabled.push(path_key(&path));
                }
            }
            (_, Some("true")) => folders.extend(codex_plugin(home, header)),
            _ => {}
        }
    }
}

fn config_path(value: &str) -> Option<PathBuf> {
    if let Some(literal) = value.strip_prefix('\'') {
        return Some(literal.split_once('\'')?.0.into());
    }
    serde_json::Deserializer::from_str(value)
        .into_iter::<PathBuf>()
        .next()?
        .ok()
}

fn codex_plugin(home: &Path, header: &str) -> Vec<PathBuf> {
    let Some((plugin, market)) = header
        .strip_prefix("[plugins.\"")
        .and_then(|key| key.strip_suffix("\"]"))
        .and_then(|key| key.split_once('@'))
    else {
        return Vec::new();
    };
    if plugin.starts_with("plugin-backup-") {
        return Vec::new();
    }
    child_skills(&home.join(".codex/plugins/cache").join(market).join(plugin))
}

pub(crate) fn merge_remote(local: &[Skill], remote: &kratos_protocol::ThreadSkills) -> Vec<Skill> {
    let mut skills = BTreeMap::new();
    for skill in local {
        skills
            .entry(skill.name.clone())
            .or_insert_with(|| skill.clone());
    }
    for skill in remote.skills.iter().filter(|skill| skill.enabled) {
        let name: SharedString = skill.name.clone().into();
        skills.entry(name.clone()).or_insert_with(|| Skill {
            name,
            about: skill.description.clone().into(),
            source: if skill.path.trim().is_empty() {
                SkillSource::SlashCommand
            } else {
                SkillSource::File(skill.path.clone().into())
            },
        });
    }
    for command in &remote.slash_commands {
        let name: SharedString = command.name.clone().into();
        skills.entry(name.clone()).or_insert_with(|| Skill {
            name,
            about: if command.description.is_empty() {
                command.argument_hint.clone().into()
            } else {
                command.description.clone().into()
            },
            source: SkillSource::SlashCommand,
        });
    }
    skills.into_values().collect()
}

fn skills_in(folder: &Path, disabled: &[PathBuf]) -> Vec<Skill> {
    let mut files = Vec::new();
    collect(folder, DEEPEST, &mut files);
    files
        .iter()
        .filter(|file| !disabled.contains(&path_key(file)))
        .filter_map(|file| read(file))
        .collect()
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
        source: SkillSource::File(file.to_string_lossy().into_owned().into()),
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

    #[test]
    fn no_project_never_adds_relative_search_folders() {
        assert!(usual_folders(Path::new(""), None).is_empty());
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        skill(root, ".codex/skills/.system/create", "System");
        skill(root, ".codex/skills/.system/.trash/gone", "Deleted");
        skill(root, ".gemini/config/plugins/p/skills/design", "Plugin");
        skill(root, ".gemini/antigravity/builtin/skills/debug", "Builtin");
        skill(root, ".claude/skills/design", "Home");
        skill(root, ".gemini/config/plugins/p/skills/draw", "Plugin");
        assert_eq!(
            listed(&on_this_computer(Path::new(""), Some(root))),
            [
                ("create", "System"),
                ("debug", "Builtin"),
                ("design", "Home"),
                ("draw", "Plugin")
            ]
        );
    }

    #[test]
    fn codex_respects_plugin_and_individual_skill_settings() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        for folder in [
            "on/v1/skills/show",
            "off/v1/skills/hide",
            "on/plugin-backup-old/skills/old",
        ] {
            skill(
                root,
                &format!(".codex/plugins/cache/store/{folder}"),
                "Plugin",
            );
        }
        skill(root, ".codex/skills/.system/hidden", "Hidden");
        let path = root.join(".codex/skills/.system/hidden/SKILL.md");
        let mut path = path.to_string_lossy().into_owned();
        if cfg!(windows) {
            path = path.to_uppercase().replace('\\', "/");
        }
        write(
            &root.join(".codex/config.toml"),
            &format!(
                r#"
            [plugins."on@store"]
            enabled = true # active
            [plugins."off@store"]
            enabled = false
            [[skills.config]]
            enabled = false
            path = '{path}'
            [[skills.config]]
            path = 'another'
            enabled = true
        "#
            ),
        );
        assert_eq!(
            listed(&on_this_computer(Path::new(""), Some(root))),
            [("show", "Plugin")]
        );
    }

    #[test]
    fn local_skills_win_and_only_enabled_provider_files_attach() {
        let local = Skill {
            name: "local".into(),
            about: "Home".into(),
            source: SkillSource::File("home/SKILL.md".into()),
        };
        let remote = serde_json::from_value(serde_json::json!({
            "skills": [
                {"name":"local","description":"Duplicate","path":"other","enabled":true},
                {"name":"off","description":"Off","path":"disabled","enabled":false},
                {"name":"empty","description":"No path","path":"  ","enabled":true},
                {"name":"remote","description":"Provider","path":"remote/SKILL.md","enabled":true}
            ],
            "slashCommands": [
                {"name":"cmd","description":"","argumentHint":"input","aliases":[],"builtin":true},
                {"name":"remote","description":"Duplicate","argumentHint":"","aliases":[],"builtin":false}
            ]
        })).unwrap();
        let merged = merge_remote(&[local], &remote);
        assert_eq!(
            listed(&merged),
            [
                ("cmd", "input"),
                ("empty", "No path"),
                ("local", "Home"),
                ("remote", "Provider")
            ]
        );
        assert_eq!(merged[0].file(), None);
        assert_eq!(merged[1].file(), None);
        assert_eq!(merged[2].file().unwrap().as_ref(), "home/SKILL.md");
        assert_eq!(merged[3].file().unwrap().as_ref(), "remote/SKILL.md");
    }
}
