use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kratos_protocol::CappedText;

const RULES_FILE: &str = "BABYSITTER.md";
const MOST_OF_A_FILE: usize = 16 * 1024;
const MOST_RULES: usize = 32 * 1024;

pub(super) async fn load_babysitter_rules(home: &Path, folder: &Path) -> Option<String> {
    let of_the_user = home.join(RULES_FILE);
    let mut files = Vec::new();
    if let Ok(canonical) = tokio::fs::canonicalize(&of_the_user).await {
        files.push((of_the_user, canonical));
    }
    files.extend(project_files(folder).await);
    let mut seen = HashSet::new();
    let mut rules = Vec::new();
    for (named, canonical) in files {
        if seen.insert(canonical.clone()) {
            rules.extend(rules_in(&named, &canonical).await);
        }
    }
    (!rules.is_empty()).then(|| CappedText::keeping_both_ends(&rules.join("\n\n"), MOST_RULES).text)
}

async fn project_files(folder: &Path) -> Vec<(PathBuf, PathBuf)> {
    let folders = from_git_root_to(folder).await;
    let Ok(root) = tokio::fs::canonicalize(folders[0]).await else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for folder in folders {
        for named in [
            folder.join(RULES_FILE),
            folder.join(".mori").join(RULES_FILE),
        ] {
            if let Some(canonical) = inside(&root, &named).await {
                files.push((named, canonical));
            }
        }
    }
    files
}

async fn inside(canonical_root: &Path, file: &Path) -> Option<PathBuf> {
    let canonical = tokio::fs::canonicalize(file).await.ok()?;
    if canonical.starts_with(canonical_root) {
        return Some(canonical);
    }
    eprintln!(
        "The advisor did not read {}, which leads outside the project",
        file.display()
    );
    None
}

async fn from_git_root_to(folder: &Path) -> Vec<&Path> {
    let mut folders = Vec::new();
    for ancestor in folder.ancestors() {
        folders.push(ancestor);
        if tokio::fs::metadata(ancestor.join(".git")).await.is_ok() {
            folders.reverse();
            return folders;
        }
    }
    vec![folder]
}

