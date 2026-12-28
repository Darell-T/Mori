use std::{iter::Peekable, ops::Range, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, CursorStyle, Div, FontStyle, FontWeight, HitboxBehavior, Hsla,
    InteractiveElement, InteractiveText, IntoElement, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, TextLayout, TextRun,
    UnderlineStyle, canvas, div, font, point, px, size,
};
use pulldown_cmark::{
    CodeBlockKind, Event, HeadingLevel, OffsetIter, Options, Parser, Tag, TagEnd,
};

use crate::{
    agent::{Act, OnAct},
    approval_box::ThreadRules,
    assets::Icon,
    code::{self, CodeStyle},
    file_icon::FileIcon,
    file_link::{FileLink, ProjectFileLinks},
    selection::{TextId, TextSelection},
    theme,
    ui::hint,
};

mod kept;
mod links;
mod passages;
mod typed;
use kept::Words;
pub(crate) use kept::{Doc, Kept};
pub(crate) use passages::{Passage, replied, typed_words};

pub(crate) const TEXT_SIZE: f32 = 14.5;
const LINE_HEIGHT: f32 = 23.;
const TABLE_COLUMN: f32 = 120.;
const ICON_TO_TEXT: f32 = 0.9;
const ICON_GAP_TO_TEXT: f32 = 0.25;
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
}

struct Page<'a> {
    doc: &'a Doc,
    at: (usize, usize),
    scope: &'a Scope<'a>,
}

impl Page<'_> {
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
        language: String,
        text: String,
    },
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
    FileIconSpace,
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
    left: Peekable<OffsetIter<'a>>,
    defines_links: bool,
}

impl<'a> Events<'a> {
    fn of(text: &'a str) -> Self {
        let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
        let parser = Parser::new_ext(text, options);
        let defines_links = parser.reference_definitions().iter().next().is_some();
        Self {
            defines_links,
            left: parser.into_offset_iter().peekable(),
        }
    }

    fn peek(&mut self) -> Option<&Event<'a>> {
        self.left.peek().map(|(event, _)| event)
    }

    fn start(&mut self) -> Option<usize> {
        self.left.peek().map(|(_, range)| range.start)
    }

    fn next_if(&mut self, wanted: impl FnOnce(&Event) -> bool) -> Option<Event<'a>> {
        self.left
            .next_if(|(event, _)| wanted(event))
            .map(|(event, _)| event)
    }
}

impl<'a> Iterator for Events<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.left.next().map(|(event, _)| event)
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
        return Some(Block::Paragraph(inline(events, None)));
    }
    match events.next()? {
        Event::Start(tag) => block(events, tag),
        Event::Rule => Some(Block::Rule),
        _ => None,
    }
}

fn block(events: &mut Events, tag: Tag) -> Option<Block> {
    Some(match tag {
        Tag::Paragraph => Block::Paragraph(inline(events, Some(TagEnd::Paragraph))),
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
    let language = match kind {
        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_owned(),
        CodeBlockKind::Indented => String::new(),
    };
    let mut text = String::new();
    for event in events.by_ref() {
        match event {
            Event::Text(part) => text.push_str(&part),
            Event::End(TagEnd::CodeBlock) => break,
            _ => {}
        }
    }
    Block::Code {
        language,
        text: text.trim_end_matches('\n').to_owned(),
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
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }
        ),
        Event::End(end) => matches!(
            end,
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link
        ),
        _ => false,
    }
}

fn inline(events: &mut Events, until: Option<TagEnd>) -> Inline {
    let mut inline = Inline::default();
    let mut open: Vec<(usize, Mark)> = Vec::new();
    while let Some(event) = events.next_if(|event| until.map_or_else(|| is_inline(event), |_| true))
    {
        let start = inline.text.len();
        match event {
            Event::End(end) if Some(end) == until => break,
            Event::Start(tag) => open.extend(Mark::opened(tag).map(|mark| (start, mark))),
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                inline
                    .marks
                    .extend(open.pop().map(|(from, mark)| (from..start, mark)));
            }
            Event::Code(code) => {
                inline.text.push_str(&code);
                inline.marks.push((start..inline.text.len(), Mark::Code));
            }
            event => inline.text.push_str(plain(&event)),
        }
    }
    let end = inline.text.len();
    inline
        .marks
        .extend(open.into_iter().map(|(from, mark)| (from..end, mark)));
    inline
}

pub(crate) fn without_backticks(text: &str) -> SharedString {
    text.replace('`', "").into()
}

