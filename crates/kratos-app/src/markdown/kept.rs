use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
};

use gpui::{AnyElement, SharedString};

use super::{
    Block, Events, Inline, Mark, Page, Scope, Target, block_element, links::with_file_links,
    next_block, typed,
};
use crate::{
    code::{self, CodeLine},
    file_link::ProjectFileLinks,
    language::Language,
    selection::TextId,
};

const MOST_KEPT: usize = 2048;
const KEPT_FRAMES: u64 = 600;
const LINE_LETTERS: usize = 95;
const LINE_HEIGHT: f32 = 1.6;
const BLOCK_GAP: f32 = 10.;
const ITEM_GAP: f32 = 4.;
const HEADING_ROOM: f32 = 6.;
const CODE_ROOM: f32 = 54.;
const TABLE_ROW_ROOM: f32 = 14.;
const RULE_ROOM: f32 = 9.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Written {
    ByAgent,
    ByYou,
}

struct Slot {
    doc: Rc<Doc>,
    used: u64,
}

#[derive(Default)]
pub(crate) struct Kept {
    slots: RefCell<HashMap<(usize, usize), Slot>>,
    frame: Cell<u64>,
}

impl Kept {
    pub(crate) fn next_frame(&self) {
        self.frame.set(self.frame.get() + 1);
    }

    pub(crate) fn keep_only_drawn(&self) {
        self.keep_since(self.frame.get());
    }

    pub(crate) fn drop_all(&self) {
        self.slots.take();
    }

    fn keep_since(&self, frame: u64) {
        self.slots.borrow_mut().retain(|_, slot| slot.used >= frame);
    }

    pub(crate) fn reply(&self, at: (usize, usize), text: &str) -> Rc<Doc> {
        self.read(at, text, Written::ByAgent)
    }

    pub(super) fn typed(&self, at: (usize, usize), text: &str) -> Rc<Doc> {
        self.read(at, text, Written::ByYou)
    }

