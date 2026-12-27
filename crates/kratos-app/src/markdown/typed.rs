use super::{Block, Inline, Mark};

const FENCE: &str = "```";

pub(super) fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let Some((language, end)) = fenced(&lines, at) else {
            words.push(lines[at]);
            at += 1;
            continue;
        };
        found.extend(paragraph(&words));
        words.clear();
        found.push(Block::Code {
            language: language.to_owned(),
            text: lines[at + 1..end].join("\n"),
        });
        at = end + 1;
    }
    found.extend(paragraph(&words));
    found
}

fn fenced<'a>(lines: &[&'a str], at: usize) -> Option<(&'a str, usize)> {
    let opening = lines[at].trim();
    let language = opening.trim_start_matches('`');
    let marks = &opening[..opening.len() - language.len()];
    if marks.len() < FENCE.len() || language.contains('`') {
        return None;
    }
    let closes = |line: &&str| {
        let line = line.trim();
        line.len() >= marks.len() && line.chars().all(|letter| letter == '`')
    };
    let end = at + 1 + lines[at + 1..].iter().position(closes)?;
    Some((language.split_whitespace().next().unwrap_or_default(), end))
}

fn paragraph(lines: &[&str]) -> Option<Block> {
    let text = lines.join("\n");
    let text = text.trim_matches('\n');
    (!text.trim().is_empty()).then(|| Block::Paragraph(inline(text)))
}

fn inline(text: &str) -> Inline {
    let mut inline = Inline::default();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let (before, from_mark) = rest.split_at(open);
        inline.text.push_str(before);
        let after = from_mark.trim_start_matches('`');
        let mark = &from_mark[..from_mark.len() - after.len()];
        rest = after;
        match code_until(after, mark) {
            Some(code) => {
                let start = inline.text.len();
                inline.text.push_str(code);
                inline.marks.push((start..inline.text.len(), Mark::Code));
                rest = &after[code.len() + mark.len()..];
            }
            None => inline.text.push_str(mark),
        }
    }
    inline.text.push_str(rest);
    inline
}

fn code_until<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    let line = text.lines().next()?;
    let code = &line[..line.find(mark)?];
    let closes_whole = !line[code.len() + mark.len()..].starts_with('`');
    (closes_whole && !code.trim().is_empty()).then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Block {
        Block::Paragraph(Inline {
            text: text.to_owned(),
            marks: Vec::new(),
        })
    }

    #[test]
    fn fenced_code_in_a_message_you_typed_is_a_code_block() {
        assert_eq!(
            blocks("From the terminal:\n```text\n2 failed\n\nsee `log`\n```\n\nWhy?"),
            [
                words("From the terminal:"),
                Block::Code {
                    language: "text".to_owned(),
                    text: "2 failed\n\nsee `log`".to_owned(),
                },
                words("Why?"),
            ]
        );
    }

    #[test]
    fn code_in_backticks_loses_them_and_is_marked() {
        let inline = inline("In `src/a.rs`, is ``a`b`` right?");
        assert_eq!(inline.text, "In src/a.rs, is a`b right?");
        assert_eq!(inline.marks, [(3..11, Mark::Code), (16..19, Mark::Code)]);
    }

    #[test]
    fn everything_else_you_typed_stays_as_you_typed_it() {
        for text in [
            "# not a heading\n1. one\n   two\n\n\n* three",
            "a lone ` stays",
            "``` never closed\ncode",
            "**bold** and [a](b)",
        ] {
            assert_eq!(blocks(text), [words(text)]);
        }
    }
}
