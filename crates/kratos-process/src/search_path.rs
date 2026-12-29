use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub fn search_path() -> OsString {
    let folders = merged(
        std::env::var_os("PATH").as_deref(),
        saved_paths(),
        std::env::home_dir().as_deref(),
    );
    std::env::join_paths(folders).unwrap_or_default()
}

fn merged(current: Option<&OsStr>, saved: Vec<OsString>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    current
        .into_iter()
        .chain(saved.iter().map(OsString::as_os_str))
        .flat_map(std::env::split_paths)
        .chain(home.map(|home| home.join(".local").join("bin")))
        .filter(|folder| !folder.as_os_str().is_empty())
        .filter(|folder| std::env::join_paths([folder]).is_ok())
        .filter(|folder| seen.insert(folder.clone()))
        .collect()
}

#[cfg(not(windows))]
fn saved_paths() -> Vec<OsString> {
    Vec::new()
}

#[cfg(windows)]
fn saved_paths() -> Vec<OsString> {
    crate::windows::saved_paths()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_added_after_the_start_is_searched_last_and_only_once() {
        let current = std::env::join_paths(["one", "two"]).unwrap();
        let saved = std::env::join_paths(["two", "installed"]).unwrap();
        let folders = merged(Some(&current), vec![saved], Some(Path::new("home")));
        let expected = [
            PathBuf::from("one"),
            PathBuf::from("two"),
            PathBuf::from("installed"),
            Path::new("home").join(".local").join("bin"),
        ];
        assert_eq!(folders, expected);
    }

    #[test]
    fn everything_on_the_current_path_is_still_searched() {
        let searched: Vec<PathBuf> = std::env::split_paths(&search_path()).collect();
        let current = std::env::var_os("PATH").unwrap_or_default();
        let missing = std::env::split_paths(&current)
            .filter(|folder| !folder.as_os_str().is_empty() && !searched.contains(folder))
            .count();
        assert_eq!(missing, 0);
    }
}