pub(crate) fn render(text: &str, at: (usize, usize), scope: &Scope) -> Div {
    let doc = scope.kept.reply(at, text);
    let blocks = (0..doc.len()).map(|index| doc.draw(index, at, scope));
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
            Block::Code { language, text } => {
                theme::on_card(|| code(language, text, place, &page).into_any_element())
            }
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
        Block::Heading(level, inline) => {
            let bump = [(HeadingLevel::H1, 3.5), (HeadingLevel::H2, 2.)]
                .into_iter()
                .find_map(|(kind, bump)| (kind == *level).then_some(bump))
                .unwrap_or(0.5);
            div()
                .pt(px(4.))
                .child(paragraph(
                    inline,
                    (text_id, id),
                    scope.text_size + bump,
                    FontWeight::SEMIBOLD,
                    page,
                ))
                .into_any_element()
        }
        Block::Code { language, text } => {
            theme::on_card(|| code(language, text, (text_id, id), page).into_any_element())
        }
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
            div()
                .flex()
                .gap(px(6.))
                .child(
                    div()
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
    let styled = StyledText::new(words.text.clone()).with_runs(runs);
    let line_height = text_size * LINE_HEIGHT / TEXT_SIZE;
    let text = div()
        .relative()
        .text_size(px(text_size))
        .line_height(px(line_height))
        .text_color(theme::text())
        .children(scope.selection.map(|selection| {
            selection.behind(text_id, words.text.clone(), styled.layout().clone())
        }));
    let links = words.links.clone();
    if links.is_empty() {
        return text.child(styled).into_any_element();
    }
    let layout = styled.layout().clone();
    let icons = file_icons(&links, layout.clone(), text_size, line_height);
    let hand = hand_over_links(links.clone(), layout.clone());
    let explained = links.clone();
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
                Some(hint(target.explained())(window, cx))
            }),
        )
        .child(hand)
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
            Self::File(FileLink {
                path,
                line: Some(line),
            }) => format!("{path}, line {line}").into(),
            Self::File(FileLink { path, line: None }) => path.clone(),
        }
    }
}

fn file_icons(
    links: &[(Range<usize>, Target)],
    layout: TextLayout,
    text_size: f32,
    line_height: f32,
) -> impl IntoElement + use<> {
    let icons: Vec<(usize, FileIcon)> = links
        .iter()
        .filter_map(|(range, target)| match target {
            Target::File(link) => Some((range.start, FileIcon::file(&link.path))),
            Target::Web(_) => None,
        })
        .collect();
    let side = text_size * ICON_TO_TEXT;
    let gap = text_size * ICON_GAP_TO_TEXT;
    canvas(
        move |_, window, cx| {
            icons
                .into_iter()
                .filter_map(|(link_start, icon)| {
                    let beside = layout.position_for_index(link_start)?;
                    let corner = beside + point(px(-side - gap), px((line_height - side) / 2.));
                    let mut icon = icon.render(side).into_any_element();
                    icon.prepaint_as_root(corner, size(px(side), px(side)).into(), window, cx);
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
            run.background_color = Some(theme::ink(0.07).into());
            if code == InlineCode::Tinted {
                run.color = theme::blend(theme::text(), theme::accent(), 0.25).into();
            }
        }
        Mark::FileIconSpace => run.font = font(theme::MONO_FONT),
        Mark::File(_) => {
            run.font = font(theme::MONO_FONT);
            run.background_color = None;
            run.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(Hsla::from(theme::ink(0.3))),
                wavy: false,
            });
        }
        Mark::Link(_) => {
            run.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(Hsla::from(theme::text_muted())),
                wavy: false,
            });
        }
    }
}

fn code(
    language: &str,
    text: &str,
    (text_id, id): (TextId, String),
    page: &Page,
) -> impl IntoElement {
    let (id, scope) = (SharedString::from(id), page.scope);
    let style = scope.style;
    let copied = scope.copied == Some(&id);
    let act = scope.act.clone();
    let copy = Act::CopyText {
        key: id.clone(),
        text: text.to_owned().into(),
    };
    let kept = page.doc.code(text_id.block, language, text);
    let (texts, lines): (Vec<_>, Vec<_>) = kept
        .iter()
        .map(|line| {
            let words = style.painted(line);
            let drawn = (line.text.clone(), words.layout().clone());
            let row = div()
                .h(px(style.line_height()))
                .whitespace_nowrap()
                .text_color(style.plain)
                .child(words);
            (drawn, row)
        })
        .unzip();
    let behind = scope
        .selection
        .map(|selection| selection.behind_lines(text_id, texts));
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::well(0.65))
        .overflow_hidden()
        .child(
            div()
                .h(px(32.))
                .pl(px(12.))
                .pr(px(4.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::ink(0.05))
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .child(div().flex_1().child(if language.is_empty() {
                    "code".to_owned()
                } else {
                    language.to_owned()
                }))
                .child(
                    div()
                        .id(id.clone())
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                        .on_click(move |_, window, cx| act(0, copy.clone(), window, cx))
                        .child(
                            if copied { Icon::CHECK } else { Icon::COPY }
                                .render(12., theme::text_muted()),
                        )
                        .child(if copied { "Copied" } else { "Copy" }),
                ),
        )
        .child(
            div().relative().children(behind).child(
                div()
                    .id(SharedString::from(format!("{id}-body")))
                    .overflow_x_scroll()
                    .px(px(14.))
                    .py(px(10.))
                    .font_family(style.font.clone())
                    .text_size(px(style.size))
                    .line_height(px(style.line_height()))
                    .flex()
                    .flex_col()
                    .items_start()
                    .children(lines),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;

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
                    language: "rust".to_owned(),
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
        let text: Hsla = theme::text().into();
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
                language: "rust".to_owned(),
                text: "fn main() {".to_owned()
            }
        );
        let Block::Paragraph(inline) = &parse("This is **bold so far")[0] else {
            panic!("a paragraph");
        };
        assert_eq!(inline.text, "This is **bold so far");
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
