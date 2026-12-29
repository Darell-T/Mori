use std::collections::BTreeMap;

use kratos_protocol::VanishedTests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Python,
    JavaScript,
    Go,
}

#[derive(Clone, Copy, Default)]
struct Found {
    on: usize,
    off: usize,
}

impl Found {
    fn all(self) -> usize {
        self.on + self.off
    }
}

#[derive(Default)]
struct Side {
    tests: BTreeMap<String, Found>,
    marks: Vec<String>,
    latest: Option<String>,
}

#[derive(Default)]
struct Patch {
    language: Option<Language>,
    before: Side,
    after: Side,
}

pub fn vanished_tests(patch: &str) -> VanishedTests {
    let mut read = Patch::default();
    for line in patch.lines() {
        if let Some(paths) = line.strip_prefix("diff --git ") {
            read.language = language_of(paths);
            read.leave_place();
        } else if line.starts_with("@@") {
            read.leave_place();
        } else if !line.starts_with("--- ") && !line.starts_with("+++ ") {
            read.read_code(line);
        }
    }
    compare(&read.before.tests, &read.after.tests)
}

impl Patch {
    fn leave_place(&mut self) {
        self.before.leave_place();
        self.after.leave_place();
    }

    fn read_code(&mut self, line: &str) {
        let Some(language) = self.language else {
            return;
        };
        match line.split_at_checked(1) {
            Some((" ", code)) => {
                self.before.read(language, code);
                self.after.read(language, code);
            }
            Some(("-", code)) => self.before.read(language, code),
            Some(("+", code)) => self.after.read(language, code),
            _ => {}
        }
    }
}

fn compare(before: &BTreeMap<String, Found>, after: &BTreeMap<String, Found>) -> VanishedTests {
    let mut vanished = VanishedTests::default();
    for (name, was) in before {
        let is = after.get(name).copied().unwrap_or_default();
        if is.all() < was.all() {
            vanished.removed.push(name.clone());
        }
        if is.on < was.on && is.off > was.off {
            vanished.switched_off.push(name.clone());
        }
    }
    vanished
}

fn language_of(paths: &str) -> Option<Language> {
    let (_, ending) = paths.rsplit_once('.')?;
    match ending.trim_end_matches('"') {
        "rs" => Some(Language::Rust),
        "py" => Some(Language::Python),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => Some(Language::JavaScript),
        "go" => Some(Language::Go),
        _ => None,
    }
}

impl Side {
    fn leave_place(&mut self) {
        self.marks.clear();
        self.latest = None;
    }

    fn read(&mut self, language: Language, code: &str) {
        let code = code.trim();
        match language {
            Language::Rust => self.read_rust(code),
            Language::Python => self.read_python(code),
            Language::JavaScript => self.read_javascript(code),
            Language::Go => self.read_go(code),
        }
    }

    fn found(&mut self, name: &str, switch: Switch) {
        let found = self.tests.entry(name.to_owned()).or_default();
        match switch {
            Switch::On => found.on += 1,
            Switch::Off => found.off += 1,
        }
        self.latest = Some(name.to_owned());
        self.marks.clear();
    }

    fn is_marked(&self, wanted: impl Fn(&str) -> bool) -> bool {
        self.marks.iter().any(|mark| wanted(mark))
    }

    fn read_rust(&mut self, code: &str) {
        if code.starts_with("#[") {
            self.marks.push(code.to_owned());
        } else if let Some((_, rest)) = code.split_once("fn ") {
            let is_test = self.is_marked(|mark| {
                let name = mark.trim_start_matches("#[");
                let name = name.split(['(', ']']).next().unwrap_or(name);
                name == "rstest" || name.rsplit("::").next() == Some("test")
            });
            let switch = switch_off_if(self.is_marked(|mark| mark.starts_with("#[ignore")));
            if is_test {
                self.found(name_at_start(rest), switch);
            }
            self.marks.clear();
        } else if !code.is_empty() && !code.starts_with("//") {
            self.marks.clear();
        }
    }

    fn read_python(&mut self, code: &str) {
        if code.starts_with('@') {
            self.marks.push(code.to_owned());
            return;
        }
        let signature = code.strip_prefix("async ").unwrap_or(code);
        if let Some(rest) = signature.strip_prefix("def ")
            && rest.starts_with("test")
        {
            let is_off = self.is_marked(|mark| {
                mark.contains(".skip") && !mark.contains("skipif") && !mark.contains("skipIf")
            });
            self.found(name_at_start(rest), switch_off_if(is_off));
        } else if !code.is_empty() {
            self.marks.clear();
        }
    }