    fn read(&self, at: (usize, usize), text: &str, written: Written) -> Rc<Doc> {
        let used = self.frame.get();
        if self.slots.borrow().len() >= MOST_KEPT {
            self.keep_since(used.saturating_sub(KEPT_FRAMES));
        }
        let mut slots = self.slots.borrow_mut();
        let before = slots.remove(&at).map(|slot| slot.doc);
        let doc = match before {
            Some(doc) if doc.written == written && doc.text == text => doc,
            Some(doc) => Rc::new(Doc::after(Rc::try_unwrap(doc).ok(), text, written)),
            None => Rc::new(Doc::new(text, written)),
        };
        let slot = Slot {
            doc: doc.clone(),
            used,
        };
        slots.insert(at, slot);
        doc
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Room {
    lines: usize,
    code_lines: usize,
    around: f32,
}

impl Room {
    fn and(self, other: Self) -> Self {
        Self {
            lines: self.lines + other.lines,
            code_lines: self.code_lines + other.code_lines,
            around: self.around + other.around,
        }
    }

    fn of_words(inline: &Inline, around: f32) -> Self {
        let lines = inline.text.split('\n');
        Self {
            lines: lines
                .map(|line| line.len().div_ceil(LINE_LETTERS).max(1))
                .sum(),
            code_lines: 0,
            around,
        }
    }

    fn of_blocks(blocks: &[Block], gap: f32) -> Self {
        let gaps = blocks.len().saturating_sub(1) as f32 * gap;
        let around = Self {
            around: gaps,
            ..Self::default()
        };
        blocks.iter().map(Self::of).fold(around, Self::and)
    }

    fn of_items(items: &[Vec<Block>]) -> Self {
        let gaps = Self {
            around: items.len().saturating_sub(1) as f32 * ITEM_GAP,
            ..Self::default()
        };
        items
            .iter()
            .map(|item| Self::of_blocks(item, BLOCK_GAP))
            .fold(gaps, Self::and)
    }

    fn of(block: &Block) -> Self {
        match block {
            Block::Paragraph(inline) => Self::of_words(inline, 0.),
            Block::Heading(_, inline) => Self::of_words(inline, HEADING_ROOM),
            Block::Code { text, .. } => Self {
                lines: 0,
                code_lines: text.lines().count(),
                around: CODE_ROOM,
            },
            Block::List { items, .. } => Self::of_items(items),
            Block::Quote(inner) => Self::of_blocks(inner, BLOCK_GAP),
            Block::Table(rows) => Self {
                lines: rows.len(),
                code_lines: 0,
                around: rows.len() as f32 * TABLE_ROW_ROOM,
            },
            Block::Rule => Self {
                around: RULE_ROOM,
                ..Self::default()
            },
        }
    }
}

struct Top {
    block: Block,
    first: usize,
    start: usize,
    room: Room,
}

fn blocks_in(block: &Block) -> usize {
    let inside = |blocks: &[Block]| blocks.iter().map(blocks_in).sum::<usize>();
    1 + match block {
        Block::List { items, .. } => items.iter().map(|item| inside(item)).sum(),
        Block::Quote(inner) => inside(inner),
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Definitions {
    None,
    Some,
}

struct Reading {
    tops: Vec<Top>,
    definitions: Definitions,
}

impl Reading {
    fn of(text: &str, from: usize, first: usize) -> Self {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::MarkdownParse);
        let mut events = Events::of(&text[from..]);
        let mut reading = Self {
            tops: Vec::new(),
            definitions: if events.defines_links {
                Definitions::Some
            } else {
                Definitions::None
            },
        };
        let mut first = first;
        while let Some(start) = events.start() {
            if let Some(block) = next_block(&mut events) {
                let count = blocks_in(&block);
                reading.tops.push(Top {
                    room: Room::of(&block),
                    block,
                    first,
                    start: from + start,
                });
                first += count;
            }
        }
        reading
    }

    fn typed(text: &str) -> Self {
        let blocks = typed::blocks(text).into_iter().enumerate();
        Self {
            tops: blocks
                .map(|(index, block)| Top {
                    room: Room::of(&block),
                    block,
                    first: index + 1,
                    start: 0,
                })
                .collect(),
            definitions: Definitions::None,
        }
    }
}

pub(super) struct Words {
    pub(super) text: SharedString,
    pub(super) marks: Vec<(Range<usize>, Mark)>,
    pub(super) links: Rc<[(Range<usize>, Target)]>,
}

impl Words {
    fn of(inline: &Inline, files: &ProjectFileLinks) -> Self {
        let Inline { text, marks } = with_file_links(inline, files);
        let links = marks
            .iter()
            .filter_map(|(range, mark)| Some((range.clone(), Target::of(mark)?)))
            .collect();
        Self {
            text: text.into(),
            marks,
            links,
        }
    }
}

struct KeptCode {
    language: Option<&'static Language>,
    lines: Rc<[CodeLine]>,
}

#[derive(Default)]
struct Drawn {
    links: u64,
    words: HashMap<(usize, usize), Rc<Words>>,
    code: HashMap<usize, KeptCode>,
    growing: HashMap<usize, KeptCode>,
}

impl Drawn {
    fn keep_before(&mut self, first: usize) {
        self.words.retain(|(block, _), _| *block < first);
        self.growing
            .extend(self.code.extract_if(|block, _| *block >= first));
    }
}

pub(crate) struct Doc {
    written: Written,
    text: String,
    tops: Vec<Top>,
    definitions: Definitions,
    drawn: RefCell<Drawn>,
}

impl Doc {
    fn new(text: &str, written: Written) -> Self {
        let Reading { tops, definitions } = match written {
            Written::ByAgent => Reading::of(text, 0, 1),
            Written::ByYou => Reading::typed(text),
        };
        Self {
            written,
            text: text.to_owned(),
            tops,
            definitions,
            drawn: RefCell::default(),
        }
    }

    fn after(before: Option<Self>, text: &str, written: Written) -> Self {
        before
            .filter(|before| before.written == written && written == Written::ByAgent)
            .and_then(|before| before.grown(text))
            .unwrap_or_else(|| Self::new(text, written))
    }

    fn grown(mut self, text: &str) -> Option<Self> {
        let added = text.strip_prefix(self.text.as_str())?;
        if self.definitions == Definitions::Some {
            return None;
        }
        let (kept, from) = self.finished();
        let first = self.tops.get(kept).map_or(1, |top| top.first);
        let tail = Reading::of(text, from, first);
        if tail.definitions == Definitions::Some {
            return None;
        }
        self.tops.truncate(kept);
        self.tops.extend(tail.tops);
        self.text.push_str(added);
        self.drawn.get_mut().keep_before(first);
        Some(self)
    }

    fn finished(&self) -> (usize, usize) {
        let line_of = |at: usize| self.text[..at].rfind('\n').map_or(0, |end| end + 1);
        let is_after_blank = |at: usize| {
            let before = self.text[..at].strip_suffix('\n').unwrap_or_default();
            before[before.rfind('\n').map_or(0, |end| end + 1)..]
                .trim()
                .is_empty()
        };
        (1..self.tops.len())
            .rev()
            .map(|index| (index, line_of(self.tops[index].start)))
            .find(|(index, line)| {
                let follows_list = matches!(self.tops[index - 1].block, Block::List { .. });
                !follows_list && is_after_blank(*line)
            })
            .unwrap_or((0, 0))
    }

    pub(crate) fn len(&self) -> usize {
        self.tops.len()
    }

    pub(crate) fn first_id(&self, index: usize) -> usize {
        self.tops[index].first
    }

    pub(crate) fn guessed_height(&self, index: usize, scope: &Scope) -> f32 {
        let room = self.tops[index].room;
        let lines = room.lines as f32 * scope.text_size * LINE_HEIGHT;
        let code = room.code_lines as f32 * scope.style.line_height();
        (lines + code + room.around).round()
    }

    pub(super) fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.tops.iter().map(|top| &top.block)
    }

    pub(crate) fn draw(&self, index: usize, at: (usize, usize), scope: &Scope) -> AnyElement {
        let top = &self.tops[index];
        let page = Page {
            doc: self,
            at,
            scope,
        };
        block_element(&top.block, &mut (top.first - 1), &page)
    }

    pub(super) fn words(&self, id: TextId, inline: &Inline, files: &ProjectFileLinks) -> Rc<Words> {
        let mut drawn = self.drawn.borrow_mut();
        if drawn.links != files.edition() {
            drawn.links = files.edition();
            drawn.words.clear();
        }
        drawn
            .words
            .entry((id.block, id.line))
            .or_insert_with(|| Rc::new(Words::of(inline, files)))
            .clone()
    }

    pub(super) fn code(&self, block: usize, language: &str, text: &str) -> Rc<[CodeLine]> {
        let mut drawn = self.drawn.borrow_mut();
        if let Some(code) = drawn.code.get(&block) {
            return code.lines.clone();
        }
        let language = Language::named(language);
        let before = drawn
            .growing
            .remove(&block)
            .filter(|before| before.language == language);
        let known = before.as_ref().map_or(&[][..], |before| &before.lines);
        let lines: Rc<[CodeLine]> = code::read_lines(text, language, known).into();
        let code = KeptCode {
            language,
            lines: lines.clone(),
        };
        drawn.code.insert(block, code);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{Counted, work_done_by};

    const AT: (usize, usize) = (0, 0);
    const LONG_REPLY: &str = "# Panes\n\nI moved `a.rs`.\nIt is **done**.\n\n- one\n- two\n\n  \
        still two\n- three\n\n2\n\n```rust\nfn a() {\n\n    /* open\n    */\n}\n```\nright after\n\
        # Head\n\n> quoted\n> more\n\n> again\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n    indented\n\n\
        1. one\n\n2. two\n\nplain\n---\n\n<div>\nhtml\n</div>\n\n***\n\nend\n#tag [x](y)\n\n<!-- a\n\nb -->\n\nlast";

    fn shape(doc: &Doc) -> Vec<(usize, usize, &Block)> {
        doc.tops
            .iter()
            .map(|top| (top.first, top.start, &top.block))
            .collect()
    }

    fn grows_like_a_whole_read(text: &str) {
        let kept = Kept::default();
        let ends = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        for end in ends {
            let grown = kept.reply(AT, &text[..end]);
            let whole = Doc::new(&text[..end], Written::ByAgent);
            assert_eq!(shape(&grown), shape(&whole), "after {:?}", &text[..end]);
        }
    }

    #[test]
    fn a_reply_that_grows_letter_by_letter_reads_like_the_whole_text() {
        grows_like_a_whole_read(LONG_REPLY);
    }

    #[test]
    fn a_link_defined_later_changes_the_words_before_it() {
        grows_like_a_whole_read(
            "See [the site].\n\nMore.\n\n[the site]: https://example.com\n\nThe end.",
        );
    }

    #[test]
    fn finished_blocks_are_not_read_again_while_a_reply_grows() {
        let kept = Kept::default();
        let mut text = "One paragraph.\n\n".repeat(400);
        kept.reply(AT, &text);
        text.push_str("and a few words");
        let doc = kept.reply(AT, &text);
        assert_eq!(doc.finished().0, 400);
        let again = work_done_by(|| {
            kept.reply(AT, &text);
        });
        assert_eq!(again.of(Counted::MarkdownParse), 0);
    }

    #[test]
    fn code_that_is_finished_or_unchanged_is_not_highlighted_again() {
        let kept = Kept::default();
        let mut text = "```rust\nlet a = 1;\n```\n\nThen:\n\n```rust\nlet b = 2;\n".to_owned();
        let highlight = |text: &str| {
            let doc = kept.reply(AT, text);
            for top in &doc.tops {
                if let Block::Code { language, text } = &top.block {
                    doc.code(top.first, language, text);
                }
            }
        };
        let lines = |text: &str| work_done_by(|| highlight(text)).of(Counted::HighlightedLine);
        assert_eq!(lines(&text), 2);
        assert_eq!(lines(&text), 0);
        text.push_str("let c = 3;");
        assert_eq!(lines(&text), 1, "only the new line");
    }

    #[test]
    fn a_file_found_later_becomes_a_link_in_words_already_kept() {
        let folder = tempfile::tempdir().expect("a temp folder");
        std::fs::write(folder.path().join("panes.rs"), "").expect("a file");
        let files = ProjectFileLinks::new(folder.path().to_path_buf());
        let kept = Kept::default();
        let links = || {
            let doc = kept.reply(AT, "See `panes.rs`.");
            let Block::Paragraph(inline) = &doc.tops[0].block else {
                panic!("a paragraph");
            };
            let id = TextId {
                block: 1,
                ..TextId::default()
            };
            doc.words(id, inline, &files).links.len()
        };
        assert_eq!(links(), 0);
        files.learn(files.to_look_up().expect("a path to look up").run());
        assert_eq!(links(), 1);
    }

    #[test]
    fn leaving_a_chat_keeps_only_what_was_on_screen() {
        let kept = Kept::default();
        kept.reply((0, 0), "old");
        kept.next_frame();
        kept.reply((1, 0), "seen");
        kept.keep_only_drawn();
        let parses = |at, text: &str| {
            work_done_by(|| {
                kept.reply(at, text);
            })
            .of(Counted::MarkdownParse)
        };
        assert_eq!(parses((1, 0), "seen"), 0);
        assert_eq!(parses((0, 0), "old"), 1);
    }
}
