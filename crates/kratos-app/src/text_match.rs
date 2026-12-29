use std::ops::Range;

const FILLERS: [char; 2] = ['\u{a0}', '\u{202f}'];

pub(crate) fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(range) = next_match(text, query, from) {
        from = range.end;
        found.push(range);
    }
    found
}

pub(crate) fn first_match(text: &str, query: &str) -> Option<Range<usize>> {
    next_match(text, query, 0)
}

fn next_match(text: &str, query: &str, from: usize) -> Option<Range<usize>> {
    text[from..].char_indices().find_map(|(at, _)| {
        let start = from + at;
        match_length(&text[start..], query).map(|length| start..start + length)
    })
}

fn match_length(text: &str, query: &str) -> Option<usize> {
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    wanted.peek()?;
    for (at, letter) in text.char_indices() {
        if at > 0 && FILLERS.contains(&letter) && wanted.peek() != Some(&letter) {
            continue;
        }
        for lower in letter.to_lowercase() {
            if wanted.next() != Some(lower) {
                return None;
            }
        }
        if wanted.peek().is_none() {
            return Some(at + letter.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_reads_past_the_room_around_code_and_icons() {
        let text = "Run \u{202f}\u{202f}cargo test\u{202f}\u{202f}: see \u{a0}\u{a0}panes.rs";
        let found = |query| first_match(text, query).map(|range| &text[range]);
        assert!(found("run cargo test: see panes").is_some());
        assert_eq!(found("cargo"), Some("cargo"));
        assert_eq!(found("runcargo"), None);
    }
}
