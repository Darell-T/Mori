const CONTEXT_LINES: usize = 3;

pub(super) fn whole_file_hunk(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let before = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let after = old[before..]
        .iter()
        .rev()
        .zip(new[before..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let first = before.saturating_sub(CONTEXT_LINES);
    let hidden_after = after.saturating_sub(CONTEXT_LINES);
    hunk(
        first + 1,
        &old[first..old.len() - hidden_after].join("\n"),
        &new[first..new.len() - hidden_after].join("\n"),
    )
}

pub(super) fn hunk(first_line: usize, old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let shared = |pairs: &mut dyn Iterator<Item = (&&str, &&str)>| {
        pairs.take_while(|(old, new)| old == new).count()
    };
    let before = shared(&mut old.iter().zip(&new));
    let after = shared(&mut old[before..].iter().rev().zip(new[before..].iter().rev()));
    let removed = &old[before..old.len() - after];
    let added = &new[before..new.len() - after];
    let mut text = format!(
        "@@ -{first_line},{} +{first_line},{} @@\n",
        old.len(),
        new.len()
    );
    for (sign, lines) in [
        (' ', &old[..before]),
        ('-', removed),
        ('+', added),
        (' ', &old[old.len() - after..]),
    ] {
        for line in lines {
            text.push(sign);
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_in_a_long_file_shows_three_lines_around_it_at_its_real_line_number() {
        let lines: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
        let old = lines.join("\n");
        let new = old.replace("line 10", "changed");

        assert_eq!(
            whole_file_hunk(&old, &new),
            "@@ -7,7 +7,7 @@\n line 7\n line 8\n line 9\n-line 10\n+changed\n line 11\n line 12\n line 13\n"
        );
    }
}
