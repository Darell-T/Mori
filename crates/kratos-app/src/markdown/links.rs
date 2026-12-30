use std::ops::Range;

use super::{Inline, Mark};
use crate::file_link::ProjectFileLinks;

pub(super) const ICON_SPACE: &str = "\u{a0}\u{a0}\u{a0}\u{a0}";
pub(super) const CODE_SPACE: &str = "\u{202f}\u{202f}";

pub(super) fn with_file_links(inline: &Inline, files: &ProjectFileLinks) -> Inline {
    let mut linked = inline.clone();
    linked.marks.retain_mut(|(_, mark)| match mark {
        Mark::Link(address) => match files.find(address) {
            Some(file) => {
                *mark = Mark::File(file);
                true
            }
            None => is_web_address(address),
        },
        _ => true,
    });
    let already_linked: Vec<Range<usize>> = linked
        .marks
        .iter()
        .filter(|(_, mark)| matches!(mark, Mark::Link(_) | Mark::File(_)))
        .map(|(range, _)| range.clone())
        .collect();
    for (range, mark) in &mut linked.marks {
        let inside_a_link = already_linked
            .iter()
            .any(|link| link.start <= range.start && range.end <= link.end);
        if *mark == Mark::Code
            && !inside_a_link
            && let Some(file) = files.find(&linked.text[range.clone()])
        {
            *mark = Mark::File(file);
        }
    }
    linked.marks.extend(plain_files(inline, files));
    make_room(&mut linked);
    linked
}

fn plain_files<'a>(
    inline: &'a Inline,
    files: &'a ProjectFileLinks,
) -> impl Iterator<Item = (Range<usize>, Mark)> + 'a {
    let mut offset = 0;
    inline
        .text
        .split_inclusive(char::is_whitespace)
        .filter_map(move |word| {
            offset += word.len();
            let token = word
                .trim_end()
                .trim_start_matches(['(', '[', '\'', '"'])
                .trim_end_matches(['.', ',', ':', ';', ')', ']', '\'', '"', '!', '?']);
            let start = offset - word.len() + word.find(token)?;
            let range = start..start + token.len();
            if inline.marks.iter().any(|(span, mark)| {
                matches!(mark, Mark::Link(_) | Mark::Code | Mark::File(_))
                    && span.start < range.end
                    && range.start < span.end
            }) {
                return None;
            }
            files.find(token).map(|file| (range, Mark::File(file)))
        })
}

fn is_web_address(address: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| address.starts_with(scheme))
}

pub(super) fn is_inside_a_file_link(range: &Range<usize>, marks: &[(Range<usize>, Mark)]) -> bool {
    marks.iter().any(|(link, mark)| {
        matches!(mark, Mark::File(_)) && link.start <= range.start && range.end <= link.end
    })
}

fn make_room(inline: &mut Inline) {
    let mut rooms: Vec<(usize, &str)> = Vec::new();
    for (range, mark) in &inline.marks {
        match mark {
            Mark::File(_) => rooms.push((range.start, ICON_SPACE)),
            Mark::Code if !range.is_empty() && !is_inside_a_file_link(range, &inline.marks) => {
                rooms.extend([(range.start, CODE_SPACE), (range.end, CODE_SPACE)]);
            }
            _ => {}
        }
    }
    rooms.sort_unstable_by_key(|(at, _)| *at);
    for (at, space) in rooms.into_iter().rev() {
        inline.text.insert_str(at, space);
        for (range, _) in &mut inline.marks {
            if range.start >= at {
                range.start += space.len();
            }
            if range.end > at {
                range.end += space.len();
            }
        }
        inline.marks.push((at..at + space.len(), Mark::Room));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        file_link::FileLink,
        markdown::{Block, parse},
    };

    fn linked(text: &str) -> Inline {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("panes.rs"), "").unwrap();
        let Block::Paragraph(inline) = &parse(text)[0] else {
            panic!("a paragraph");
        };
        let files = ProjectFileLinks::new(folder.path().to_path_buf());
        with_file_links(inline, &files);
        if let Some(look_up) = files.to_look_up() {
            files.learn(look_up.run());
        }
        with_file_links(inline, &files)
    }

    fn marked(inline: &Inline) -> Vec<(&str, &Mark)> {
        inline
            .marks
            .iter()
            .filter(|(_, mark)| *mark != Mark::Room)
            .map(|(range, mark)| (&inline.text[range.clone()], mark))
            .collect()
    }

    fn file(line: Option<u32>) -> Mark {
        Mark::File(FileLink {
            path: "panes.rs".into(),
            lines: line.map(Into::into),
        })
    }

    #[test]
    fn a_file_in_the_folder_becomes_a_link_with_room_for_its_icon() {
        let inline = linked("See `panes.rs:12` and [the panes](panes.rs#L3) now.");
        assert_eq!(
            inline.text,
            format!("See {ICON_SPACE}panes.rs:12 and {ICON_SPACE}the panes now.")
        );
        assert_eq!(
            marked(&inline),
            [
                ("panes.rs:12", &file(Some(12))),
                ("the panes", &file(Some(3)))
            ]
        );
    }

    #[test]
    fn code_that_is_no_file_stays_code_and_a_dead_link_becomes_plain_text() {
        let inline =
            linked("Run `cargo test`, see [gone](gone.rs) and [docs](https://example.com).");
        assert_eq!(
            marked(&inline),
            [
                ("cargo test", &Mark::Code),
                ("docs", &Mark::Link("https://example.com".into()))
            ]
        );
    }

    #[test]
    fn plain_mentions_trim_punctuation_and_leave_links_and_code_alone() {
        let inline = linked(
            "See (panes.rs:12), panes.rs: [panes.rs](https://example.com) and `use panes.rs`.",
        );
        assert_eq!(
            marked(&inline),
            [
                ("panes.rs", &Mark::Link("https://example.com".into())),
                ("use panes.rs", &Mark::Code),
                ("panes.rs:12", &file(Some(12))),
                ("panes.rs", &file(None))
            ]
        );
    }

    #[test]
    fn code_gets_room_on_both_sides_unless_it_names_a_file() {
        let inline = linked("Run `cargo test`: then **`git`** and [`it`](panes.rs).");
        assert_eq!(
            inline.text,
            format!(
                "Run {CODE_SPACE}cargo test{CODE_SPACE}: then {CODE_SPACE}git{CODE_SPACE} and {ICON_SPACE}it."
            )
        );
        assert_eq!(
            marked(&inline),
            [
                ("cargo test", &Mark::Code),
                ("git", &Mark::Code),
                ("git", &Mark::Strong),
                ("it", &Mark::Code),
                ("it", &file(None))
            ]
        );
    }

    #[test]
    fn a_bold_file_keeps_both_marks() {
        let inline = linked("**`panes.rs`** is done");
        assert_eq!(
            marked(&inline),
            [("panes.rs", &file(None)), ("panes.rs", &Mark::Strong)]
        );
    }
}
