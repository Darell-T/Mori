use std::{iter::Peekable, ops::Range, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, ClickEvent, CursorStyle, Div, Entity, FontStyle, FontWeight,
    HitboxBehavior, InteractiveElement, InteractiveText, IntoElement, MouseMoveEvent,
    ParentElement, Pixels, Point, SharedString, Stateful, StatefulInteractiveElement,
    StrikethroughStyle, Styled, StyledText, TextLayout, TextRun, canvas, div, font, point, px,
    size,
};
use pulldown_cmark::{
    CodeBlockKind, Event, HeadingLevel, OffsetIter, Options, Parser, Tag, TagEnd,
};

use crate::{
    agent::{Act, OnAct},
    approval_box::ThreadRules,
    assets::Icon,
    code::{self, CodeLine, CodeStyle},
    file_icon::FileIcon,
    file_link::{FileLink, ProjectFileLinks},
    file_peek::{FilePeek, Spot},
    language::Fence,
    picture::{Written, is_whole_svg},
    selection::{TextId, TextSelection},
    theme,
    ui::hint,
};

mod fading;
mod kept;
mod links;
mod passages;
mod pictures;
mod pills;
mod typed;
use fading::{Fade, Fades, Place, faded, lines_of, shown_at};
use kept::Words;
pub(crate) use kept::{Doc, Kept};
use links::ICON_SPACE;
pub(crate) use passages::{Passage, replied, typed_words};
use pictures::Picture;

pub(crate) const TEXT_SIZE: f32 = 14.5;
const LINE_HEIGHT: f32 = 23.;
const TABLE_COLUMN: f32 = 120.;
const ICON_TO_TEXT: f32 = 0.9;
const ICON_LEAN: f32 = 0.2;
const DRAG_DISTANCE: f64 = 4.;

pub(crate) struct Scope<'a> {
    pub(crate) style: &'a CodeStyle,
    pub(crate) act: &'a OnAct,
    pub(crate) copied: Option<&'a SharedString>,
    pub(crate) code: InlineCode,
    pub(crate) text_size: f32,
    pub(crate) files: &'a ProjectFileLinks,
    pub(crate) thread: ThreadRules<'a>,
    pub(crate) selection: Option<&'a TextSelection>,
    pub(crate) kept: &'a Kept,
    pub(crate) peek: Option<&'a Entity<FilePeek>>,
}

struct Page<'a> {
    doc: &'a Doc,
    at: (usize, usize),
    scope: &'a Scope<'a>,
    fades: Option<Fades<'a>>,
}

impl Page<'_> {
    fn fades_in(&self, text: &str, marks: &[(Range<usize>, Mark)]) -> Vec<Fade> {
        self.fades
            .as_ref()
            .map(|fades| fades.of_next_text(text, marks))
            .unwrap_or_default()
    }

    fn next_text_shown(&self) -> f32 {
        self.fades.as_ref().map_or(1., Fades::next_start)
    }

    fn next_picture_shown(&self) -> f32 {
        self.fades.as_ref().map_or(1., Fades::of_next_picture)
    }

    fn text_id(&self, block: usize) -> TextId {
        TextId {
            entry: self.at.0,
            part: self.at.1,
            block,
            line: 0,
        }
    }

    fn words(&self, id: TextId, inline: &Inline) -> Rc<Words> {
        self.doc.words(id, inline, self.scope.files)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineCode {
    Tinted,
    Plain,
}

#[derive(Debug, PartialEq)]
enum Block {
    Paragraph(Inline),
    Heading(HeadingLevel, Inline),
    Code {
        fence: Fence,
        text: String,
    },
    Svg {
        fence: Fence,
        text: String,
        drawing: Written,
    },
    Image {
        alt: SharedString,
        src: Picture,
    },
    Pieces(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Table(Vec<Vec<Inline>>),
    Rule,
}

impl Block {
    fn has_code(&self) -> bool {
        match self {
            Self::Code { .. } => true,
            Self::Paragraph(inline) => !inline.marks.is_empty(),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Inline {
    text: String,
    marks: Vec<(Range<usize>, Mark)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Mark {
    Strong,
    Emphasis,
    Strike,
    Code,
    Link(String),
    File(FileLink),
    Room,
}

impl Mark {
    fn opened(tag: Tag) -> Option<Self> {
        match tag {
            Tag::Strong => Some(Self::Strong),
            Tag::Emphasis => Some(Self::Emphasis),
            Tag::Strikethrough => Some(Self::Strike),
            Tag::Link { dest_url, .. } => Some(Self::Link(dest_url.to_string())),
            _ => None,
        }
    }
}

fn plain<'a>(event: &'a Event) -> &'a str {
    match event {
        Event::Text(text) | Event::InlineHtml(text) | Event::InlineMath(text) => text,
        Event::SoftBreak => " ",
        Event::HardBreak => "\n",
        _ => "",
    }
}

fn parse(text: &str) -> Vec<Block> {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::MarkdownParse);
    blocks(&mut Events::of(text), None)
}

struct Events<'a> {
    text: &'a str,
    left: Peekable<OffsetIter<'a>>,
    defines_links: bool,
    source: Range<usize>,
    places: Vec<Place>,
    texts: usize,
}

impl<'a> Events<'a> {
    fn of(text: &'a str) -> Self {
        let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
        let parser = Parser::new_ext(text, options);
        let defines_links = parser.reference_definitions().iter().next().is_some();
        Self {
            text,
            defines_links,
            left: parser.into_offset_iter().peekable(),
            source: 0..0,
            places: Vec::new(),
            texts: 0,
        }
    }

    fn text_begins(&mut self) -> usize {
        self.texts += 1;
        self.texts - 1
    }

    fn take_back_text(&mut self, text: usize) {
        self.texts = text;
        self.places.retain(|place| place.text < text);
    }

    fn placed(&mut self, text: usize, at: usize, length: usize) {
        let marks_before = self.source.len().saturating_sub(length) / 2;
        self.places.push(Place {
            text,
            at,
            source: self.source.start + marks_before,
        });
    }

    fn take_places(&mut self, from: usize) -> Vec<Place> {
        self.texts = 0;
        let mut places = std::mem::take(&mut self.places);
        for place in &mut places {
            place.source += from;
        }
        places
    }

    fn peek(&mut self) -> Option<&Event<'a>> {
        self.left.peek().map(|(event, _)| event)
    }

    fn start(&mut self) -> Option<usize> {
        self.left.peek().map(|(_, range)| range.start)
    }

    fn next_if(&mut self, wanted: impl FnOnce(&Event) -> bool) -> Option<Event<'a>> {
        let (event, source) = self.left.next_if(|(event, _)| wanted(event))?;
        self.source = source;
        Some(event)
    }
}

