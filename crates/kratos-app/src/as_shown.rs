use std::path::Path;

use gpui::SharedString;

const TRUSTED_PLACES: [&str; 12] = [
    "c:/windows/system32/",
    "c:/windows/syswow64/",
    "c:/windows/sysnative/",
    "c:/program files/powershell/",
    "c:/program files/git/bin/",
    "c:/program files/git/usr/bin/",
    "/bin/",
    "/usr/bin/",
    "/usr/local/bin/",
    "/opt/homebrew/bin/",
    "/snap/bin/",
    "/run/current-system/sw/bin/",
];
const QUIET_POWERSHELL_FLAGS: [&str; 3] = ["-noprofile", "-nologo", "-noninteractive"];

pub(crate) fn command(command: &str) -> SharedString {
    inner_command(command)
        .unwrap_or_else(|| command.to_owned())
        .into()
}

fn inner_command(command: &str) -> Option<String> {
    let mut words = words(command)?;
    let script = words.pop().filter(|script| !script.trim().is_empty())?;
    let (program, flags) = words.split_first()?;
    let flags: Vec<String> = flags.iter().map(|flag| flag.to_lowercase()).collect();
    is_only_a_wrapper(&shell_name(program)?, &flags).then_some(script)
}

fn shell_name(program: &str) -> Option<String> {
    let program = program.replace('\\', "/").to_lowercase();
    let (place, name) = match program.rfind('/') {
        Some(slash) => program.split_at(slash + 1),
        None => ("", program.as_str()),
    };
    let is_trusted = place.is_empty()
        || TRUSTED_PLACES
            .iter()
            .any(|trusted| place.starts_with(trusted) && !place.contains(".."));
    is_trusted.then(|| name.strip_suffix(".exe").unwrap_or(name).to_owned())
}

fn is_only_a_wrapper(shell: &str, flags: &[String]) -> bool {
    let Some((last, before)) = flags.split_last() else {
        return false;
    };
    let last = last.as_str();
    match shell {
        "powershell" | "pwsh" => {
            matches!(last, "-command" | "-c")
                && before
                    .iter()
                    .all(|flag| QUIET_POWERSHELL_FLAGS.contains(&flag.as_str()))
        }
        "bash" | "sh" | "zsh" => before.is_empty() && matches!(last, "-c" | "-lc"),
        "cmd" => {
            last == "/c"
                && before
                    .iter()
                    .all(|flag| matches!(flag.as_str(), "/d" | "/s"))
        }
        _ => false,
    }
}

fn words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut letters = command.trim().chars();
    while let Some(letter) = letters.next() {
        match letter {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => single_quoted(&mut letters, word.get_or_insert_default())?,
            '"' => double_quoted(&mut letters, word.get_or_insert_default())?,
            plain if plain.is_alphanumeric() || "_-./:=+,@%".contains(plain) => {
                word.get_or_insert_default().push(plain);
            }
            _ => return None,
        }
    }
    words.extend(word);
    Some(words)
}

fn single_quoted(letters: &mut std::str::Chars, word: &mut String) -> Option<()> {
    loop {
        match letters.next()? {
            '\'' => return Some(()),
            letter => word.push(letter),
        }
    }
}

fn double_quoted(letters: &mut std::str::Chars, word: &mut String) -> Option<()> {
    loop {
        match letters.next()? {
            '"' => return Some(()),
            '$' | '`' => return None,
            '\\' => match letters.next()? {
                escaped @ ('"' | '\\' | '$' | '`') => word.push(escaped),
                '\n' => {}
                other => word.extend(['\\', other]),
            },
            letter => word.push(letter),
        }
    }
}

pub(crate) fn path(path: &str, folder: &Path) -> SharedString {
    inside(path, &folder.to_string_lossy())
        .unwrap_or_else(|| path.to_owned())
        .into()
}

#[cfg(test)]
pub(crate) fn is_same_folder(path: &str, folder: &Path) -> bool {
    is_same_place(&forward(path), &forward(&folder.to_string_lossy()))
}

fn inside(path: &str, folder: &str) -> Option<String> {
    let (path, folder) = (forward(path), forward(folder));
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    let is_from_the_top = path.starts_with('/') || path.contains(':');
    if !is_from_the_top {
        return Some(path.strip_prefix("./").unwrap_or(&path).to_owned());
    }
    let rest = path.get(folder.len()..)?.strip_prefix('/')?;
    let is_in_folder = !folder.is_empty() && is_same_place(path.get(..folder.len())?, &folder);
    (is_in_folder && !rest.is_empty()).then(|| rest.to_owned())
}

fn is_same_place(one: &str, other: &str) -> bool {
    if other.contains(':') {
        one.eq_ignore_ascii_case(other)
    } else {
        one == other
    }
}

fn forward(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.replace('\\', "/").trim_end_matches('/').to_owned()
}

pub(crate) fn short_command(whole: &str) -> SharedString {
    first_steps(whole, 1)
}

pub(crate) fn first_steps(whole: &str, at_most: usize) -> SharedString {
    let whole = command(whole);
    let all = filled_lines(&whole).count();
    let mut steps = outside_text_blocks(&whole);
    if steps.is_empty() {
        steps = filled_lines(&whole).collect();
    }
    steps.truncate(at_most);
    let shown = steps.join("\n");
    if all > steps.len() {
        format!("{shown} …").into()
    } else {
        shown.into()
    }
}

