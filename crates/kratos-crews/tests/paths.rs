use kratos_crews::paths::{RepoPath, RepoPathError};

#[test]
fn a_path_inside_the_repository_is_kept_with_forward_slashes() {
    for (raw, kept) in [("src/a.ts", "src/a.ts"), (".\\src\\a.ts", "src/a.ts")] {
        assert_eq!(RepoPath::new(raw).unwrap().as_str(), kept);
    }
}

#[test]
fn a_path_that_leaves_the_repository_is_refused() {
    let climbing = "src/../../etc/passwd";
    assert_eq!(
        RepoPath::new(climbing),
        Err(RepoPathError::Climbs(climbing.to_owned()))
    );
    for rooted in ["C:/Windows/win.ini", "/etc/passwd", ""] {
        assert_eq!(
            RepoPath::new(rooted),
            Err(RepoPathError::Rooted(rooted.to_owned()))
        );
    }
}

#[test]
fn a_path_windows_would_read_differently_is_refused() {
    for odd in ["src//a.ts", "src/a.ts.", "src/a.ts ", "src/\u{7}a.ts"] {
        assert_eq!(
            RepoPath::new(odd),
            Err(RepoPathError::InvalidComponent(odd.to_owned()))
        );
    }
}