impl<'a> Iterator for Events<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (event, source) = self.left.next()?;
        self.source = source;
        Some(event)
    }
}

fn blocks(events: &mut Events, until: Option<TagEnd>) -> Vec<Block> {
    let mut found = Vec::new();
    while let Some(event) = events.peek() {
        if matches!(event, Event::End(end) if Some(*end) == until) {
            events.next();
            break;
        }
        found.extend(next_block(events));
    }
    found
}

fn next_block(events: &mut Events) -> Option<Block> {
    if events.peek().is_some_and(is_inline) {
        return Some(words_and_pictures(events, None));
    }
    match events.next()? {
        Event::Start(tag) => block(events, tag),
        Event::Rule => Some(Block::Rule),
        _ => None,
    }
}

fn block(events: &mut Events, tag: Tag) -> Option<Block> {
    Some(match tag {
        Tag::Paragraph => words_and_pictures(events, Some(TagEnd::Paragraph)),
        Tag::Heading { level, .. } => {
            Block::Heading(level, inline(events, Some(TagEnd::Heading(level))))
        }
        Tag::CodeBlock(kind) => code_block(events, kind),
        Tag::List(start) => list(events, start),
        Tag::BlockQuote(kind) => Block::Quote(blocks(events, Some(TagEnd::BlockQuote(kind)))),
        Tag::Table(_) => table(events),
        _ => return None,
    })
}

fn code_block(events: &mut Events, kind: CodeBlockKind) -> Block {
    let fence = match kind {
        CodeBlockKind::Fenced(info) => Fence::new(&info),
        CodeBlockKind::Indented => Fence::new(""),
    };
    let mut text = String::new();
    let number = events.text_begins();
    while let Some(event) = events.next() {
        match event {
            Event::Text(part) => {
                events.placed(number, text.len(), part.len());
                text.push_str(&part);
            }
            Event::End(TagEnd::CodeBlock) => break,
            _ => {}
        }
    }
    let text = text.trim_end_matches('\n').to_owned();
    let drawing = (fence.icon == Some(FileIcon::SVG) && is_whole_svg(&text))
        .then(|| Written::new(&text))
        .flatten();
    match drawing {
        Some(drawing) => Block::Svg {
            fence,
            text,
            drawing,
        },
        None => Block::Code { fence, text },
    }
}

fn table(events: &mut Events) -> Block {
    let mut rows: Vec<Vec<Inline>> = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) => {
                let cell = inline(events, Some(TagEnd::TableCell));
                if let Some(row) = rows.last_mut() {
                    row.push(cell);
                }
                continue;
            }
            Event::End(TagEnd::Table) => break,
            _ => {}
        }
    }
    Block::Table(rows)
}

fn list(events: &mut Events, start: Option<u64>) -> Block {
    let mut items = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Item) => items.push(blocks(events, Some(TagEnd::Item))),
            Event::End(TagEnd::List(_)) => break,
            _ => {}
        }
    }
    Block::List { start, items }
}

fn is_inline(event: &Event) -> bool {
    match event {
        Event::Text(_)
        | Event::Code(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::InlineHtml(_)
        | Event::InlineMath(_) => true,
        Event::Start(tag) => matches!(
            tag,
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. }
        ),
        Event::End(end) => matches!(
            end,
            TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image
        ),
        _ => false,
    }
}

struct Image {
    alt: String,
    src: String,
    source: Range<usize>,
}

impl Image {
    fn read(events: &mut Events, address: &str) -> Self {
        let source = events.source.clone();
        let written = events.text.get(source.clone()).and_then(windows_path);
        let src = written.unwrap_or(address).to_owned();
        let mut alt = String::new();
        let mut open = 1;
        while open > 0
            && let Some(event) = events.next()
        {
            match event {
                Event::Start(Tag::Image { .. }) => open += 1,
                Event::End(TagEnd::Image) => open -= 1,
                Event::Code(code) => alt.push_str(&code),
                event => alt.push_str(plain(&event)),
            }
        }
        Self { alt, src, source }
    }
}

fn windows_path(image: &str) -> Option<&str> {
    let (_, address) = image.rsplit_once("](")?;
    let path = match address.trim_start().strip_prefix('<') {
        Some(quoted) => quoted.split_once('>')?.0,
        None => address.strip_suffix(')')?.split_whitespace().next()?,
    };
    (path.get(1..3) == Some(":\\")).then_some(path)
}

struct Writing {
    inline: Inline,
    open: Vec<(usize, Mark)>,
    number: usize,
}

impl Writing {
    fn begin(events: &mut Events) -> Self {
        Self {
            inline: Inline::default(),
            open: Vec::new(),
            number: events.text_begins(),
        }
    }

