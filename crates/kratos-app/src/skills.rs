use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use gpui::SharedString;
use kratos_protocol::ThreadSkills;
use semver::Version;
use serde::Deserialize;

const SKILL_FILE: &str = "SKILL.md";
const SKILL_FOLDERS: [&str; 3] = [".agents/skills", ".claude/skills", ".codex/skills"];
const PLUGIN_SETTINGS: &str = ".claude/settings.json";
const INSTALLED_PLUGINS: &str = ".claude/plugins/installed_plugins.json";
const CODEX_INSTALLED_PLUGINS: &str = ".codex/plugins/installed_plugins.json";
const CODEX_PLUGIN_CACHE: &str = ".codex/plugins/cache";
const LOCAL_VERSION: &str = "local";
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
        let codex = codex_config(home);
        folders.extend(codex_plugin_folders(home, &codex.plugins));
        let off = codex.skills.config.iter().filter(|skill| !skill.enabled);
        disabled.extend(off.map(|skill| path_key(&skill.path)));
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
        .filter(|entry| !is_backup(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path().join("skills"))
        .collect();
    folders.sort();
    folders
}

fn is_backup(folder: &str) -> bool {
    folder.starts_with("plugin-backup-")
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

fn real_path_key(path: &Path) -> PathBuf {
    path_key(&fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()))
}

#[derive(Default, Deserialize)]
struct CodexConfig {
    #[serde(default)]
    plugins: BTreeMap<String, CodexPlugin>,
    #[serde(default)]
    skills: CodexSkills,
}

#[derive(Deserialize)]
struct CodexPlugin {
    #[serde(default)]
    enabled: bool,
}

#[derive(Default, Deserialize)]
struct CodexSkills {
    #[serde(default)]
    config: Vec<CodexSkill>,
}

#[derive(Deserialize)]
struct CodexSkill {
    #[serde(default)]
    path: PathBuf,
    #[serde(default = "is_on")]
    enabled: bool,
}

fn is_on() -> bool {
    true
}

