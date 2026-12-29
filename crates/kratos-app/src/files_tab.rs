use std::{fs, path::Path, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Div, Entity, HighlightStyle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    StyledText, Window, div, px, rgba,
};

use crate::{
    agent::OpenFile,
    attached,
    code::{CodeStyle, Columns},
    diff::{self, Diff, PickLine},
    empty_state::{notice, notice_button},
    file_icon::FileIcon,
    file_link::{FileLink, LineRange},
    file_search::Results,
    language::{Carry, Language},
    motion::Glide,
    open_in::OpenIn,
    project_search::{ProjectSearch, SearchState},
    side_panel::FileKeep,
    theme,
    tree::{Row, RowKind},
    ui::{self, WindowAction, hint, list_row, name, note, text_button},
};

const BAR: f32 = 36.;
const LIST_NARROWEST: f32 = 150.;
const LIST_WIDEST: f32 = 240.;
const LIST_SHARE: f32 = 0.32;
const NARROW: f32 = 460.;
const FOUND: u32 = 0xFFD86B40;
const FOUND_LINE: u32 = 0xFFD86B1A;
const MOST_LINES: usize = 3000;
const MOST_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unreadable {
    pub(crate) title: &'static str,
    pub(crate) detail: SharedString,
}

pub(crate) struct FileView {
    pub(crate) path: SharedString,
    lines: Result<Vec<SharedString>, Unreadable>,
    marks: Marks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marks {
    Nothing,
    Found(LineRange),
    Picked(u32, u32),
}

fn snippet_range(lines: &[SharedString], snippet: &str) -> Option<LineRange> {
    let wanted: Vec<_> = snippet
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let first = *wanted.first()?;
    let mut source = lines
        .iter()
        .enumerate()
        .map(|(i, line)| (i as u32 + 1, line.trim()))
        .filter(|(_, line)| !line.is_empty());
    while let Some((start, _)) = source.find(|(_, line)| *line == first) {
        let mut rest = source.clone();
        let mut end = start;
        if wanted[1..].iter().all(|expected| {
            rest.next().is_some_and(|(number, line)| {
                end = number;
                line == *expected
            })
        }) {
            return Some(LineRange { start, end });
        }
    }
    None
}

impl FileView {
    pub(crate) fn open(link: FileLink, snippet: Option<&str>, project: &Path) -> Self {
        let path = link.path;
        let lines = read(&project.join(path.as_ref()), &path);
        let found = snippet
            .and_then(|text| snippet_range(lines.as_ref().ok()?, text))
            .or(link.lines);
        Self {
            path,
            lines,
            marks: found.map_or(Marks::Nothing, Marks::Found),
        }
    }

    pub(crate) fn pick(&mut self, line: u32, extend: bool) {
        self.marks = match (self.marks, extend) {
            (Marks::Picked(from, _), true) => Marks::Picked(from, line),
            (picked, false) if picked == Marks::Picked(line, line) => Marks::Nothing,
            _ => Marks::Picked(line, line),
        };
    }

    fn picked(&self) -> Option<(u32, u32)> {
        match self.marks {
            Marks::Picked(from, to) => Some((from.min(to), from.max(to))),
            Marks::Nothing | Marks::Found(_) => None,
        }
    }

    pub(crate) fn take_picked(&mut self) -> Option<SharedString> {
        let (first, last) = self.picked()?;
        self.marks = Marks::Nothing;
        Some(attached::lines(&self.path, first, last))
    }