    fn take(&mut self, event: Event, events: &mut Events) {
        let start = self.inline.text.len();
        match event {
            Event::Start(tag) => self
                .open
                .extend(Mark::opened(tag).map(|mark| (start, mark))),
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                self.inline
                    .marks
                    .extend(self.open.pop().map(|(from, mark)| (from..start, mark)));
            }
            Event::Code(code) => {
                events.placed(self.number, start, code.len());
                self.inline.text.push_str(&code);
                self.inline
                    .marks
                    .push((start..self.inline.text.len(), Mark::Code));
            }
            event => {
                let words = plain(&event);
                events.placed(self.number, start, words.len());
                self.inline.text.push_str(words);
            }
        }
    }

    fn is_in_link(&self) -> bool {
        self.open
            .iter()
            .any(|(_, mark)| matches!(mark, Mark::Link(_)))
    }

    fn link_to(&mut self, image: Image, events: &mut Events) {
        let start = self.inline.text.len();
        events.places.push(Place {
            text: self.number,
            at: start,
            source: image.source.start,
        });
        if image.alt.is_empty() {
            let name = Picture::of(&image.src).name();
            self.inline.text.push_str(&name);
        } else {
            self.inline.text.push_str(&image.alt);
        }
        if !self.is_in_link() {
            let range = start..self.inline.text.len();
            self.inline.marks.push((range, Mark::Link(image.src)));
        }
    }

    fn end(mut self) -> Inline {
        let end = self.inline.text.len();
        let open = self.open.into_iter();
        self.inline
            .marks
            .extend(open.map(|(from, mark)| (from..end, mark)));
        self.inline
    }
}

fn next_in<'a>(events: &mut Events<'a>, until: Option<TagEnd>) -> Option<Event<'a>> {
    let event = events.next_if(|event| until.is_some() || is_inline(event))?;
    let is_end = matches!(&event, Event::End(end) if Some(*end) == until);
    (!is_end).then_some(event)
}

fn inline(events: &mut Events, until: Option<TagEnd>) -> Inline {
    let mut writing = Writing::begin(events);
    while let Some(event) = next_in(events, until) {
        if let Event::Start(Tag::Image { dest_url, .. }) = &event {
            let image = Image::read(events, dest_url);
            writing.link_to(image, events);
        } else {
            writing.take(event, events);
        }
    }
    writing.end()
}

fn words_and_pictures(events: &mut Events, until: Option<TagEnd>) -> Block {
    let mut pieces = Vec::new();
    let mut writing = Writing::begin(events);
    while let Some(event) = next_in(events, until) {
        let Event::Start(Tag::Image { dest_url, .. }) = &event else {
            writing.take(event, events);
            continue;
        };
        let image = Image::read(events, dest_url);
        let src = Picture::of(&image.src);
        if writing.is_in_link() && matches!(src, Picture::Web(_)) {
            writing.link_to(image, events);
            continue;
        }
        let still_open = writing.open.iter().map(|(_, mark)| (0, mark.clone()));
        let still_open = still_open.collect();
        pieces.extend(piece(writing, events));
        let number = events.text_begins();
        events.places.push(Place {
            text: number,
            at: 0,
            source: image.source.end.saturating_sub(1),
        });
        pieces.push(Block::Image {
            alt: image.alt.into(),
            src,
        });
        writing = Writing::begin(events);
        writing.open = still_open;
    }
    if pieces.is_empty() {
        return Block::Paragraph(writing.end());
    }
    pieces.extend(piece(writing, events));
    match pieces.pop() {
        Some(only) if pieces.is_empty() => only,
        last => {
            pieces.extend(last);
            Block::Pieces(pieces)
        }
    }
}

fn piece(writing: Writing, events: &mut Events) -> Option<Block> {
    let number = writing.number;
    let mut inline = writing.end();
    let before = inline.text.len() - inline.text.trim_start().len();
    let text = inline.text.trim().to_owned();
    if text.is_empty() {
        events.take_back_text(number);
        return None;
    }
    for (range, _) in &mut inline.marks {
        range.start = range.start.saturating_sub(before).min(text.len());
        range.end = range.end.saturating_sub(before).min(text.len());
    }
    inline.marks.retain(|(range, _)| !range.is_empty());
    for place in events
        .places
        .iter_mut()
        .filter(|place| place.text == number)
    {
        place.source += before.saturating_sub(place.at);
        place.at = place.at.saturating_sub(before);
    }
    inline.text = text;
    Some(Block::Paragraph(inline))
}

pub(crate) fn without_backticks(text: &str) -> SharedString {
    text.replace('`', "").into()
}

pub(crate) fn render(text: &str, at: (usize, usize), scope: &Scope) -> Div {
    let doc = scope.kept.reply(at, text);
    let blocks = (0..doc.len()).map(|index| doc.draw(index, at, scope, None));
    div().flex().flex_col().gap(px(10.)).children(blocks)
}

pub(crate) fn as_typed(
    text: SharedString,
    text_size: f32,
    at: (usize, usize),
    scope: &Scope,
) -> AnyElement {
    let doc = scope.kept.typed(at, &text);
    let page = Page {
        doc: &doc,
        at,
        scope,
        fades: None,
    };
    if !doc.blocks().any(Block::has_code) {
        return selectable(text, page.text_id(0), scope).into_any_element();
    }
    let shown = doc.blocks().enumerate().map(|(index, block)| {
        let id = format!("typed-{}-{}-{index}", at.0, at.1);
        let place = (page.text_id(index + 1), id);
        match block {
            Block::Paragraph(inline) => {
                paragraph(inline, place, text_size, FontWeight::NORMAL, &page)
            }
            Block::Code { fence, text } => code(fence, text, place, &page),
            _ => div().into_any_element(),
        }
    });
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(shown)
        .into_any_element()
}

pub(crate) fn selectable(text: SharedString, id: TextId, scope: &Scope) -> Div {
    let styled = StyledText::new(text.clone());
    let layout = styled.layout().clone();
    div()
        .relative()
        .children(
            scope
                .selection
                .map(|selection| selection.behind(id, text, layout)),
        )
        .child(styled)
}

