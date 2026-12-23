use std::fmt;

use globset::{Glob, GlobBuilder, GlobMatcher};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoPath(String);

impl RepoPath {
    pub fn new(raw: &str) -> Result<Self, RepoPathError> {
        let path = repo_path(raw);
        let has_drive = path
            .as_bytes()
            .get(..2)
            .is_some_and(|pair| matches!(pair, [b'a'..=b'z' | b'A'..=b'Z', b':']));
        if path.is_empty() || path.starts_with('/') || has_drive {
            return Err(RepoPathError::Rooted(raw.to_owned()));
        }
        if path.split('/').any(|part| part == "..") {
            return Err(RepoPathError::Climbs(raw.to_owned()));
        }
        if path.bytes().any(|byte| byte.is_ascii_control())
            || path
                .split('/')
                .any(|part| matches!(part, "" | ".") || part.ends_with(['.', ' ']))
        {
            return Err(RepoPathError::InvalidComponent(raw.to_owned()));
        }
        Ok(Self(path))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_inside_git(&self) -> bool {
        self.0
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(".git"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RepoPathError {
    #[error("{0:?} is not relative to the repository root.")]
    Rooted(String),
    #[error("{0:?} climbs out of the repository.")]
    Climbs(String),
    #[error("{0:?} has an invalid repository path component.")]
    InvalidComponent(String),
}

impl TryFrom<String> for RepoPath {
    type Error = RepoPathError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::new(&raw)
    }
}

impl From<RepoPath> for String {
    fn from(path: RepoPath) -> Self {
        path.0
    }
}

#[derive(Clone)]
pub struct ScopePattern {
    text: RepoPath,
    matcher: GlobMatcher,
}

impl ScopePattern {
    pub fn new(glob: &str) -> Result<ScopePattern, PatternError> {
        let text = RepoPath::new(glob.trim())?;
        let matcher = compile(&text.as_str().to_lowercase())?.compile_matcher();
        Ok(ScopePattern { text, matcher })
    }

    pub fn as_str(&self) -> &str {
        self.text.as_str()
    }

    pub fn covers(&self, path: &str) -> bool {
        self.matcher.is_match(repo_path(path).to_lowercase())
    }
}

impl fmt::Debug for ScopePattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ScopePattern({:?})", self.text.as_str())
    }
}

impl PartialEq for ScopePattern {
    fn eq(&self, other: &ScopePattern) -> bool {
        self.text == other.text
    }
}

impl Eq for ScopePattern {}

impl Serialize for ScopePattern {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.text.as_str())
    }
}

impl<'de> Deserialize<'de> for ScopePattern {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ScopePattern, D::Error> {
        let text = String::deserialize(deserializer)?;
        ScopePattern::new(&text).map_err(serde::de::Error::custom)
    }
}

pub(crate) fn repo_path(raw: &str) -> String {
    let mut path = raw.replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    path
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("`{pattern}` is not a valid glob: {reason}")]
    NotAGlob { pattern: String, reason: String },
    #[error(transparent)]
    InvalidPath(#[from] RepoPathError),
}

pub(crate) fn compile(glob: &str) -> Result<Glob, PatternError> {
    GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .map_err(|error| PatternError::NotAGlob {
            pattern: glob.to_owned(),
            reason: error.kind().to_string(),
        })
}