    pub(crate) fn line(&self) -> u32 {
        match self.marks {
            Marks::Found(lines) => lines.start,
            Marks::Nothing | Marks::Picked(..) => 1,
        }
    }
}

type OpenDocument = Rc<dyn Fn(FileLink, FileKeep, &mut Window, &mut App)>;

pub(crate) struct Actions {
    pub(crate) open: OpenDocument,
    pub(crate) folder: OpenFile,
    pub(crate) pick: PickLine,
    pub(crate) add_to_chat: WindowAction,
    pub(crate) choose_folder: WindowAction,
}

impl Actions {
    fn open_file(
        &self,
        path: SharedString,
        line: Option<u32>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let open = self.open.clone();
        let link = FileLink {
            path,
            lines: line.map(Into::into),
        };
        move |event, window, cx| {
            let kept = if matches!(event, ClickEvent::Mouse(mouse) if mouse.down.click_count == 2) {
                FileKeep::Kept
            } else {
                FileKeep::Preview
            };
            open(link.clone(), kept, window, cx);
        }
    }
}

pub(crate) struct Document {
    pub(crate) view: FileView,
    scroll: Glide,
    open_in: Entity<OpenIn>,
}

impl Document {
    pub(crate) fn open(
        link: FileLink,
        snippet: Option<&str>,
        folder: &Path,
        style: &CodeStyle,
        cx: &mut App,
    ) -> Self {
        let view = FileView::open(link, snippet, folder);
        let scroll = Glide::new();
        scroll.jump_to(view.line().saturating_sub(6) as f32 * style.line_height());
        let open_in = cx.new(|_| {
            let mut target = OpenIn::new();
            target.aim(folder.join(view.path.as_ref()), view.line());
            target
        });
        Self {
            view,
            scroll,
            open_in,
        }
    }
}

pub(crate) struct Contents<'a> {
    pub(crate) document: Option<&'a Document>,
    pub(crate) rows: Vec<Row>,
    pub(crate) change_to: &'a dyn Fn(&str) -> Option<&'a Diff>,
    pub(crate) search: &'a ProjectSearch,
    pub(crate) width: f32,
    pub(crate) room_below: f32,
}

pub(crate) fn files_tab(contents: &Contents, style: &CodeStyle, actions: &Actions) -> Div {
    let list = files(
        contents,
        contents.document.map(|doc| doc.view.path.clone()),
        actions,
    );
    if contents.document.is_none() && contents.rows.is_empty() {
        return div().size_full().min_h_0().flex().flex_col().child(list);
    }
    let is_narrow = contents.width < NARROW;
    let list_side = div()
        .flex()
        .flex_none()
        .flex_col()
        .border_color(theme::divider());
    div()
        .size_full()
        .min_h_0()
        .flex()
        .map(|tab| {
            if is_narrow {
                tab.flex_col()
                    .child(list_side.h(gpui::relative(0.4)).border_b_1().child(list))
            } else {
                let width = (contents.width * LIST_SHARE).clamp(LIST_NARROWEST, LIST_WIDEST);
                tab.child(list_side.w(px(width)).border_r_1().child(list))
            }
        })
        .child(reader(contents, style, actions))
}

pub(crate) fn reader(contents: &Contents, style: &CodeStyle, actions: &Actions) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .map(|side| match contents.document {
            Some(doc) => side.child(header(doc, contents, actions)).child(body(
                &doc.view,
                style,
                (&doc.scroll, contents.room_below),
                actions,
            )),
            None => side.child(notice(
                "No file open",
                "Pick a file from the list, or search for one, to read it here.",
            )),
        })
}

fn header(doc: &Document, contents: &Contents, actions: &Actions) -> Div {
    let view = &doc.view;
    let add = actions.add_to_chat.clone();
    let is_listed = contents.rows.iter().any(|row| row.path == view.path);
    div()
        .h(px(BAR))
        .flex_none()
        .pl(px(12.))
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .child(ui::file_path(&view.path))
        .children(
            (contents.change_to)(&view.path)
                .filter(|_| !is_listed)
                .map(|diff| {
                    diff::counts(diff)
                        .debug_selector(|| "open-file-counts".to_owned())
                        .text_size(px(11.))
                }),
        )
        .child(div().flex_1())
        .children(view.picked().map(|(first, last)| {
            let lines = if first == last {
                format!("line {first}")
            } else {
                format!("lines {first} to {last}")
            };
            text_button("add-lines-to-chat", "Add to chat")
                .debug_selector(|| "add-lines-to-chat".to_owned())
                .text_color(theme::text())
                .tooltip(hint(format!("Put {lines} in your next message")))
                .on_click(move |_, window, cx| add(window, cx))
        }))
        .when(contents.width >= NARROW, |header| {
            header.child(doc.open_in.clone())
        })
}

fn files(contents: &Contents, selected: Option<SharedString>, actions: &Actions) -> Div {
    let mut list = div()
        .id("files")
        .flex_1()
        .min_h_0()
        .px(px(6.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .map(|list| match contents.search.state() {
            SearchState::Idle if contents.rows.is_empty() => list.child(
                notice(
                    "No files to show",
                    "The project folder is empty or missing. Pick the folder you want to work in.",
                )
                .child(notice_button(
                    "choose-folder",
                    "Choose a folder",
                    actions.choose_folder.clone(),
                )),
            ),
            SearchState::Idle => list.children(tree(contents, selected, actions)),
            SearchState::Searching { .. } => list.child(note("Searching…")),
            SearchState::Found(results) => list.children(found(results, actions)),
        });
    list.style().restrict_scroll_to_axis = Some(true);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(44.))
                .flex_none()
                .px(px(10.))
                .flex()
                .items_center()
                .child(ui::search_box(contents.search.input()).w_full()),
        )
        .child(list)
}

