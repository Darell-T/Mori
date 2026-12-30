use std::ops::Range;

use super::{Inline, Mark};
use crate::file_link::ProjectFileLinks;

const ICON_SPACE: &str = "\u{a0}\u{a0}";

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
    make_room_for_icons(&mut linked);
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

fn make_room_for_icons(inline: &mut Inline) {
    let mut starts: Vec<usize> = inline
        .marks
        .iter()
        .filter(|(_, mark)| matches!(mark, Mark::File(_)))
        .map(|(range, _)| range.start)
        .collect();
    starts.sort_unstable();
    for start in starts.into_iter().rev() {
        inline.text.insert_str(start, ICON_SPACE);
        for (range, _) in &mut inline.marks {
            if range.start >= start {
                range.start += ICON_SPACE.len();
            }
            if range.end > start {
                range.end += ICON_SPACE.len();
            }
        }
        inline
            .marks
            .push((start..start + ICON_SPACE.len(), Mark::FileIconSpace));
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
            .filter(|(_, mark)| *mark != Mark::FileIconSpace)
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
            "See \u{a0}\u{a0}panes.rs:12 and \u{a0}\u{a0}the panes now."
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
    fn a_bold_file_keeps_both_marks() {
        let inline = linked("**`panes.rs`** is done");
        assert_eq!(
            marked(&inline),
            [("panes.rs", &file(None)), ("panes.rs", &Mark::Strong)]
        );
    }
}