fn filled_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

fn outside_text_blocks(script: &str) -> Vec<&str> {
    let mut outside = Vec::new();
    let mut lines = script.lines().map(str::trim_end);
    while let Some(line) = lines.next() {
        match end_of_text_block(line).filter(|&end| lines.clone().any(|line| line.starts_with(end)))
        {
            Some(end) => {
                lines.find(|line| line.starts_with(end));
            }
            None => outside.extend(filled_lines(line)),
        }
    }
    outside
}

fn end_of_text_block(line: &str) -> Option<&'static str> {
    [("@'", "'@"), ("@\"", "\"@")]
        .into_iter()
        .find_map(|(start, end)| line.ends_with(start).then_some(end))
}

pub(crate) fn one_line(text: &str) -> SharedString {
    let mut lines = filled_lines(text);
    let first = lines.next().unwrap_or_default();
    match lines.next() {
        Some(_) => format!("{first} …").into(),
        None => first.to_owned().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_around_a_command_is_left_out() {
        for (whole, inner) in [
            (
                r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command 'python -m unittest'"#,
                "python -m unittest",
            ),
            (
                r#""C:\\Program Files\\PowerShell\\7\\pwsh.exe" -NoProfile -Command "Get-Content 'a b.txt'; echo \"\$x\"""#,
                "Get-Content 'a b.txt'; echo \"$x\"",
            ),
            (
                "bash -lc 'cargo test && echo done'",
                "cargo test && echo done",
            ),
            ("/bin/sh -c ls", "ls"),
            ("cmd.exe /d /s /c 'dir src'", "dir src"),
        ] {
            assert_eq!(command(whole), inner, "{whole}");
        }
    }

    #[test]
    fn a_command_that_is_not_surely_a_plain_wrapper_is_shown_whole() {
        for whole in [
            "cargo test",
            "bash -c 'ls' && rm -rf src",
            "bash -c 'ls'; rm -rf src",
            "bash -c \"echo $(rm -rf src)\"",
            "bash -c 'ls' extra",
            "bash -c 'ls",
            "bash -c ''",
            "bash --rcfile evil -c 'ls'",
            "./bash -c 'ls'",
            "/tmp/bin/bash -c 'ls'",
            "/bin/../tmp/bash -c 'ls'",
            "powershell -ExecutionPolicy Bypass -Command 'ls'",
            "powershell -EncodedCommand ZABpAHIA",
            "PATH=/tmp bash -c 'ls'",
            "python -c 'print(1)'",
        ] {
            assert_eq!(command(whole), whole);
        }
    }

    #[test]
    fn a_path_in_the_project_is_shown_from_its_folder() {
        let windows = Path::new(r"C:\Users\me\code\demo");
        for file in [
            r"C:\Users\me\code\demo\src\convert.py",
            r"c:\users\me\code\demo\src\convert.py",
            r"\\?\C:\Users\me\code\demo\src\convert.py",
            "C:/Users/me/code/demo/src/convert.py",
            "src/convert.py",
            "./src/convert.py",
        ] {
            assert_eq!(path(file, windows), "src/convert.py", "{file}");
        }
        assert_eq!(
            path("/home/me/demo/a.rs", Path::new("/home/me/demo")),
            "a.rs"
        );
    }

    #[test]
    fn a_path_outside_the_project_stays_whole() {
        let folder = Path::new("/home/me/demo");
        for file in [
            "/home/me/demo-old/a.rs",
            "/home/me/other.rs",
            "/home/me/demo/../secret",
            "../secret",
            "/home/me/Demo/a.rs",
            "/etc/hosts",
        ] {
            assert_eq!(path(file, folder), file);
            assert_eq!(path(file, Path::new("")), file);
        }
    }

    #[test]
    fn a_folder_is_the_same_however_it_is_written() {
        assert!(is_same_folder(r"c:\code\Demo\", Path::new("C:/code/demo")));
        assert!(!is_same_folder("/code/Demo", Path::new("/code/demo")));
        assert!(!is_same_folder("/code/demo/src", Path::new("/code/demo")));
    }

    #[test]
    fn a_command_after_written_files_is_named_by_what_it_runs() {
        let files = "@'\nimport x\n\nx.go()\n'@ | Set-Content a.py\n$b = @\"\none\n\"@\n";
        let whole = format!("{files}\npython -m unittest");
        assert_eq!(short_command(&whole), "python -m unittest …");
        let only_files = short_command(files.trim_end());
        assert_eq!(only_files, "@' …", "nothing else to name it by");
        assert_eq!(short_command("echo @'\nls"), "echo @' …", "never closed");
        assert_eq!(short_command("cargo test\n"), "cargo test");
    }

    #[test]
    fn at_most_the_steps_asked_for_are_shown() {
        assert_eq!(first_steps("a\nb\nc", 3), "a\nb\nc");
        assert_eq!(first_steps("a\n\nb\nc\nd", 3), "a\nb\nc …");
    }

    #[test]
    fn a_long_script_is_named_by_its_first_line() {
        assert_eq!(one_line("cargo test"), "cargo test");
        assert_eq!(one_line("\ncd src\nls\n"), "cd src …");
    }
}
