use kratos_crews::diff::{Diff, GIT_DIFF_ARGS, LineRange};

const UNIFIED_ZERO: &str = "diff --git a/a.ts b/a.ts
index b2f931a..16beaec 100644
--- a/a.ts
+++ b/a.ts
@@ -2 +2 @@ one
-two
+TWO
@@ -4 +3,0 @@ three
-four
@@ -5,0 +5 @@ five
+six
diff --git a/new.ts b/new.ts
new file mode 100644
index 0000000..f0b257e
--- /dev/null
+++ b/new.ts
@@ -0,0 +1,2 @@
+++ looks like a header
+plain
diff --git a/old.ts b/old.ts
deleted file mode 100644
index 286c5f5..0000000
--- a/old.ts
+++ /dev/null
@@ -1 +0,0 @@
-gone
diff --git a/with space.ts b/with space.ts
index 587be6b..b77b4eb 100644
--- a/with space.ts\t
+++ b/with space.ts\t
@@ -1,0 +2 @@ x
+y
";

fn ranges(diff: &Diff, path: &str) -> Vec<(u32, u32)> {
    diff.files
        .iter()
        .find(|file| file.path == path)
        .map(|file| file.ranges.iter().map(|r| (r.first, r.last)).collect())
        .unwrap_or_default()
}

fn added(diff: &Diff, path: &str) -> Vec<String> {
    diff.files
        .iter()
        .find(|file| file.path == path)
        .map(|file| file.added.clone())
        .unwrap_or_default()
}

#[test]
fn the_diff_parser_reads_changed_ranges_and_added_lines_from_git_diff_u0() {
    let text = UNIFIED_ZERO.replace("\\t", "\t");

    let diff = Diff::parse(&text);

    assert_eq!(ranges(&diff, "a.ts"), [(2, 2), (3, 4), (5, 5)]);
    assert_eq!(ranges(&diff, "new.ts"), [(1, 2)]);
    assert_eq!(ranges(&diff, "with space.ts"), [(2, 2)]);
    assert_eq!(added(&diff, "a.ts"), ["TWO", "six"]);
    assert_eq!(added(&diff, "new.ts"), ["++ looks like a header", "plain"]);
    assert_eq!(added(&diff, "with space.ts"), ["y"]);
    assert!(
        diff.files.iter().all(|file| file.path != "old.ts"),
        "a deleted file has no new side"
    );
    assert!(diff.touches("a.ts", 4));
    assert!(!diff.touches("./a.ts", 1));
    assert!(!diff.touches("other.ts", 1));
}

#[test]
fn the_diff_parser_counts_context_lines_so_a_diff_with_context_reads_like_one_without() {
    let with_context = "diff --git a/a.ts b/a.ts
--- a/a.ts
+++ b/a.ts
@@ -1,3 +1,3 @@
 one
-two
+TWO
 three
diff --git a/b.ts b/b.ts
--- a/b.ts
+++ b/b.ts
@@ -7 +7 @@
-x
+y
";

    let diff = Diff::parse(with_context);

    assert_eq!(ranges(&diff, "a.ts"), [(2, 2)]);
    assert_eq!(
        ranges(&diff, "b.ts"),
        [(7, 7)],
        "the next file starts where the first hunk ends, not inside it"
    );
    assert_eq!(added(&diff, "a.ts"), ["TWO"]);
}

#[test]
fn a_context_line_between_two_changes_splits_them_into_two_ranges() {
    let diff = Diff::parse("+++ b/a.ts\n@@ -1,4 +1,4 @@\n-a\n+A\n b\n c\n-d\n+D\n");

    assert_eq!(ranges(&diff, "a.ts"), [(1, 1), (4, 4)]);
}

#[test]
fn a_changed_line_that_looks_like_a_diff_header_is_added_text_and_never_a_file() {
    let diff = Diff::parse("+++ b/real.ts\n@@ -0,0 +1,2 @@\n+++ b/fake.ts\n+@@ -1 +1 @@\n");

    let paths: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["real.ts"]);
    assert_eq!(added(&diff, "real.ts"), ["++ b/fake.ts", "@@ -1 +1 @@"]);
}

#[test]
fn the_no_newline_marker_belongs_to_its_line_and_counts_for_nothing() {
    let diff = Diff::parse(
        "+++ b/a.ts\n@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n",
    );

    assert_eq!(ranges(&diff, "a.ts"), [(1, 1)]);
    assert_eq!(added(&diff, "a.ts"), ["new"]);
}

#[test]
fn a_quoted_path_with_non_ascii_bytes_decodes_as_one_name() {
    let diff = Diff::parse("+++ \"b/\\303\\251.rs\"\n@@ -0,0 +1 @@\n+x\n");

    assert_eq!(diff.files[0].path, "é.rs");
}

#[test]
fn every_diff_the_rules_read_is_made_without_quoting_non_ascii_paths() {
    let args = GIT_DIFF_ARGS.join(" ");

    assert!(args.starts_with("-c core.quotePath=false diff"));
    assert!(args.contains("--no-ext-diff"));
    assert!(args.contains("--dst-prefix=b/"));
}

#[test]
fn a_truncated_diff_ends_with_the_text_instead_of_failing() {
    let diff = Diff::parse("+++ b/a.ts\n@@ -1,5 +1,5 @@\n-a\n+b\n");

    assert_eq!(ranges(&diff, "a.ts"), [(1, 1)]);
    assert_eq!(diff.files[0].ranges, [LineRange { first: 1, last: 1 }]);
}