async fn rules_in(file: &Path, canonical: &Path) -> Option<String> {
    let text = match tokio::fs::read_to_string(canonical).await {
        Ok(text) => text,
        Err(error) => {
            eprintln!("The advisor could not read {}: {error}", file.display());
            return None;
        }
    };
    let text = text.trim();
    (!text.is_empty()).then(|| {
        let text = CappedText::keeping_both_ends(text, MOST_OF_A_FILE).text;
        format!("From {}:\n{text}", file.display())
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn write(folder: &Path, text: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(RULES_FILE), text).unwrap();
    }

    #[tokio::test]
    async fn rules_go_from_the_users_to_the_closest_folder() {
        let root = TempDir::new().unwrap();
        let home = root.path().join("kratos");
        let repository = root.path().join("repo");
        let folder = repository.join("crates").join("app");
        write(root.path(), "outside the repository");
        write(&home, "of the user");
        write(&repository, "of the repository");
        write(&repository.join(".mori"), "kept in .mori");
        write(&repository.join("crates"), " \n");
        write(&folder, "of the folder\n");
        fs::create_dir(repository.join(".git")).unwrap();

        let rules = load_babysitter_rules(&home, &folder).await.unwrap();

        let said: Vec<&str> = rules
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with("From "))
            .collect();
        assert_eq!(
            said,
            [
                "of the user",
                "of the repository",
                "kept in .mori",
                "of the folder"
            ]
        );
    }

    #[tokio::test]
    async fn without_a_repository_only_the_folder_itself_counts() {
        let root = TempDir::new().unwrap();
        let folder = root.path().join("notes");
        fs::create_dir(&folder).unwrap();
        write(root.path(), "outside");
        assert_eq!(load_babysitter_rules(&folder, &folder).await, None);

        write(&folder, "inside");
        let rules = load_babysitter_rules(&folder, &folder).await.unwrap();
        assert_eq!(rules.matches("inside").count(), 1, "{rules}");
        assert!(!rules.contains("outside"), "{rules}");
    }

    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir, symlink_file};

    #[cfg(unix)]
    use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};

    fn is_linked(made: std::io::Result<()>) -> bool {
        const PRIVILEGE_NOT_HELD: i32 = 1314;
        match made {
            Ok(()) => true,
            Err(error) if cfg!(windows) && error.raw_os_error() == Some(PRIVILEGE_NOT_HELD) => {
                eprintln!("skipped: this account may not make symlinks");
                false
            }
            Err(error) => panic!("cannot make the symlink: {error}"),
        }
    }

    fn repository_beside_a_secret(root: &TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        let repository = root.path().join("repo");
        let outside = root.path().join("repo-outside");
        fs::create_dir_all(repository.join(".git")).unwrap();
        write(&outside, "secret");
        (repository, outside)
    }

    #[tokio::test]
    async fn only_a_file_whose_real_path_is_under_the_root_is_inside_it() {
        let root = TempDir::new().unwrap();
        let (repository, outside) = repository_beside_a_secret(&root);
        write(&repository, "own");
        let canonical = fs::canonicalize(&repository).unwrap();

        let own = repository.join(RULES_FILE);
        assert_eq!(
            inside(&canonical, &own).await,
            Some(fs::canonicalize(&own).unwrap())
        );
        assert_eq!(inside(&canonical, &outside.join(RULES_FILE)).await, None);
        let climbs_out = repository.join("..").join("repo-outside").join(RULES_FILE);
        assert_eq!(inside(&canonical, &climbs_out).await, None);
    }

    #[tokio::test]
    async fn a_rules_file_that_links_out_of_the_project_is_not_read() {
        let root = TempDir::new().unwrap();
        let (repository, outside) = repository_beside_a_secret(&root);
        if !is_linked(symlink_file(
            outside.join(RULES_FILE),
            repository.join(RULES_FILE),
        )) {
            return;
        }

        assert_eq!(
            load_babysitter_rules(&root.path().join("kratos"), &repository).await,
            None
        );
    }

    #[tokio::test]
    async fn a_mori_folder_that_links_out_of_the_project_is_not_read() {
        let root = TempDir::new().unwrap();
        let (repository, outside) = repository_beside_a_secret(&root);
        if !is_linked(symlink_dir(&outside, repository.join(".mori"))) {
            return;
        }

        assert_eq!(
            load_babysitter_rules(&root.path().join("kratos"), &repository).await,
            None
        );
    }

    #[tokio::test]
    async fn the_users_own_rules_may_be_a_link() {
        let root = TempDir::new().unwrap();
        let (repository, elsewhere) = repository_beside_a_secret(&root);
        let home = root.path().join("kratos");
        fs::create_dir(&home).unwrap();
        if !is_linked(symlink_file(
            elsewhere.join(RULES_FILE),
            home.join(RULES_FILE),
        )) {
            return;
        }

        let rules = load_babysitter_rules(&home, &repository).await.unwrap();
        assert!(rules.ends_with("secret"), "{rules}");
    }

    #[tokio::test]
    async fn long_rules_are_cut() {
        let root = TempDir::new().unwrap();
        let repository = root.path().join("repo");
        fs::create_dir_all(repository.join(".git")).unwrap();
        write(&repository, &"a".repeat(2 * MOST_OF_A_FILE));
        let one = load_babysitter_rules(root.path(), &repository)
            .await
            .unwrap();
        assert_eq!(one.matches("bytes left out").count(), 1);
        assert!(one.len() < MOST_OF_A_FILE + 1024);

        write(root.path(), &"b".repeat(MOST_OF_A_FILE));
        write(&repository.join(".mori"), &"c".repeat(MOST_OF_A_FILE));
        let all = load_babysitter_rules(root.path(), &repository)
            .await
            .unwrap();
        assert!(all.len() < MOST_RULES + 1024);
    }
}