fn tree(contents: &Contents, selected: Option<SharedString>, actions: &Actions) -> Vec<AnyElement> {
    contents
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let change = (contents.change_to)(&row.path);
            let is_selected = selected.as_ref() == Some(&row.path);
            let path = row.path.clone();
            let button =
                list_row(("file", index), is_selected).pl(px(10. + row.depth as f32 * 14.));
            let (button, icon) = match row.kind {
                RowKind::Folder { open } => {
                    let folder = actions.folder.clone();
                    (
                        button.on_click(move |_, window, cx| folder(path.clone(), window, cx)),
                        FileIcon::folder(&row.name, open),
                    )
                }
                RowKind::File => (
                    button.on_click(actions.open_file(path, None)),
                    FileIcon::file(&row.name),
                ),
            };
            button
                .child(icon.render(15.))
                .child(
                    name(row.name.clone())
                        .when(change.is_some(), |name| name.text_color(theme::text())),
                )
                .children(change.map(|diff| diff::counts(diff).text_size(px(11.))))
                .into_any_element()
        })
        .collect()
}

fn found(results: &Results, actions: &Actions) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    if results.files.is_empty() && results.lines.is_empty() {
        rows.push(
            notice(
                "No matches",
                "Search looks through file names and the lines inside files. Try fewer letters or another word.",
            )
            .into_any_element(),
        );
    }
    if !results.files.is_empty() {
        rows.push(note("Files").into_any_element());
    }
    for (index, path) in results.files.iter().enumerate() {
        let file = path.rsplit('/').next().unwrap_or(path).to_owned();
        rows.push(
            list_row(("found-file", index), false)
                .pl(px(10.))
                .on_click(actions.open_file(path.clone(), None))
                .child(FileIcon::file(&file).render(15.))
                .child(name(file.into()))
                .into_any_element(),
        );
    }
    if !results.lines.is_empty() {
        rows.push(note("In code").into_any_element());
    }
    let mut last_path: Option<&SharedString> = None;
    for (index, hit) in results.lines.iter().enumerate() {
        if last_path != Some(&hit.path) {
            last_path = Some(&hit.path);
            let file = hit.path.rsplit('/').next().unwrap_or(&hit.path).to_owned();
            rows.push(
                div()
                    .h(px(24.))
                    .mt(px(4.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.))
                    .text_color(theme::text_soft())
                    .child(FileIcon::file(&file).render(13.))
                    .child(name(hit.path.clone()))
                    .into_any_element(),
            );
        }
        let line = hit.line;
        rows.push(
            list_row(("found-line", index), false)
                .pl(px(14.))
                .on_click(actions.open_file(hit.path.clone(), Some(line)))
                .child(
                    div()
                        .w(px(28.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child(hit.line.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.5))
                        .child(StyledText::new(hit.text.clone()).with_highlights([(
                            hit.range.clone(),
                            HighlightStyle {
                                color: Some(theme::text().into()),
                                background_color: Some(rgba(FOUND).into()),
                                ..HighlightStyle::default()
                            },
                        )])),
                )
                .into_any_element(),
        );
    }
    rows
}

pub(crate) fn read(full: &Path, path: &str) -> Result<Vec<SharedString>, Unreadable> {
    let size = fs::metadata(full)
        .map_err(|error| unreadable(&error, path))?
        .len();
    if size > MOST_BYTES {
        return Err(Unreadable {
            title: "Too large to show",
            detail: format!(
                "{path} is {:.1} MB. Open it in your editor instead.",
                size as f64 / (1024. * 1024.)
            )
            .into(),
        });
    }
    let text = fs::read_to_string(full).map_err(|error| unreadable(&error, path))?;
    Ok(text
        .lines()
        .take(MOST_LINES)
        .map(|line| line.to_owned().into())
        .collect())
}

fn unreadable(error: &std::io::Error, path: &str) -> Unreadable {
    match error.kind() {
        std::io::ErrorKind::NotFound => Unreadable {
            title: "File not found",
            detail: format!("{path} was moved or deleted after the list was read.").into(),
        },
        std::io::ErrorKind::InvalidData => Unreadable {
            title: "Not a text file",
            detail: format!(
                "{path} isn't text, so it can't be shown here. Open it in your editor instead."
            )
            .into(),
        },
        _ => Unreadable {
            title: "Couldn't open this file",
            detail: format!("{path}: {error}").into(),
        },
    }
}

