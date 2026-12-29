use std::ops::Range;

use super::{Block, Inline, Mark, links::with_file_links, parse, typed};
use crate::{file_link::ProjectFileLinks, selection::TextId};

const NEXT_LINE: &str = "\n";
const NEXT_PARAGRAPH: &str = "\n\n";
const NEXT_CELL: &str = "\t";
const INDENT: &str = "  ";

pub(crate) struct Passage {
    pub(crate) id: TextId,
    pub(crate) gap: &'static str,
    pub(crate) marker: String,
    pub(crate) text: String,
    icon_spaces: Vec<Range<usize>>,
}

impl Passage {
    pub(crate) fn plain(id: TextId, text: &str) -> Self {
        Self {
            id,
            gap: NEXT_PARAGRAPH,
            marker: String::new(),
            text: text.to_owned(),
            icon_spaces: Vec::new(),
        }
    }

    pub(crate) fn shown_words(&self, range: Range<usize>) -> String {
        self.text
            .char_indices()
            .filter(|(at, _)| {
                range.contains(at) && !self.icon_spaces.iter().any(|space| space.contains(at))
            })
            .map(|(_, letter)| letter)
            .collect()
    }
}

pub(crate) fn replied(text: &str, at: (usize, usize), files: &ProjectFileLinks) -> Vec<Passage> {
    let mut reader = Reader::new(at, files);
    reader.blocks(&parse(text), NEXT_PARAGRAPH, 0);
    reader.found
}

pub(crate) fn typed_words(
    text: &str,
    at: (usize, usize),
    files: &ProjectFileLinks,
) -> Vec<Passage> {
    let mut reader = Reader::new(at, files);
    let blocks = typed::blocks(text);
    if blocks.iter().any(Block::has_code) {
        reader.blocks(&blocks, NEXT_PARAGRAPH, 0);
        return reader.found;
    }
    vec![Passage::plain(reader.id(0), text)]
}

struct Reader<'a> {
    at: (usize, usize),
    files: &'a ProjectFileLinks,
    counter: usize,
    gap: &'static str,
    marker: String,
    found: Vec<Passage>,
}

impl<'a> Reader<'a> {
    fn new(at: (usize, usize), files: &'a ProjectFileLinks) -> Self {
        Self {
            at,
            files,
            counter: 0,
            gap: NEXT_PARAGRAPH,
            marker: String::new(),
            found: Vec::new(),
        }
    }

    fn id(&self, line: usize) -> TextId {
        TextId {
            entry: self.at.0,
            part: self.at.1,
            block: self.counter,
            line,
        }
    }

    fn blocks(&mut self, blocks: &[Block], between: &'static str, depth: usize) {
        for (index, block) in blocks.iter().enumerate() {
            if index > 0 {
                self.gap = between;
            }
            self.counter += 1;
            match block {
                Block::Paragraph(inline) | Block::Heading(_, inline) => self.words(0, inline),
                Block::Code { text, .. } | Block::Svg { text, .. } => self.lines(text),
                Block::Image { alt, .. } => self.lines(alt),
                Block::List { start, items } => self.items(*start, items, depth),
                Block::Quote(inner) | Block::Pieces(inner) => self.blocks(inner, between, depth),
                Block::Table(rows) => self.rows(rows),
                Block::Rule => {}
            }
        }
    }

    fn lines(&mut self, text: &str) {
        for (line, text) in text.lines().enumerate() {
            self.push(line, text.to_owned(), Vec::new());
        }
    }

    fn items(&mut self, start: Option<u64>, items: &[Vec<Block>], depth: usize) {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.gap = NEXT_LINE;
            }
            let bullet = start.map_or_else(
                || "- ".to_owned(),
                |first| format!("{}. ", first + index as u64),
            );
            self.marker = INDENT.repeat(depth) + &bullet;
            self.blocks(item, NEXT_LINE, depth + 1);
        }
    }

    fn rows(&mut self, rows: &[Vec<Inline>]) {
        let mut line = 0;
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                self.gap = NEXT_LINE;
            }
            for cell in row {
                self.words(line, cell);
                self.gap = NEXT_CELL;
                line += 1;
            }
        }
    }

    fn words(&mut self, line: usize, inline: &Inline) {
        let shown = with_file_links(inline, self.files);
        let icon_spaces = shown
            .marks
            .into_iter()
            .filter(|(_, mark)| *mark == Mark::FileIconSpace)
            .map(|(range, _)| range)
            .collect();
        self.push(line, shown.text, icon_spaces);
    }

    fn push(&mut self, line: usize, text: String, icon_spaces: Vec<Range<usize>>) {
        self.found.push(Passage {
            id: self.id(line),
            gap: std::mem::replace(&mut self.gap, NEXT_LINE),
            marker: std::mem::take(&mut self.marker),
            text,
            icon_spaces,
        });
    }
}