    fn read_javascript(&mut self, code: &str) {
        let Some((call, rest)) = code.split_once('(') else {
            return;
        };
        let switch = match call {
            "it" | "test" | "it.only" | "test.only" | "it.concurrent" | "test.concurrent" => {
                Switch::On
            }
            "it.skip" | "test.skip" | "xit" | "xtest" | "it.todo" | "test.todo" => Switch::Off,
            _ => return,
        };
        let Some(quote) = rest.chars().next().filter(|c| ['\'', '"', '`'].contains(c)) else {
            return;
        };
        if let Some(name) = rest[1..].split(quote).next() {
            self.found(name, switch);
        }
    }

    fn read_go(&mut self, code: &str) {
        if let Some(rest) = code.strip_prefix("func ") {
            self.latest = None;
            if rest.starts_with("Test") {
                self.found(name_at_start(rest), Switch::On);
            }
        } else if ["t.Skip(", "t.SkipNow(", "t.Skipf("]
            .iter()
            .any(|call| code.starts_with(call))
            && let Some(latest) = self.latest.take()
            && let Some(found) = self.tests.get_mut(&latest)
        {
            found.on -= 1;
            found.off += 1;
        }
    }
}

fn switch_off_if(is_off: bool) -> Switch {
    if is_off { Switch::Off } else { Switch::On }
}

fn name_at_start(code: &str) -> &str {
    let end = code
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(code.len());
    &code[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gone(removed: &[&str], switched_off: &[&str]) -> VanishedTests {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        VanishedTests {
            removed: owned(removed),
            switched_off: owned(switched_off),
        }
    }

    #[test]
    fn removed_and_ignored_rust_tests_are_named() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,9 +1,7 @@\n\
            -    #[test]\n-    fn old() {}\n     #[tokio::test]\n+    #[ignore]\n     async fn slow() {}\n     fn helper() {}\n";
        assert_eq!(vanished_tests(patch), gone(&["old"], &["slow"]));
    }

    #[test]
    fn a_moved_or_edited_test_has_not_vanished() {
        let patch = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-def test_a():\n\
            diff --git a/b.py b/b.py\n@@ -0,0 +1,3 @@\n+def test_a():\n+@pytest.mark.skipif(True)\n+def test_b():\n";
        assert_eq!(vanished_tests(patch), VanishedTests::default());
    }

    #[test]
    fn python_javascript_and_go_tests_are_read() {
        let patch = "diff --git a/a.py b/a.py\n@@ -1,2 +1,3 @@\n+@pytest.mark.skip(reason='x')\n def test_a():\n\
            diff --git a/a.test.ts b/a.test.ts\n@@ -1,2 +1 @@\n-it('keeps its width', () => {\n-test('opens', () => {\n+test.skip('opens', () => {\n\
            diff --git a/a_test.go b/a_test.go\n@@ -1,2 +1,3 @@\n func TestA(t *testing.T) {\n+\tt.Skip(\"later\")\n";
        assert_eq!(
            vanished_tests(patch),
            gone(&["keeps its width"], &["TestA", "opens", "test_a"])
        );
    }

    #[test]
    fn a_test_with_the_same_name_elsewhere_hides_nothing() {
        let patch = "diff --git a/a.py b/a.py\n@@ -1 +0,0 @@\n-def test_login():\n\
            diff --git a/b.py b/b.py\n@@ -1,1 +1,2 @@\n def test_login():\n+    pass\n";
        assert_eq!(vanished_tests(patch), gone(&["test_login"], &[]));
    }

    #[test]
    fn a_removed_test_and_its_switched_off_twin_are_both_named() {
        let patch = "diff --git a/a.py b/a.py\n@@ -1 +0,0 @@\n-def test_login():\n\
            diff --git a/b.py b/b.py\n@@ -1,1 +1,2 @@\n+@pytest.mark.skip\n def test_login():\n";
        assert_eq!(
            vanished_tests(patch),
            gone(&["test_login"], &["test_login"])
        );
    }

    #[test]
    fn file_headers_and_other_files_are_not_code() {
        let patch = "diff --git a/notes.md b/notes.md\n@@ -1 +0,0 @@\n-def test_a():\n\
            diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n def test_b():\n";
        assert_eq!(vanished_tests(patch), VanishedTests::default());
    }
}