fn codex_config(home: &Path) -> CodexConfig {
    fs::read_to_string(home.join(".codex/config.toml"))
        .ok()
        .and_then(|text| toml::from_str(text.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

fn codex_plugin_folders(home: &Path, plugins: &BTreeMap<String, CodexPlugin>) -> Vec<PathBuf> {
    let installed: Option<InstalledPlugins> = json(&home.join(CODEX_INSTALLED_PLUGINS));
    plugins
        .iter()
        .filter(|(_, plugin)| plugin.enabled)
        .filter_map(|(name, _)| {
            installed
                .as_ref()
                .and_then(|installed| installed.folder_of(name))
                .or_else(|| newest_cached(home, name))
        })
        .map(|folder| folder.join("skills"))
        .collect()
}

fn newest_cached(home: &Path, name: &str) -> Option<PathBuf> {
    let (plugin, market) = name.split_once('@')?;
    if is_backup(plugin) {
        return None;
    }
    fs::read_dir(home.join(CODEX_PLUGIN_CACHE).join(market).join(plugin))
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(version, _)| !is_backup(version))
        .max_by_key(|(version, _)| {
            (
                version == LOCAL_VERSION,
                Version::parse(version).ok(),
                version.clone(),
            )
        })
        .map(|(_, folder)| folder)
}

#[derive(Default)]
struct TurnedOff {
    files: Vec<PathBuf>,
    names: Vec<String>,
}

impl TurnedOff {
    fn by(remote: &ThreadSkills) -> Self {
        let mut off = Self::default();
        for skill in remote.skills.iter().filter(|skill| !skill.enabled) {
            match skill.path.trim() {
                "" => off.names.push(skill.name.clone()),
                path => off.files.push(real_path_key(Path::new(path))),
            }
        }
        off
    }

    fn has(&self, skill: &Skill) -> bool {
        let is_named = self.names.iter().any(|name| *name == skill.name.as_ref());
        let is_its_file = |file: &SharedString| {
            !self.files.is_empty()
                && self
                    .files
                    .contains(&real_path_key(Path::new(file.as_ref())))
        };
        is_named || skill.file().is_some_and(is_its_file)
    }
}

pub(crate) fn merge_remote(local: &[Skill], remote: &ThreadSkills) -> Vec<Skill> {
    let turned_off = TurnedOff::by(remote);
    let mut skills = BTreeMap::new();
    for skill in local.iter().filter(|skill| !turned_off.has(skill)) {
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

impl InstalledPlugins {
    fn folder_of(&self, plugin: &str) -> Option<PathBuf> {
        let copies = self.plugins.get(plugin)?;
        let mut folders = copies.iter().map(|copy| &copy.install_path);
        folders.rfind(|folder| folder.is_dir()).cloned()
    }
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

    fn codex_plugin(home: &Path, folder: &str, about: &str) {
        skill(home, &format!(".codex/plugins/cache/store/{folder}"), about);
    }

    #[test]
    fn codex_plugins_are_read_from_any_toml_that_means_the_same() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        for folder in ["basic", "literal", "inline", "off", "unsaid"] {
            codex_plugin(root, &format!("{folder}/1.0.0/skills/{folder}"), "Plugin");
        }
        skill(root, ".codex/skills/quiet", "Off");
        skill(root, ".codex/skills/named", "Not matched by name");
        let quiet = root.join(".codex/skills/quiet/SKILL.md");
        write(
            &root.join(".codex/config.toml"),
            &format!(
                r#"
notify = [
    "[plugins.\"off@store\"]",
    "enabled = true",
]
note = """
[plugins."off@store"]
enabled = true
"""
[plugins."basic@store"] # a "basic" key
enabled = true # on
[plugins.'literal@store']
enabled = true
[plugins]
"inline@store" = {{ enabled = true }}
"off@store" = {{ enabled = false }}
[plugins."unsaid@store"]
[skills]
config = [
    {{ path = '{}', enabled = false }}, # quiet
    {{ name = "named", enabled = false }},
]
"#,
                quiet.display()
            ),
        );
        assert_eq!(
            listed(&on_this_computer(Path::new(""), Some(root))),
            [
                ("basic", "Plugin"),
                ("inline", "Plugin"),
                ("literal", "Plugin"),
                ("named", "Not matched by name"),
            ]
        );
    }

    fn with_plugin_on() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        write(
            &home.path().join(".codex/config.toml"),
            "[plugins.\"example@store\"]\nenabled = true",
        );
        home
    }

    #[test]
    fn only_the_newest_cached_version_of_a_codex_plugin_adds_skills() {
        for (old, new) in [
            ("1.0.0", "2.0.0"),
            ("9.0.0", "10.0.0"),
            ("2.0.0-rc.1", "2.0.0"),
            ("1dc19589", "1.0.0"),
            ("0a", "1b"),
            ("3.0.0", "local"),
        ] {
            let home = with_plugin_on();
            let root = home.path();
            codex_plugin(root, &format!("example/{old}/skills/kept"), "Old");
            codex_plugin(root, &format!("example/{old}/skills/removed"), "Old");
            codex_plugin(root, &format!("example/{new}/skills/added"), "New");
            codex_plugin(root, &format!("example/{new}/skills/kept"), "New");
            assert_eq!(
                listed(&on_this_computer(Path::new(""), Some(root))),
                [("added", "New"), ("kept", "New")],
                "{new} replaced {old}"
            );
        }
    }

    #[test]
    fn the_installed_version_of_a_codex_plugin_wins_while_it_is_there() {
        let home = with_plugin_on();
        let root = home.path();
        codex_plugin(root, "example/1.0.0/skills/show", "Installed");
        codex_plugin(root, "example/2.0.0/skills/show", "Newest");
        for (version, about) in [("1.0.0", "Installed"), ("gone", "Newest")] {
            let folder = root.join(CODEX_PLUGIN_CACHE).join("store/example");
            let copies = serde_json::json!([{ "installPath": folder.join(version) }]);
            write(
                &root.join(CODEX_INSTALLED_PLUGINS),
                &serde_json::json!({ "plugins": { "example@store": copies } }).to_string(),
            );
            let skills = on_this_computer(Path::new(""), Some(root));
            assert_eq!(listed(&skills), [("show", about)]);
        }
    }

    #[test]
    fn a_skill_the_provider_turned_off_is_not_found_on_this_computer_either() {
        let home = tempfile::tempdir().unwrap();
        for folder in ["off", "same-name", "nameless-path", "on"] {
            skill(home.path(), &format!(".codex/skills/{folder}"), "Local");
        }
        let local = on_this_computer(Path::new(""), Some(home.path()));
        assert_eq!(local.len(), 4);
        let mut path = home.path().join(".codex/skills/./off/SKILL.md");
        if cfg!(windows) {
            path = path
                .to_string_lossy()
                .to_uppercase()
                .replace('\\', "/")
                .into();
        }
        let elsewhere = home.path().join("elsewhere/SKILL.md");
        let remote = serde_json::from_value(serde_json::json!({
            "skills": [
                {"name":"plugin:off","description":"","path":path,"enabled":false},
                {"name":"same-name","description":"","path":elsewhere,"enabled":false},
                {"name":"nameless-path","description":"","path":" ","enabled":false}
            ],
            "slashCommands": []
        }))
        .unwrap();
        assert_eq!(
            listed(&merge_remote(&local, &remote)),
            [("on", "Local"), ("same-name", "Local")]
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
