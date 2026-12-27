#!/usr/bin/env python3
"""Warns when a branch adds a Rust struct or enum that looks like one the workspace already has.

It only warns: a run over the repository always exits 0. `--self-test` checks the detection itself on
made-up types, and is the one mode that can fail.
"""

import argparse
import bisect
import os
import re
import subprocess
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import PurePosixPath

SCANNED = ("crates", "tools")
VENDORED = "crates/kratos-command-safety/"
SIMILAR = 0.8
MIN_FIELDS = 3
MIN_VARIANTS = 2
SHOWN_MATCHES = 3

OPENERS = "([{"
CLOSERS = ")]}"

STRING_OR_COMMENT = re.compile(
    r"""//[^\n]*
      | /\*.*?\*/
      | (?<!\w)(?:b|c)?r(?P<hashes>\#*)".*?"(?P=hashes)
      | "(?:\\.|[^"\\])*"
      | '(?:\\(?:u\{[^}]*\}|x[0-9a-fA-F]{2}|.)|[^'\\\n])'
    """,
    re.DOTALL | re.VERBOSE,
)
DEFINITION = re.compile(r"\b(struct|enum)\s+([A-Za-z_]\w*)")
TEST_ONLY = re.compile(r"#\[cfg\((?:all\()?\s*test\b")
FILE_MODULE = re.compile(r"\bmod\s+(\w+)\s*$")
ATTRIBUTE = re.compile(r"\s*#\s*\[")
FIELD = re.compile(r"\s*(?:pub\s*(?:\([^)]*\))?\s*)?(?:r#)?(\w+)\s*:")
VARIANT = re.compile(r"\s*(?:r#)?(\w+)")
DIFF_FILE = re.compile(r"(---|\+\+\+) (?:[ab]/)?([^\t]*)")
HUNK = re.compile(r"@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


@dataclass(frozen=True)
class TypeDef:
    kind: str
    name: str
    path: str
    line: int
    members: frozenset

    @property
    def place(self):
        return f"{self.path}:{self.line}"


def blank_strings_and_comments(source):
    def blank(match):
        return re.sub(r"[^\n]", " ", match.group())

    return STRING_OR_COMMENT.sub(blank, source).replace("->", "  ").replace("=>", "  ")


def group_end(code, start):
    depth = 0
    for index in range(start, len(code)):
        if code[index] in OPENERS:
            depth += 1
        elif code[index] in CLOSERS:
            depth -= 1
            if depth == 0:
                return index + 1
    return len(code)


def after_attributes(code, start):
    while attribute := ATTRIBUTE.match(code, start):
        start = group_end(code, attribute.end() - 1)
    return start


def item_stop(code, start):
    """The index of the `{` or `;` that ends an item's header, past any `(...)` or `[...]` in it."""
    index = start
    while index < len(code) and code[index] not in "{;":
        index = group_end(code, index) if code[index] in "([" else index + 1
    return index


def split_members(body, angles_nest):
    openers, closers = (OPENERS + "<", CLOSERS + ">") if angles_nest else (OPENERS, CLOSERS)
    depth, start, parts = 0, 0, []
    for index, char in enumerate(body):
        if char in openers:
            depth += 1
        elif char in closers:
            depth -= 1
        elif char == "," and depth == 0:
            parts.append(body[start:index])
            start = index + 1
    return [*parts, body[start:]]


def member_names(kind, code, header_end):
    stop = item_stop(code, header_end)
    if stop >= len(code) or code[stop] == ";":
        return frozenset()
    body = code[stop + 1 : group_end(code, stop) - 1]
    pattern = FIELD if kind == "struct" else VARIANT
    parts = split_members(body, angles_nest=kind == "struct")
    names = (pattern.match(part, after_attributes(part, 0)) for part in parts)
    return frozenset(name.group(1) for name in names if name)


def test_only_items(code):
    """The spans of `#[cfg(test)]` items, and the names of the `mod name;` files among them."""
    spans, modules = [], []
    for attribute in TEST_ONLY.finditer(code):
        start = after_attributes(code, attribute.start())
        stop = item_stop(code, start)
        if stop < len(code) and code[stop] == "{":
            spans.append((attribute.start(), group_end(code, stop)))
            continue
        spans.append((attribute.start(), stop))
        if module := FILE_MODULE.search(code[start:stop]):
            modules.append(module.group(1))
    return spans, modules


def module_folder(path):
    path = PurePosixPath(path)
    return path.parent if path.stem in ("lib", "main", "mod") else path.parent / path.stem


def types_in(path, code, test_spans):
    line_starts = [0, *(match.end() for match in re.finditer("\n", code))]
    for match in DEFINITION.finditer(code):
        if any(start <= match.start() < end for start, end in test_spans):
            continue
        kind, name = match.groups()
        line = bisect.bisect_right(line_starts, match.start())
        yield TypeDef(kind, name, path, line, member_names(kind, code, match.end()))


def production_types(sources):
    """Every struct and enum in `sources` (path to text) that is not only for tests."""
    codes = {path: blank_strings_and_comments(text) for path, text in sources.items()}
    test_items = {path: test_only_items(code) for path, code in codes.items()}
    test_modules = {
        str(module_folder(path) / module)
        for path, (_, modules) in test_items.items()
        for module in modules
    }

    def is_test_only(path):
        folders = PurePosixPath(path).parents
        return (
            any(folder.name == "tests" for folder in folders)
            or path.removesuffix(".rs") in test_modules
            or any(str(folder) in test_modules for folder in folders)
        )

    return [
        found
        for path, code in codes.items()
        if not is_test_only(path)
        for found in types_in(path, code, test_items[path][0])
    ]


def parse_diff(diff):
    """The added line numbers of each file, and the text of every removed line with its file."""
    added, removed = {}, []
    paths = {}
    old_left = new_left = new_line = 0
    for line in diff.split("\n"):
        if old_left and line.startswith("-"):
            removed.append((paths["---"], line[1:]))
            old_left -= 1
        elif new_left and line.startswith("+"):
            added.setdefault(paths["+++"], set()).add(new_line)
            new_line += 1
            new_left -= 1
        elif file := DIFF_FILE.match(line):
            paths[file[1]] = file[2]
        elif hunk := HUNK.match(line):
            old_left, new_left = int(hunk[1] or 1), int(hunk[3] or 1)
            new_line = int(hunk[2])
    return added, removed


def newly_added(types, added, removed):
    """The types on added lines, less those the diff only edited in place or moved."""
    gone = Counter(
        (path, *match.groups())
        for path, text in removed
        for match in DEFINITION.finditer(blank_strings_and_comments(text))
    )
    candidates = []
    for found in types:
        if found.line not in added.get(found.path, ()):
            continue
        edited = (found.path, found.kind, found.name)
        if gone[edited]:
            gone[edited] -= 1
        else:
            candidates.append(found)
    moved = Counter()
    for (_, kind, name), count in gone.items():
        moved[kind, name] += count
    fresh = []
    for found in candidates:
        if moved[found.kind, found.name]:
            moved[found.kind, found.name] -= 1
        else:
            fresh.append(found)
    return fresh


def similarity(new, existing):
    """Why `new` looks like `existing`, with a score to rank by, or None."""
    shared = len(new.members & existing.members)
    ratio = shared / max(len(existing.members), 1)
    if new.name == existing.name:
        return 2 + ratio, "has the same name"
    if new.kind != existing.kind:
        return None
    noun, least = ("fields", MIN_FIELDS) if new.kind == "struct" else ("variants", MIN_VARIANTS)
    nested = new.kind == "struct" and new.members <= existing.members
    if shared < least or not (ratio >= SIMILAR or nested):
        return None
    return ratio, f"shares {shared} of its {len(existing.members)} {noun}"


def duplicates(fresh, types):
    """Each new type that looks like another, with its matches, closest first."""
    reported = set()
    for new in fresh:
        matches = []
        for existing in types:
            if existing == new or (existing, new) in reported:
                continue
            if similar := similarity(new, existing):
                matches.append((*similar, existing))
                reported.add((new, existing))
        if matches:
            matches.sort(key=lambda match: (-match[0], match[2].place))
            yield new, [(why, existing) for _, why, existing in matches]


def message_for(new, matches):
    shown = [
        f"{existing.kind} {existing.name} at {existing.place} ({why})"
        for why, existing in matches[:SHOWN_MATCHES]
    ]
    if len(matches) > SHOWN_MATCHES:
        shown.append(f"{len(matches) - SHOWN_MATCHES} more")
    return f"new {new.kind} {new.name} may duplicate {'; '.join(shown)}. Reuse it if they mean the same thing."


def escaped(text, extra=""):
    for char in "%\r\n" + extra:
        text = text.replace(char, f"%{ord(char):02X}")
    return text


def warning_line(message, path=None, line=None):
    if os.environ.get("GITHUB_ACTIONS") != "true":
        return f"{path}:{line}: warning: {message}" if path else f"warning: {message}"
    place = f" file={escaped(path, ':,')},line={line}" if path else ""
    return f"::warning{place}::{escaped(message)}"


def git(*arguments, stdin=None):
    command = ["git", "-c", "core.quotePath=false", *arguments]
    return subprocess.run(command, input=stdin, capture_output=True, check=True).stdout


def text_of(output):
    return output.decode("utf-8", errors="replace")


def changes_since(base):
    options = ("--unified=0", "--no-color", "--no-ext-diff", "--find-renames")
    prefixes = ("--src-prefix=a/", "--dst-prefix=b/")
    try:
        git("merge-base", base, "HEAD")
        revisions = (f"{base}...HEAD",)
    except subprocess.CalledProcessError:
        # A shallow CI checkout has no merge base. Its HEAD is the pull request merged into the base,
        # so comparing the two trees gives the pull request's own changes.
        revisions = (base, "HEAD")
    return text_of(git("diff", *options, *prefixes, *revisions, "--", *SCANNED))


def sources_at_head():
    listed = text_of(git("ls-tree", "-r", "-z", "--name-only", "HEAD", "--", *SCANNED))
    paths = [
        path
        for path in listed.split("\0")
        if path.endswith(".rs") and not path.startswith(VENDORED)
    ]
    wanted = "".join(f"HEAD:{path}\n" for path in paths)
    blobs = git("cat-file", "--batch", stdin=wanted.encode())
    sources, cursor = {}, 0
    for path in paths:
        header_end = blobs.index(b"\n", cursor)
        size = int(blobs[cursor:header_end].split()[-1])
        sources[path] = text_of(blobs[header_end + 1 : header_end + 1 + size])
        cursor = header_end + size + 2
    return sources


def check_repository(base):
    os.chdir(text_of(git("rev-parse", "--show-toplevel")).strip())
    added, removed = parse_diff(changes_since(base))
    types = production_types(sources_at_head())
    fresh = newly_added(types, added, removed)
    found = list(duplicates(fresh, types))
    for new, matches in found:
        print(warning_line(message_for(new, matches), new.path, new.line))
    print(f"{len(fresh)} new types, {len(found)} may duplicate another type")


EXISTING = """
#[derive(Debug)]
pub struct Order {
    pub id: OrderId,
    #[serde(default, rename = "a, b: c")]
    pub(crate) lines: HashMap<String, Vec<Line>>,
    pub total: u64,
    on_paid: Box<dyn Fn(u8, u8) -> bool>,
}
pub enum Payment { Waiting, Paid { at: u64, by: String }, Refused(String) }
struct Pair(u8, u8);
#[cfg(test)]
mod tests { struct Shipment { crate_id: u8, weight: u8, port: u8 } }
#[cfg(test)]
mod fixtures;
"""
ADDED = """
struct Purchase { id: u8, lines: u8, total: u8, on_paid: u8 }
struct Receipt { id: u8, lines: u8, total: u8 }
enum Settlement { Waiting, Paid, Refused }
struct Pair { left: u8 }
struct Unique { crate_id: u8, weight: u8, port: u8 }
enum Direction { Left, Right }
const TEXT: &str = "struct Order { }";
"""


def self_test():
    sources = {
        "crates/a/src/lib.rs": EXISTING,
        "crates/a/src/fixtures.rs": "struct Unique;",
        "crates/a/tests/all.rs": "struct Direction;",
        "crates/b/src/new.rs": ADDED,
    }
    types = production_types(sources)
    lines = ADDED.split("\n")
    diff = "\n".join(
        [
            "--- /dev/null",
            "+++ b/crates/b/src/new.rs",
            f"@@ -0,0 +1,{len(lines)} @@",
            *(f"+{line}" for line in lines),
        ]
    )
    fresh = newly_added(types, *parse_diff(diff))
    found = {
        new.name: [existing.name for _, existing in matches]
        for new, matches in duplicates(fresh, types)
    }
    edited = "--- a/crates/b/src/new.rs\n+++ b/crates/b/src/new.rs\n@@ -5 +5 @@\n-pub struct Pair;\n+struct Pair"
    moved = "--- a/crates/b/src/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-struct Purchase {\n" + diff
    expectations = {
        "a struct with another's fields": found.get("Purchase") == ["Order", "Receipt"],
        "a struct with a subset of another's fields": found.get("Receipt") == ["Order"],
        "an enum with another's variants": found.get("Settlement") == ["Payment"],
        "a type with another's name": found.get("Pair") == ["Pair"],
        "nothing for a unique struct, despite test-only twins": "Unique" not in found,
        "nothing for a unique enum": "Direction" not in found,
        "no type inside a string": "Order" not in [new.name for new in fresh],
        "nothing for a type edited in place": not newly_added(types, *parse_diff(edited)),
        "nothing for a type moved between files": "Purchase"
        not in [new.name for new in newly_added(types, *parse_diff(moved))],
    }
    failed = [name for name, passed in expectations.items() if not passed]
    for name in failed:
        print(f"self-test failed: {name} (found {found})", file=sys.stderr)
    print(f"self-test: {len(expectations) - len(failed)} of {len(expectations)} passed")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--base", default="main", help="the ref the branch is compared with")
    parser.add_argument("--self-test", action="store_true", help="check the detection itself")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    try:
        check_repository(options.base)
    except Exception as error:
        detail = getattr(error, "stderr", None)
        reason = text_of(detail).strip() if detail else str(error)
        print(warning_line(f"duplicate-types-check could not run: {reason}"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