fn body(
    view: &FileView,
    style: &CodeStyle,
    (scroll, room_below): (&Glide, f32),
    actions: &Actions,
) -> AnyElement {
    match &view.lines {
        Ok(lines) => {
            let style = style.reading(Language::of_file(&view.path));
            let columns = code(lines, view.marks, &style, actions.pick.clone());
            scroll
                .over(columns.scrolling(&scroll.handle).pb(px(room_below)))
                .into_any_element()
        }
        Err(why) => notice(why.title, why.detail.clone()).into_any_element(),
    }
}

fn code(lines: &[SharedString], marks: Marks, style: &CodeStyle, pick: PickLine) -> Columns {
    let height = px(style.line_height());
    let mut carry = Carry::Nothing;
    lines
        .iter()
        .enumerate()
        .fold(Columns::new(style), |columns, (index, line)| {
            let number = index as u32 + 1;
            let wash = match marks {
                Marks::Picked(from, to) if (from.min(to)..=from.max(to)).contains(&number) => {
                    Some(theme::with_alpha(theme::accent(), 0.16))
                }
                Marks::Found(lines) if (lines.start..=lines.end).contains(&number) => {
                    Some(rgba(FOUND_LINE))
                }
                Marks::Nothing | Marks::Found(_) | Marks::Picked(..) => None,
            };
            let pick = pick.clone();
            columns.row(
                div()
                    .h(height)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when_some(wash, |gutter, wash| gutter.bg(wash))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        pick(number, event.modifiers.shift, window, cx);
                    })
                    .child(diff::line_number(Some(number), style)),
                div()
                    .h(height)
                    .flex()
                    .items_center()
                    .when_some(wash, |code, wash| code.bg(wash))
                    .pl(px(12.))
                    .pr(px(16.))
                    .text_color(style.plain)
                    .whitespace_nowrap()
                    .child(style.next_line(line, None, &mut carry)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_highlight_the_first_complete_match_or_use_the_link_range() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("a.rs"), "a\nx\n a  \n\n b\na\nb").unwrap();
        let link = FileLink {
            path: "a.rs".into(),
            lines: Some(LineRange { start: 1, end: 2 }),
        };
        let open = |text| FileView::open(link.clone(), text, project.path());
        let view = open(Some("  a\nb\n"));
        assert_eq!(view.line(), 3);
        assert_eq!(view.marks, Marks::Found(LineRange { start: 3, end: 5 }));
        for text in [Some("missing"), Some(" "), None] {
            assert_eq!(
                open(text).marks,
                Marks::Found(LineRange { start: 1, end: 2 })
            );
        }
    }

    #[test]
    fn picked_lines_become_one_reference_in_order_and_the_pick_clears() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("main.rs"), "a\nb\nc\nd\ne\n").unwrap();
        let mut view = FileView::open(
            FileLink {
                path: "main.rs".into(),
                lines: None,
            },
            None,
            project.path(),
        );
        view.pick(4, false);
        view.pick(2, true);
        assert_eq!(view.picked(), Some((2, 4)), "Shift+click above the pick");
        assert_eq!(view.take_picked(), Some("main.rs:2-4".into()));
        assert_eq!(view.picked(), None);
        view.pick(3, true);
        assert_eq!(
            view.take_picked(),
            Some("main.rs:3".into()),
            "Shift+click with no pick picks one line"
        );
    }

    #[test]
    fn a_file_that_cant_be_shown_says_why_and_what_to_do() {
        let folder = tempfile::tempdir().expect("temp folder");
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("big.log"), vec![b'a'; MOST_BYTES as usize + 1]).unwrap();
        std::fs::write(at("logo.png"), [0x89, b'P', b'N', b'G', 0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(
            at("main.rs"),
            "fn main() {}
",
        )
        .unwrap();
        let title = |name: &str| read(&at(name), name).map(|_| ()).map_err(|why| why.title);
        assert_eq!(title("big.log"), Err("Too large to show"));
        assert_eq!(title("logo.png"), Err("Not a text file"));
        assert_eq!(title("gone.rs"), Err("File not found"));
        assert_eq!(
            read(&at("main.rs"), "main.rs"),
            Ok(vec!["fn main() {}".into()])
        );
    }
}
