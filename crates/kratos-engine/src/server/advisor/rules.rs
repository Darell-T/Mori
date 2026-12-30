use std::collections::HashSet;
use std::path::Path;

use kratos_protocol::CappedText;

const RULES_FILE: &str = "BABYSITTER.md";
const MOST_OF_A_FILE: usize = 16 * 1024;
const MOST_RULES: usize = 32 * 1024;

pub(super) async fn load_babysitter_rules(home: &Path, folder: &Path) -> Option<String> {
    let mut files = vec![home.join(RULES_FILE)];
    for folder in from_git_root_to(folder).await {
        files.push(folder.join(RULES_FILE));
        files.push(folder.join(".mori").join(RULES_FILE));
    }
    let mut seen = HashSet::new();
    let mut rules = Vec::new();
    for file in files {
        let Ok(canonical) = tokio::fs::canonicalize(&file).await else {
            continue;
        };
        if seen.insert(canonical) {
            rules.extend(rules_in(&file).await);
        }
    }
    (!rules.is_empty()).then(|| CappedText::keeping_both_ends(&rules.join("\n\n"), MOST_RULES).text)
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

async fn rules_in(file: &Path) -> Option<String> {
    let text = match tokio::fs::read_to_string(file).await {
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
