use std::{collections::BTreeMap, ops::Range};

use gpui::SharedString;

use crate::{advisor::Switch, file_icon::FileIcon, skills::Skill, text_box::Tag};

const MOST: usize = 50;
const ENDS_A_NAME: [char; 9] = ['.', ',', ':', ';', '!', '?', ')', '\'', '"'];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sign {
    Skill,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Typing {
    pub(crate) sign: Sign,
    pub(crate) range: Range<usize>,
    pub(crate) query: String,
}

impl Typing {
    pub(crate) fn at(text: &str, cursor: usize) -> Option<Self> {
        let before = text.get(..cursor)?;
        let start = before
            .char_indices()
            .rfind(|(_, letter)| letter.is_whitespace())
            .map_or(0, |(at, letter)| at + letter.len_utf8());
        let word = &before[start..];
        let (sign, query) = if let Some(query) = word.strip_prefix('/') {
            (Sign::Skill, query)
        } else {
            (Sign::File, word.strip_prefix('@')?)
        };
        if sign == Sign::Skill && query.contains('/') {
            return None;
        }
        Some(Self {
            sign,
            range: start..cursor,
            query: query.to_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathKind {
    File,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Aside,
    Advisor(Switch),
    Skill(Skill),
    Path { path: SharedString, kind: PathKind },
}

const ASIDE: &str = "btw";
pub(crate) const ADVISOR: &str = "advisor";

pub(crate) fn command_in(text: &str) -> Option<&'static str> {
    let word = text.trim().strip_prefix('/')?;
    if word == ADVISOR {
        return Some(ADVISOR);
    }
    let after = word.strip_prefix(ASIDE)?;
    (after.is_empty() || after.starts_with(char::is_whitespace)).then_some(ASIDE)
}

impl Choice {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Aside => ASIDE,
            Self::Advisor(_) => ADVISOR,
            Self::Skill(skill) => &skill.name,
            Self::Path { path, .. } => split(path).1,
        }
    }

    pub(crate) fn icon(&self) -> Option<FileIcon> {
        match self {
            Self::Aside | Self::Advisor(_) | Self::Skill(_) => None,
            Self::Path { path, kind } => Some(icon(path, *kind)),
        }
    }
}

fn icon(path: &str, kind: PathKind) -> FileIcon {
    let name = split(path).1;
    match kind {
        PathKind::File => FileIcon::file(name),
        PathKind::Folder => FileIcon::folder(name, false),
    }
}

pub(crate) fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn rank(name: &str, query: &str) -> Option<usize> {
    match name.to_lowercase().find(query)? {
        0 => Some(0),
        _ => Some(1),
    }
}

pub(crate) fn skills(commands: Vec<Choice>, skills: &[Skill], query: &str) -> Vec<Choice> {
    let query = query.to_lowercase();
    let mut found: Vec<(usize, Choice)> = commands
        .into_iter()
        .chain(
            skills
                .iter()
                .filter(|skill| ![ASIDE, ADVISOR].contains(&skill.name.as_ref()))
                .cloned()
                .map(Choice::Skill),
        )
        .filter_map(|choice| Some((rank(choice.name(), &query)?, choice)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found
        .into_iter()
        .map(|(_, choice)| choice)
        .take(MOST)
        .collect()
}

pub(crate) fn paths(files: &[SharedString], folders: &[SharedString], query: &str) -> Vec<Choice> {
    let query = query.to_lowercase();
    let of_kind = |paths: &[SharedString], kind| -> Vec<(usize, usize, SharedString, PathKind)> {
        paths
            .iter()
            .filter_map(|path| {
                let rank = rank(split(path).1, &query)
                    .or_else(|| path.to_lowercase().contains(&query).then_some(2))?;
                Some((rank, path.matches('/').count(), path.clone(), kind))
            })
            .collect()
    };
    let mut found = of_kind(files, PathKind::File);
    found.extend(of_kind(folders, PathKind::Folder));
    found.sort_by(|one, other| {
        (one.0, one.3, one.1, &one.2).cmp(&(other.0, other.3, other.1, &other.2))
    });
    found
        .into_iter()
        .take(MOST)
        .map(|(_, _, path, kind)| Choice::Path { path, kind })
        .collect()
}

#[derive(Default)]
pub(crate) struct Picked(BTreeMap<String, (SharedString, PathKind)>);

impl Picked {
    pub(crate) fn tag_for(&mut self, path: &SharedString, kind: PathKind) -> String {
        let mut start = path.len() - split(path).1.len();
        loop {
            let tag = format!("@{}", &path[start..]);
            let taken = self.0.get(&tag).is_some_and(|(other, _)| other != path);
            if !taken || start == 0 {
                self.0.insert(tag.clone(), (path.clone(), kind));
                return tag;
            }
            start = path[..start - 1].rfind('/').map_or(0, |at| at + 1);
        }
    }

    fn within(&self, text: &str) -> Vec<(Range<usize>, &SharedString, PathKind)> {
        let mut found: Vec<_> = self
            .0
            .iter()
            .flat_map(|(tag, (path, kind))| {
                text.match_indices(tag.as_str())
                    .map(|(at, tag)| at..at + tag.len())
                    .filter(|range| stands_alone(text, range))
                    .map(move |range| (range, path, *kind))
            })
            .collect();
        found.sort_by_key(|(range, ..)| range.start);
        found
    }

    pub(crate) fn tags(&self, text: &str) -> Vec<Tag> {
        self.within(text)
            .into_iter()
            .map(|(range, path, kind)| Tag {
                range,
                icon: Some(icon(path, kind)),
            })
            .collect()
    }

    pub(crate) fn with_whole_paths(&self, text: &str) -> String {
        let mut whole = text.to_owned();
        for (range, path, _) in self.within(text).into_iter().rev() {
            whole.replace_range(range, &format!("@{path}"));
        }
        whole
    }
}

fn stands_alone(text: &str, range: &Range<usize>) -> bool {
    let before = text[..range.start].chars().next_back();
    let mut after = text[range.end..].chars();
    let ends = match after.next() {
        None => true,
        Some(letter) if letter.is_whitespace() => true,
        Some(letter) => {
            ENDS_A_NAME.contains(&letter) && !after.next().is_some_and(char::is_alphanumeric)
        }
    };
    before.is_none_or(char::is_whitespace) && ends
}

pub(crate) fn named<'a>(text: &str, skills: &'a [Skill]) -> Vec<(Range<usize>, &'a Skill)> {
    text.match_indices('/')
        .filter_map(|(at, _)| {
            let word = text[at + 1..].split(char::is_whitespace).next()?;
            let name = word.trim_end_matches(ENDS_A_NAME);
            let range = at..at + 1 + name.len();
            let skill = skills.iter().find(|skill| skill.name == name)?;
            stands_alone(text, &range).then_some((range, skill))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.to_owned().into(),
            about: SharedString::default(),
            source: crate::skills::SkillSource::File(format!("/skills/{name}/SKILL.md").into()),
        }
    }

    fn names(choices: &[Choice]) -> Vec<&str> {
        choices.iter().map(Choice::name).collect()
    }

    #[test]
    fn the_word_at_the_cursor_opens_a_list_only_after_a_space() {
        let typing = Typing::at("look at @side", 13).expect("a file");
        assert_eq!((typing.sign, typing.range), (Sign::File, 8..13));
        assert_eq!(Typing::at("/", 1).expect("a skill").sign, Sign::Skill);
        assert_eq!(Typing::at("fix\n/re", 7).expect("a skill").query, "re");
        assert_eq!(Typing::at("me@home", 7), None);
        assert_eq!(Typing::at("src/main", 8), None);
        assert_eq!(Typing::at("/usr/bin", 8), None);
        assert_eq!(Typing::at("/review now", 11), None);
    }

    #[test]
    fn names_that_start_with_the_letters_come_first() {
        let all = [skill("code-review"), skill("commit"), skill("review")];
        assert_eq!(
            names(&skills(Vec::new(), &all, "re")),
            ["review", "code-review"]
        );
        let commands = vec![Choice::Aside, Choice::Advisor(Switch::On)];
        let with_commands = skills(commands, &all, "");
        assert_eq!(names(&with_commands)[..2], [ASIDE, ADVISOR]);
        let files = ["docs/inside.md", "src/sidebar.rs", "side/x.rs"].map(SharedString::from);
        let folders = ["side"].map(SharedString::from);
        assert_eq!(
            names(&paths(&files, &folders, "side")),
            ["sidebar.rs", "side", "inside.md", "x.rs"]
        );
    }

    #[test]
    fn two_files_with_one_name_get_tags_that_differ() {
        let mut picked = Picked::default();
        let mut tag = |path: &'static str| picked.tag_for(&path.into(), PathKind::File);
        assert_eq!(tag("app/src/mod.rs"), "@mod.rs");
        assert_eq!(tag("app/src/mod.rs"), "@mod.rs");
        assert_eq!(tag("app/tests/mod.rs"), "@tests/mod.rs");
        assert_eq!(tag("mod.rs"), "@mod.rs");
    }

    #[test]
    fn the_agent_reads_whole_paths_where_the_box_shows_names() {
        let mut picked = Picked::default();
        picked.tag_for(&"app/src/side.rs".into(), PathKind::File);
        picked.tag_for(&"notes/my list.md".into(), PathKind::File);
        assert_eq!(
            picked.with_whole_paths("Match @side.rs, then @my list.md. Not @side.rs2 or a@side.rs"),
            "Match @app/src/side.rs, then @notes/my list.md. Not @side.rs2 or a@side.rs"
        );
        assert_eq!(picked.tags("Match @side.rs, please")[0].range, 6..14);
    }

    #[test]
    fn a_skill_is_named_wherever_it_stands_as_a_word() {
        let all = [skill("review")];
        let ranges = |text| -> Vec<Range<usize>> {
            named(text, &all).into_iter().map(|(at, _)| at).collect()
        };
        assert_eq!(ranges("Use /review, then /commit"), vec![4..11]);
        assert_eq!(ranges("/review"), vec![0..7]);
        assert!(ranges("see docs/review or /reviewer").is_empty());
    }
}