fn column(blocks: &[Block], counter: &mut usize, page: &Page) -> Div {
    div().flex().flex_col().gap(px(10.)).children(
        blocks
            .iter()
            .map(|block| block_element(block, counter, page)),
    )
}

fn block_element(block: &Block, counter: &mut usize, page: &Page) -> AnyElement {
    let scope = page.scope;
    *counter += 1;
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::MarkdownBlock);
    let id = format!("md-{}-{}-{}", page.at.0, page.at.1, counter);
    let text_id = page.text_id(*counter);
    match block {
        Block::Paragraph(inline) => paragraph(
            inline,
            (text_id, id),
            scope.text_size,
            FontWeight::NORMAL,
            page,
        ),
        Block::Heading(level, inline) => heading(*level, inline, (text_id, id), page),
        Block::Code { fence, text } => code(fence, text, (text_id, id), page),
        Block::Svg {
            fence,
            text,
            drawing,
        } => pictures::drawing((fence, text, drawing), (text_id, id), page),
        Block::Image { alt, src } => pictures::picture((alt, src), (text_id, id), page),
        Block::Pieces(pieces) => column(pieces, counter, page).into_any_element(),
        Block::List { start, items } => list_element(*start, items, counter, page),
        Block::Quote(inner) => div()
            .pl(px(12.))
            .border_l_2()
            .border_color(theme::ink(0.15))
            .text_color(theme::text_soft())
            .child(column(inner, counter, page))
            .into_any_element(),
        Block::Table(rows) => table_element(rows, (text_id, &id), page),
        Block::Rule => div()
            .h(px(1.))
            .my(px(4.))
            .bg(theme::divider())
            .into_any_element(),
    }
}

fn heading(level: HeadingLevel, inline: &Inline, at: (TextId, String), page: &Page) -> AnyElement {
    let bump = [(HeadingLevel::H1, 3.5), (HeadingLevel::H2, 2.)]
        .into_iter()
        .find_map(|(kind, bump)| (kind == level).then_some(bump))
        .unwrap_or(0.5);
    let text_size = page.scope.text_size + bump;
    div()
        .pt(px(4.))
        .child(paragraph(inline, at, text_size, FontWeight::SEMIBOLD, page))
        .into_any_element()
}

fn list_element(
    start: Option<u64>,
    items: &[Vec<Block>],
    counter: &mut usize,
    page: &Page,
) -> AnyElement {
    let text_size = page.scope.text_size;
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(items.iter().enumerate().map(|(index, item)| {
            let marker = match start {
                Some(first) => format!("{}.", first + index as u64),
                None => "•".to_owned(),
            };
            let shown = page.next_text_shown();
            div()
                .flex()
                .gap(px(6.))
                .child(
                    div()
                        .when(shown < 1., |marker| marker.opacity(shown))
                        .w(px(20.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .pr(px(4.))
                        .text_size(px(text_size))
                        .line_height(px(text_size * LINE_HEIGHT / TEXT_SIZE))
                        .text_color(theme::text_muted())
                        .child(marker),
                )
                .child(div().flex_1().min_w_0().child(column(item, counter, page)))
        }))
        .into_any_element()
}

fn table_element(rows: &[Vec<Inline>], (text_id, id): (TextId, &str), page: &Page) -> AnyElement {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut cells = 0..;
    div()
        .id(SharedString::from(format!("{id}-table")))
        .overflow_x_scroll()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .child(
            div()
                .min_w(px(columns as f32 * TABLE_COLUMN))
                .flex()
                .flex_col()
                .children(rows.iter().enumerate().map(|(at, row)| {
                    let head = at == 0;
                    div()
                        .flex()
                        .when(at + 1 < rows.len(), |row| {
                            row.border_b_1().border_color(theme::ink(0.06))
                        })
                        .when(head, |row| row.bg(theme::ink(0.03)))
                        .children(row.iter().enumerate().map(|(column, cell)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(12.))
                                .py(px(7.))
                                .child(paragraph(
                                    cell,
                                    (
                                        TextId {
                                            line: cells.next().unwrap_or(usize::MAX),
                                            ..text_id
                                        },
                                        format!("{id}-{at}-{column}"),
                                    ),
                                    page.scope.text_size - 1.,
                                    if head {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    },
                                    page,
                                ))
                        }))
                })),
        )
        .into_any_element()
}

fn paragraph(
    inline: &Inline,
    (text_id, id): (TextId, String),
    text_size: f32,
    weight: FontWeight,
    page: &Page,
) -> AnyElement {
    let scope = page.scope;
    let words = page.words(text_id, inline);
    let base = font(theme::UI_FONT);
    let runs = runs(words.text.len(), &words.marks, (&base, weight), scope.code);
    let fades = page.fades_in(&words.text, &words.marks);
    let styled = StyledText::new(words.text.clone()).with_runs(faded(runs, &fades));
    let line_height = text_size * LINE_HEIGHT / TEXT_SIZE;
    let text = div()
        .relative()
        .text_size(px(text_size))
        .line_height(px(line_height))
        .text_color(theme::text())
        .children(pills::behind_code(
            words.text.clone(),
            &words.marks,
            &fades,
            styled.layout().clone(),
            (text_size, scope.code),
        ))
        .children(scope.selection.map(|selection| {
            selection.behind(text_id, words.text.clone(), styled.layout().clone())
        }));
    let links = words.links.clone();
    if links.is_empty() {
        return text.child(styled).into_any_element();
    }
    let layout = styled.layout().clone();
    let icons = file_icons(&links, &fades, layout.clone(), (text_size, line_height));
    let hand = hand_over_links(links.clone(), layout.clone());
    let explained = links.clone();
    let peek = scope
        .peek
        .map(|peek| peek_over_links(links.clone(), layout.clone(), peek));
    let is_peeked = peek.is_some();
    let act = scope.act.clone();
    let id = SharedString::from(id);
    text.id(id.clone())
        .debug_selector(|| "links".to_owned())
        .on_click(move |event, window, cx| {
            let ClickEvent::Mouse(mouse) = event else {
                return;
            };
            if is_drag(mouse.down.position, mouse.up.position) {
                return;
            }
            let pressed = link_at(&links, &layout, mouse.down.position);
            let released = link_at(&links, &layout, mouse.up.position);
            match released.filter(|_| released.map(|(at, _)| at) == pressed.map(|(at, _)| at)) {
                Some((_, Target::Web(url))) => cx.open_url(url),
                Some((_, Target::File(link))) => act(0, Act::OpenLink(link.clone()), window, cx),
                None => {}
            }
        })
        .child(
            InteractiveText::new(id, styled).tooltip(move |index, window, cx| {
                let (_, target) = explained.iter().find(|(range, _)| range.contains(&index))?;
                if is_peeked && matches!(target, Target::File(_)) {
                    return None;
                }
                Some(hint(target.explained())(window, cx))
            }),
        )
        .child(hand)
        .children(peek)
        .child(icons)
        .into_any_element()
}

