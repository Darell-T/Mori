use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const ASSETS: &str = "crates/kratos-app/assets";
const ICONS: &str = "crates/kratos-app/assets/icons";
const SOURCES: &str = "crates/kratos-app/src";

fn root_from_args() -> Result<PathBuf, String> {
    let mut args = std::env::args_os().skip(1);
    let Some(flag) = args.next() else {
        return Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    };
    if flag != "--root" {
        return Err(format!("unknown argument {}", flag.to_string_lossy()));
    }
    let Some(path) = args.next() else {
        return Err("--root requires a folder path".to_owned());
    };
    if args.next().is_some() {
        return Err("expected at most --root <path>".to_owned());
    }
    Ok(PathBuf::from(path))
}

fn main() -> ExitCode {
    let root = match root_from_args() {
        Ok(root) => root,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    match check(&root) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(report) => {
            eprintln!("{report}");
            ExitCode::FAILURE
        }
    }
}

fn check(root: &Path) -> Result<String, String> {
    let assets = root.join(ASSETS);
    let mut icons: Vec<String> = files_with_extension(&root.join(ICONS), "svg")?
        .iter()
        .map(|path| icon_path(&assets, path))
        .collect();
    icons.sort_unstable();
    let sources = files_with_extension(&root.join(SOURCES), "rs")?
        .iter()
        .map(|path| read(path))
        .collect::<Result<Vec<_>, _>>()?;
    verdict(&icons, &sources)
}

fn verdict(icons: &[String], sources: &[String]) -> Result<String, String> {
    let unused = unreferenced(icons, sources);
    if unused.is_empty() {
        return Ok(format!("{} icon SVGs, all referenced", icons.len()));
    }
    let mut report = String::new();
    for icon in &unused {
        report += &format!("{ASSETS}/{icon}: not referenced in {SOURCES}\n");
    }
    report += &format!("{} unused icon SVGs. Delete them.", unused.len());
    Err(report)
}

fn unreferenced<'a>(icons: &'a [String], sources: &[String]) -> Vec<&'a str> {
    icons
        .iter()
        .map(String::as_str)
        .filter(|icon| !sources.iter().any(|source| source.contains(icon)))
        .collect()
}

fn icon_path(assets: &Path, path: &Path) -> String {
    path.strip_prefix(assets)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn files_with_extension(folder: &Path, wanted: &str) -> Result<Vec<PathBuf>, String> {
    let cannot_list = |error| format!("cannot list {}: {error}", folder.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).map_err(cannot_list)? {
        let path = entry.map_err(cannot_list)?.path();
        if path.is_dir() {
            files.extend(files_with_extension(&path, wanted)?);
        } else if path
            .extension()
            .is_some_and(|extension| extension == wanted)
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(texts: &[&str]) -> Vec<String> {
        texts.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn referenced_icons_pass_with_a_count() {
        let icons = owned(&["icons/lock.svg", "icons/files/rust.svg"]);
        let sources = owned(&[
            "const LOCK: &str = \"icons/lock.svg\";",
            "const RUST: &[u8] = include_bytes!(\"../assets/icons/files/rust.svg\");",
        ]);
        assert_eq!(
            verdict(&icons, &sources),
            Ok("2 icon SVGs, all referenced".to_owned())
        );
    }

    #[test]
    fn an_unreferenced_icon_fails_and_is_named() {
        let icons = owned(&["icons/lock.svg", "icons/unused.svg"]);
        let sources = owned(&["const LOCK: &str = \"icons/lock.svg\";"]);
        assert_eq!(unreferenced(&icons, &sources), vec!["icons/unused.svg"]);
        let report = verdict(&icons, &sources).unwrap_err();
        assert!(report.contains("crates/kratos-app/assets/icons/unused.svg"));
        assert!(!report.contains("icons/lock.svg"));
    }

    #[test]
    fn an_icon_is_not_covered_by_the_same_name_in_another_folder() {
        let icons = owned(&["icons/lock.svg"]);
        let sources = owned(&["const LOCK: &str = \"icons/files/lock.svg\";"]);
        assert_eq!(unreferenced(&icons, &sources), vec!["icons/lock.svg"]);
    }

    #[test]
    fn icon_paths_are_relative_to_the_assets_with_forward_slashes() {
        let assets = Path::new("assets");
        let nested = assets.join("icons").join("files").join("rust.svg");
        assert_eq!(icon_path(assets, &nested), "icons/files/rust.svg");
    }
}