fn is_drag(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    (to - from).magnitude() > DRAG_DISTANCE
}

fn link_at<'a>(
    links: &'a [(Range<usize>, Target)],
    layout: &TextLayout,
    position: Point<Pixels>,
) -> Option<(usize, &'a Target)> {
    let index = layout.index_for_position(position).ok()?;
    links
        .iter()
        .find(|(range, _)| range.contains(&index))
        .map(|(range, target)| (range.start, target))
}

fn peek_over_links(
    links: Rc<[(Range<usize>, Target)]>,
    layout: TextLayout,
    peek: &Entity<FilePeek>,
) -> impl IntoElement + use<> {
    let peek = peek.downgrade();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() || event.pressed_button.is_some() || !hitbox.is_hovered(window) {
                    return;
                }
                if let Some(spot) = spot_at(&links, &layout, event.position) {
                    peek.update(cx, |peek, cx| peek.point_at(spot, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn spot_at(
    links: &[(Range<usize>, Target)],
    layout: &TextLayout,
    mouse: Point<Pixels>,
) -> Option<Spot> {
    let index = layout.index_for_position(mouse).ok()?;
    let (range, target) = links.iter().find(|(range, _)| range.contains(&index))?;
    let Target::File(link) = target else {
        return None;
    };
    let (start, end) = (
        layout.position_for_index(range.start)?,
        layout.position_for_index(range.end)?,
    );
    let (text, height) = (layout.bounds(), layout.line_height());
    let row = ((mouse.y - start.y) / height).floor().max(0.);
    let top = start.y + height * row;
    let left = if row > 0. { text.left() } else { start.x };
    let right = if top + height > end.y {
        end.x
    } else {
        text.right()
    };
    Some(Spot {
        link: link.clone(),
        place: Bounds::from_corners(point(left, top), point(right, top + height)),
    })
}

fn hand_over_links(
    links: Rc<[(Range<usize>, Target)]>,
    layout: TextLayout,
) -> impl IntoElement + use<> {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            if link_at(&links, &layout, window.mouse_position()).is_some() {
                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[derive(Clone)]
enum Target {
    Web(String),
    File(FileLink),
}

impl Target {
    fn of(mark: &Mark) -> Option<Self> {
        match mark {
            Mark::Link(url) => Some(Self::Web(url.clone())),
            Mark::File(link) => Some(Self::File(link.clone())),
            _ => None,
        }
    }

    fn explained(&self) -> SharedString {
        match self {
            Self::Web(url) => url.clone().into(),
            Self::File(link) => match link.line() {
                Some(line) => format!("{}, line {line}", link.path).into(),
                None => link.path.clone(),
            },
        }
    }
}

fn file_icons(
    links: &[(Range<usize>, Target)],
    fades: &[Fade],
    layout: TextLayout,
    (text_size, line_height): (f32, f32),
) -> impl IntoElement + use<> {
    let icons: Vec<(usize, FileIcon, f32)> = links
        .iter()
        .filter_map(|(range, target)| match target {
            Target::File(link) => Some((
                range.start,
                FileIcon::file(&link.path),
                shown_at(fades, range.start),
            )),
            Target::Web(_) => None,
        })
        .collect();
    canvas(
        move |_, window, cx| {
            icons
                .into_iter()
                .filter_map(|(link_start, icon, shown)| {
                    let spot = icon_spot(&layout, link_start, (text_size, line_height))?;
                    let mut icon = div()
                        .opacity(shown)
                        .child(icon.render(spot.size.width.into()))
                        .into_any_element();
                    icon.prepaint_as_root(spot.origin, spot.size.into(), window, cx);
                    Some(icon)
                })
                .collect::<Vec<_>>()
        },
        |_, icons, window, cx| {
            for mut icon in icons {
                icon.paint(window, cx);
            }
        },
    )
    .absolute()
    .size_full()
}

fn icon_spot(
    layout: &TextLayout,
    link_start: usize,
    (text_size, line_height): (f32, f32),
) -> Option<Bounds<Pixels>> {
    let name = layout.position_for_index(link_start)?;
    let space = layout.position_for_index(link_start.checked_sub(ICON_SPACE.len())?)?;
    let left = if space.y == name.y {
        space.x
    } else {
        layout.bounds().left()
    };
    let room = name.x - left;
    let side = px(text_size * ICON_TO_TEXT).min(room);
    let corner = point(
        left + (room - side) * ICON_LEAN,
        name.y + (px(line_height) - side) / 2.,
    );
    Some(Bounds::new(corner, size(side, side)))
}

fn runs(
    length: usize,
    marks: &[(Range<usize>, Mark)],
    (base, weight): (&gpui::Font, FontWeight),
    code: InlineCode,
) -> Vec<TextRun> {
    code::interval_cuts(0..length, marks)
        .into_iter()
        .map(|piece| {
            let mut run = TextRun {
                len: piece.len(),
                font: base.clone(),
                color: theme::text().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            run.font.weight = weight;
            for mark in code::covering(marks, &piece) {
                apply(&mut run, mark, code);
            }
            run
        })
        .collect()
}

fn apply(run: &mut TextRun, mark: &Mark, code: InlineCode) {
    match mark {
        Mark::Strong => run.font.weight = FontWeight::SEMIBOLD,
        Mark::Emphasis => run.font.style = FontStyle::Italic,
        Mark::Strike => {
            run.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(theme::text_muted().into()),
            });
        }
        Mark::Code => {
            run.font = font(theme::MONO_FONT);
            if code == InlineCode::Tinted {
                run.color = theme::code_tint().text.into();
            }
        }
        Mark::Room => run.font = font(theme::UI_FONT),
        Mark::File(_) => {
            let blue = theme::dark_or_light(0x6CB6FF, 0x2563EB);
            run.font = font(theme::UI_FONT);
            run.color = blue.into();
            run.background_color = None;
            run.underline = None;
        }
        Mark::Link(_) => {
            let blue = theme::dark_or_light(0x6CB6FF, 0x2563EB);
            run.color = blue.into();
            run.underline = None;
        }
    }
}

fn code(fence: &Fence, text: &str, (text_id, id): (TextId, String), page: &Page) -> AnyElement {
    let (id, scope) = (SharedString::from(id), page.scope);
    let lines = page.doc.code(text_id.block, fence.language, text);
    let fades = page.fades_in(text, &[]);
    theme::on_card(|| {
        code_card(
            code_title(
                fence,
                page.doc
                    .code_link(text_id, fence, scope.files)
                    .map(|link| (link, text, scope.act, &id)),
            )
            .child(copy_button(&id, text, scope)),
            code_body(
                &lines,
                lines_of(text, &fades),
                (text_id, &id),
                scope.style,
                scope.selection,
                page.doc.code_scroll(text_id.block),
            ),
        )
    })
}

fn code_card(title: Div, body: AnyElement) -> AnyElement {
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.15))
        .bg(theme::surface(1.))
        .overflow_hidden()
        .child(title)
        .child(body)
        .into_any_element()
}

fn code_title(fence: &Fence, target: Option<(FileLink, &str, &OnAct, &SharedString)>) -> Div {
    let label = div().flex_1().min_w_0().flex().items_center().gap(px(6.));
    let label = if let Some((link, text, act, id)) = target {
        let name = crate::attached::label(&link.path);
        let icon = FileIcon::file(&link.path);
        let action = if text.trim().is_empty() {
            Act::OpenLink(link)
        } else {
            Act::OpenSnippet {
                link,
                snippet: text.to_owned().into(),
            }
        };
        let act = act.clone();
        let blue = theme::dark_or_light(0x6BA6FF, 0x2563EB);
        label
            .id(SharedString::from(format!("{id}-file")))
            .cursor_pointer()
            .text_color(blue)
            .hover(|style| style.underline())
            .tooltip(hint("Open snippet in side panel"))
            .on_click(move |_, window, cx| act(0, action.clone(), window, cx))
            .child(icon.render(13.))
            .child(div().min_w_0().truncate().child(name))
            .into_any_element()
    } else {
        label
            .children(fence.icon.map(|icon| icon.render(13.)))
            .child(div().min_w_0().truncate().child(fence.name.clone()))
            .into_any_element()
    };
    div()
        .h(px(32.))
        .pl(px(12.))
        .pr(px(4.))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(theme::ink(0.09))
        .bg(theme::ink(0.04))
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(label)
}

fn code_button(id: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
}

fn copy_button(id: &SharedString, text: &str, scope: &Scope) -> Stateful<Div> {
    let is_copied = scope.copied == Some(id);
    let act = scope.act.clone();
    let copy = Act::CopyText {
        key: id.clone(),
        text: text.to_owned().into(),
    };
    let (icon, words) = if is_copied {
        (Icon::CHECK, "Copied")
    } else {
        (Icon::COPY, "Copy")
    };
    code_button(id.clone())
        .on_click(move |_, window, cx| act(0, copy.clone(), window, cx))
        .child(icon.render(12., theme::text_muted()))
        .child(words)
}

fn code_body(
    lines: &[CodeLine],
    fades: impl IntoIterator<Item = Vec<Fade>>,
    (text_id, id): (TextId, &SharedString),
    style: &CodeStyle,
    selection: Option<&TextSelection>,
    scroll: gpui::ScrollHandle,
) -> AnyElement {
    let fades = fades.into_iter().chain(std::iter::repeat_with(Vec::new));
    let (texts, lines): (Vec<_>, Vec<_>) = lines
        .iter()
        .zip(fades)
        .map(|(line, fades)| {
            let words = style.painted(line, fades);
            let drawn = (line.text.clone(), words.layout().clone());
            let row = div()
                .h(px(style.line_height()))
                .whitespace_nowrap()
                .text_color(style.plain)
                .child(words);
            (drawn, row)
        })
        .unzip();
    let behind = selection.map(|selection| selection.behind_lines(text_id, texts));
    let inner = div()
        .flex()
        .flex_col()
        .items_start()
        .flex_none()
        .min_w_full()
        .children(lines);
    let shift_scroll = scroll.clone();
    let mut scroll_pane = div()
        .id(SharedString::from(format!("{id}-body")))
        .track_scroll(&scroll)
        .flex()
        .min_w_0()
        .overflow_x_scroll()
        .on_scroll_wheel(move |event, window, cx| {
            let max_x = shift_scroll.max_offset().x;
            if max_x <= px(0.) || !event.modifiers.shift {
                return;
            }
            let dy = event.delta.pixel_delta(px(28.)).y;
            if dy != px(0.) {
                let offset = shift_scroll.offset();
                let next_x = (offset.x + dy).clamp(-max_x, px(0.));
                shift_scroll.set_offset(point(next_x, offset.y));
                window.refresh();
                cx.stop_propagation();
            }
        })
        .px(px(14.))
        .py(px(10.))
        .font_family(style.font.clone())
        .text_size(px(style.size))
        .line_height(px(style.line_height()))
        .child(inner);
    scroll_pane.style().restrict_scroll_to_axis = Some(true);
    div()
        .flex()
        .flex_col()
        .bg(style.surface)
        .child(div().relative().children(behind).child(scroll_pane))
        .child(code_scrollbar(scroll))
        .into_any_element()
}

fn code_scrollbar(scroll: gpui::ScrollHandle) -> impl IntoElement {
    let track = theme::ink(0.11);
    let thumb = theme::ink(0.43);
    div()
        .h(px(10.))
        .mx(px(10.))
        .mb(px(4.))
        .debug_selector(|| "code-scrollbar".to_owned())
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox, window, _| {
                    let max_x = f32::from(scroll.max_offset().x);
                    let view_w = f32::from(scroll.bounds().size.width);
                    let track_w = f32::from(bounds.size.width);
                    if max_x <= 1. || view_w <= 0. || track_w <= 0. {
                        return;
                    }
                    let total_w = view_w + max_x;
                    let thumb_w = (track_w * (view_w / total_w)).max(24.).min(track_w);
                    let ratio = (-f32::from(scroll.offset().x) / max_x).clamp(0., 1.);
                    let thumb_x = (track_w - thumb_w) * ratio;
                    let bar = |x, width, color| {
                        gpui::fill(
                            Bounds::new(
                                point(bounds.left() + px(x), bounds.top() + px(2.)),
                                size(px(width), px(6.)),
                            ),
                            color,
                        )
                        .corner_radii(px(3.))
                    };
                    window.paint_quad(bar(0., track_w, track));
                    window.paint_quad(bar(thumb_x, thumb_w, thumb));
                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                    window.on_mouse_event(
                        move |event: &gpui::MouseDownEvent, phase, window, cx| {
                            if !phase.bubble()
                                || event.button != gpui::MouseButton::Left
                                || !hitbox.is_hovered(window)
                            {
                                return;
                            }
                            let along = f32::from(event.position.x - bounds.left()) / track_w;
                            scroll.set_offset(point(px(-along * max_x), scroll.offset().y));
                            window.refresh();
                            cx.stop_propagation();
                        },
                    );
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;

    #[gpui::test]
    fn wide_code_scrolls_with_trackpad_shift_wheel_and_track_click(cx: &mut gpui::TestAppContext) {
        use gpui::{
            Context, Modifiers, Render, ScrollDelta, ScrollHandle, ScrollWheelEvent, Window,
        };

        struct Card(ScrollHandle, String);

        impl Render for Card {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let lines = code::read_lines(&self.1, Language::named("rust").expect("Rust"), &[]);
                let body = code_body(
                    &lines,
                    [],
                    (TextId::default(), &"wide".into()),
                    &CodeStyle::kratos(theme::Appearance::Dark),
                    None,
                    self.0.clone(),
                );
                div().w(px(240.)).child(code_card(div(), body))
            }
        }

        let scroll = ScrollHandle::new();
        let (card, cx) =
            cx.add_window_view(|_, _| Card(scroll.clone(), "let value = 42; ".repeat(32)));
        cx.simulate_resize(size(px(320.), px(160.)));
        assert!(scroll.max_offset().x > px(0.));
        for (delta, shift) in [(point(-32., 0.), false), (point(0., -32.), true)] {
            let before = scroll.offset().x;
            cx.simulate_event(ScrollWheelEvent {
                position: scroll.bounds().center(),
                delta: ScrollDelta::Pixels(delta.map(px)),
                modifiers: Modifiers {
                    shift,
                    ..Default::default()
                },
                ..Default::default()
            });
            cx.run_until_parked();
            assert!(scroll.offset().x < before);
        }
        let track = cx.debug_bounds("code-scrollbar").expect("scrollbar");
        cx.simulate_click(track.center(), Modifiers::none());
        assert!((scroll.offset().x + scroll.max_offset().x / 2.).abs() < px(1.));
        card.update(cx, |card, cx| {
            card.1 = "let x = 1;".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(scroll.max_offset().x, px(0.));
    }

    #[test]
    fn a_file_icon_stays_inside_its_gap_in_the_real_font() {
        use gpui::{AppContext as _, Context, HeadlessAppContext, Render, Window};

        const LINE: &str = "I read the policy code in panes.rs and panes.rs too";

        struct Reply {
            shown: Inline,
            text_size: f32,
            layout: TextLayout,
        }

        impl Render for Reply {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let base = font(theme::UI_FONT);
                let runs = runs(
                    self.shown.text.len(),
                    &self.shown.marks,
                    (&base, FontWeight::NORMAL),
                    InlineCode::Tinted,
                );
                let words = StyledText::new(self.shown.text.clone()).with_runs(runs);
                self.layout = words.layout().clone();
                div()
                    .size_full()
                    .text_size(px(self.text_size))
                    .line_height(px(self.text_size * LINE_HEIGHT / TEXT_SIZE))
                    .child(words)
            }
        }

        let folder = tempfile::tempdir().expect("a folder");
        std::fs::write(folder.path().join("panes.rs"), "").expect("a file");
        let files = ProjectFileLinks::new(folder.path().to_path_buf());
        let Block::Paragraph(inline) = &parse(LINE)[0] else {
            panic!("a paragraph");
        };
        links::with_file_links(inline, &files);
        if let Some(look_up) = files.to_look_up() {
            files.learn(look_up.run());
        }
        let shown = links::with_file_links(inline, &files);
        let starts: Vec<usize> = shown
            .marks
            .iter()
            .filter(|(_, mark)| matches!(mark, Mark::File(_)))
            .map(|(range, _)| range.start)
            .collect();
        assert_eq!(starts.len(), 2);

        let text_system = gpui_platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::new(text_system);
        cx.update(|cx| crate::assets::load_fonts(cx));
        let (mut beside_a_word, mut at_a_line_start) = (0, 0);
        for text_size in [11., TEXT_SIZE, 18., 24.] {
            for width in (8..60).map(|ems| text_size * ems as f32 / 2.) {
                let reply = Reply {
                    shown: shown.clone(),
                    text_size,
                    layout: TextLayout::default(),
                };
                let window = cx
                    .open_window(size(px(width), px(900.)), |_, cx| cx.new(|_| reply))
                    .expect("a window");
                cx.run_until_parked();
                let layout = cx
                    .read_window(&window, |reply, cx| reply.read(cx).layout.clone())
                    .expect("a reply");
                let line_height = text_size * LINE_HEIGHT / TEXT_SIZE;
                for &start in &starts {
                    let icon = icon_spot(&layout, start, (text_size, line_height)).expect("a spot");
                    let name = layout.position_for_index(start).expect("a name");
                    let word_end = start - ICON_SPACE.len() - 1;
                    let word = layout.position_for_index(word_end).expect("a word");
                    assert!(icon.left() >= layout.bounds().left(), "cut off at {width}");
                    assert!(
                        name.x - icon.right() >= px(text_size * 0.12),
                        "touches the name at {text_size} in {width}"
                    );
                    assert!(
                        icon.size.width >= px(text_size * ICON_TO_TEXT - 0.01),
                        "squeezed at {text_size} in {width}"
                    );
                    let middle = name.y + px(line_height / 2.);
                    assert!((icon.center().y - middle).abs() < px(0.01));
                    if word.y == name.y {
                        beside_a_word += 1;
                        assert!(
                            icon.left() - word.x >= px(text_size * 0.25),
                            "touches the word at {text_size} in {width}"
                        );
                    } else {
                        at_a_line_start += 1;
                    }
                }
            }
        }
        assert!(beside_a_word > 0 && at_a_line_start > 0);
    }

    fn text(inline: &str) -> Inline {
        Inline {
            text: inline.to_owned(),
            marks: Vec::new(),
        }
    }

    #[test]
    fn paragraphs_lists_and_code_blocks_are_told_apart() {
        let blocks = parse("Done.\n\n- one\n- two\n\n```rust\nlet x = 1;\n```");
        assert_eq!(
            blocks,
            [
                Block::Paragraph(text("Done.")),
                Block::List {
                    start: None,
                    items: vec![
                        vec![Block::Paragraph(text("one"))],
                        vec![Block::Paragraph(text("two"))]
                    ],
                },
                Block::Code {
                    fence: Fence::new("rust"),
                    text: "let x = 1;".to_owned()
                },
            ]
        );
    }

    #[test]
    fn inline_marks_cover_their_text() {
        let blocks = parse("Run `cargo test` for **all** of it.");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("a paragraph");
        };
        assert_eq!(inline.text, "Run cargo test for all of it.");
        assert_eq!(inline.marks, [(4..14, Mark::Code), (19..22, Mark::Strong)]);
    }

    #[test]
    fn plain_inline_code_keeps_the_text_color_and_tinted_code_does_not() {
        let blocks = parse("Run `cargo test` now.");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("a paragraph");
        };
        let code_color = |code| {
            let base = (&font(theme::UI_FONT), FontWeight::NORMAL);
            let runs = runs(inline.text.len(), &inline.marks, base, code);
            runs[1].color
        };
        let text: gpui::Hsla = theme::text().into();
        assert_eq!(code_color(InlineCode::Plain), text);
        assert_ne!(code_color(InlineCode::Tinted), text);
    }

    #[test]
    fn a_table_keeps_its_header_and_rows_as_cells() {
        let blocks =
            parse("| Field | Worst case |\n| --- | --- |\n| email | bartholomew@example.com |");
        assert_eq!(
            blocks,
            vec![Block::Table(vec![
                vec![text("Field"), text("Worst case")],
                vec![text("email"), text("bartholomew@example.com")],
            ])]
        );
    }

    #[test]
    fn a_half_arrived_reply_still_draws() {
        let blocks = parse("Here:\n\n```rust\nfn main() {");
        assert_eq!(
            blocks[1],
            Block::Code {
                fence: Fence::new("rust"),
                text: "fn main() {".to_owned()
            }
        );
        let Block::Paragraph(inline) = &parse("This is **bold so far")[0] else {
            panic!("a paragraph");
        };
        assert_eq!(inline.text, "This is **bold so far");
    }

    #[test]
    fn typed_and_received_fences_strip_attributes_before_matching() {
        for (info, tag, hint) in [
            ("RuSt,no_run", "rs", ""),
            ("TS title=app.ts", "typescript", "app.ts"),
        ] {
            let source = format!("```{info}\nlet x = 1;\n```");
            let expected = [Block::Code {
                fence: Fence {
                    file_hint: hint.into(),
                    ..Fence::new(tag)
                },
                text: "let x = 1;".to_owned(),
            }];
            assert_eq!(parse(&source), expected);
            assert_eq!(typed::blocks(&source), expected);
        }
    }

    #[test]
    fn only_rust_fences_use_the_rust_highlighter() {
        let rust = Language::named("rust").expect("Rust");
        let is_rust = |fence| Language::named(fence) == Some(rust);
        assert!(is_rust("rust"));
        assert!(is_rust("rs"));
        assert!(is_rust("Rust"));
        assert!(!is_rust("ts"));
        assert!(!is_rust("tsx"));
        assert!(!is_rust("js"));
        assert!(!is_rust("python"));
        assert!(!is_rust("go"));
        assert!(!is_rust(""));
    }
}
