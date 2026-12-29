use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_base::input::TextareaState;

use super::{
    ChatFile, Doing, GitTab, Reading, Said, Showing, Tick,
    comments::Comment,
    is_feature_branch,
    open_change::{OpenChange, Undo},
    unfinished_comment::UnfinishedComment,
};
use crate::{
    assets::Icon,
    code::Columns,
    diff::{self, Diff, Inline, Review, Shape},
    empty_state::{notice, notice_button},
    file_icon::FileIcon,
    git::{Scope, Snapshot},
    text_box::TextBox,
    theme,
    ui::{self, hint, list_row, name, note, primary_button, text_button},
};

const BAR: f32 = 36.;
const LIST_NARROWEST: f32 = 150.;
const LIST_WIDEST: f32 = 230.;
const LIST_SHARE: f32 = 0.32;
const NARROW: f32 = 460.;
const NARROW_SIDE_BY_SIDE: f32 = 760.;
const COMMENT_BOX_HEIGHT: f32 = 104.;
const COMMENT_LINE_HEIGHT: f32 = 34.;
const COMMENT_WIDTH: f32 = 440.;
const ROOM_FOR_SCROLLBAR_AND_NUMBERS: f32 = 130.;

type OnReview<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Size {
    pub(super) width: f32,
}

impl Size {
    fn is_narrow(self) -> bool {
        self.width < NARROW
    }

    fn list_width(self) -> f32 {
        (self.width * LIST_SHARE).clamp(LIST_NARROWEST, LIST_WIDEST)
    }

    fn is_list_on_top(self, shape: Shape) -> bool {
        match shape {
            Shape::Unified => self.is_narrow(),
            Shape::SideBySide => self.width < NARROW_SIDE_BY_SIDE,
        }
    }

    fn comment_width(self, shape: Shape) -> f32 {
        let code = if self.is_list_on_top(shape) {
            self.width
        } else {
            self.width - self.list_width()
        };
        let column = match shape {
            Shape::Unified => code,
            Shape::SideBySide => code / 2.,
        };
        (column - ROOM_FOR_SCROLLBAR_AND_NUMBERS).clamp(180., COMMENT_WIDTH)
    }
}

impl Render for GitTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.top_bar(cx))
            .child(self.middle(cx))
            .children(self.bottom(cx))
    }
}

impl GitTab {
    fn fitting_shape(&self) -> Shape {
        if self.size.is_narrow() {
            Shape::Unified
        } else {
            self.shape
        }
    }

    fn top_bar(&self, cx: &Context<Self>) -> Div {
        let scope = |showing: Showing, label: &'static str, explained: &'static str| {
            segment(label, showing == self.showing)
                .children(
                    self.files_in(showing)
                        .filter(|files| *files > 0)
                        .map(file_count),
                )
                .tooltip(hint(explained))
                .on_click(cx.listener(move |tab, _, _, cx| tab.show(showing, cx)))
        };
        let shape = |shape: Shape, label: &'static str, explained: &'static str| {
            segment(label, shape == self.shape)
                .tooltip(hint(explained))
                .on_click(cx.listener(move |tab, _, _, cx| {
                    tab.shape = shape;
                    cx.notify();
                }))
        };
        div()
            .h(px(BAR))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .overflow_hidden()
            .border_b_1()
            .border_color(theme::divider())
            .child(scope(
                Showing::ThisChat,
                "This chat",
                "Only what this chat changed",
            ))
            .child(scope(
                Showing::Repo(Scope::Uncommitted),
                "Uncommitted",
                "Changes that are not saved in a commit yet",
            ))
            .child(scope(
                Showing::Repo(Scope::Branch),
                "Branch",
                "Everything that changed since this branch began",
            ))
            .child(div().flex_1())
            .when(!self.size.is_narrow(), |bar| {
                bar.child(shape(
                    Shape::Unified,
                    "Unified",
                    "Old and new lines in one column",
                ))
                .child(shape(
                    Shape::SideBySide,
                    "Side by side",
                    "Old lines on the left, new lines on the right",
                ))
            })
            .child(
                ui::icon_button("reread", 24., 6.)
                    .tooltip(hint("Look for changes again"))
                    .on_click(cx.listener(|tab, _, _, cx| tab.refresh(cx)))
                    .child(Icon::RETRY.render(13., theme::text_muted())),
            )
    }

    fn middle(&self, cx: &Context<Self>) -> AnyElement {
        if let Some(instead) = self.instead_of_files(cx) {
            return filling(instead);
        }
        let list = self.list(cx);
        let border = theme::divider();
        let is_list_on_top = self.size.is_list_on_top(self.fitting_shape());
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .map(|middle| {
                let list_side = div().flex().flex_none().flex_col().border_color(border);
                if is_list_on_top {
                    middle.flex_col().child(
                        list_side
                            .max_h(gpui::relative(0.35))
                            .border_b_1()
                            .child(list),
                    )
                } else {
                    middle.child(
                        list_side
                            .w(px(self.size.list_width()))
                            .border_r_1()
                            .child(list),
                    )
                }
            })
            .children(self.project.open.as_ref().map(|open| self.change(open, cx)))
            .into_any_element()
    }

    fn files_in(&self, showing: Showing) -> Option<usize> {
        match showing {
            Showing::ThisChat => self.chat.files().map(<[ChatFile]>::len),
            Showing::Repo(Scope::Uncommitted) => {
                self.snapshot().map(|snapshot| snapshot.status.files.len())
            }
            Showing::Repo(Scope::Branch) => None,
        }
    }

    fn instead_of_files(&self, cx: &Context<Self>) -> Option<Div> {
        match (&self.project.read, self.showing) {
            (Reading::Failed(_), _) if self.project.folder.as_os_str().is_empty() => Some(notice(
                "No project in this thread",
                "Start a thread in a project to see the files the agent changes.",
            )),
            (Reading::Failed(why), _) => Some(notice("Can't show changes", why.clone())),
            (_, Showing::ThisChat) => self.instead_of_chat_files(cx),
            (Reading::Loading, Showing::Repo(_)) => Some(note("Reading the changes…")),
            (Reading::Read(snapshot), Showing::Repo(scope)) => {
                let (title, detail) = nothing_changed(scope, snapshot);
                snapshot.diffs.is_empty().then(|| notice(title, detail))
            }
        }
    }

    fn instead_of_chat_files(&self, cx: &Context<Self>) -> Option<Div> {
        match &self.chat.read {
            Reading::Loading => Some(note("Reading the changes…")),
            Reading::Failed(why) => Some(
                notice("Can't tell what this chat changed", why.clone())
                    .children(self.see_uncommitted("", cx)),
            ),
            Reading::Read(files) => files.is_empty().then(|| {
                notice(
                    "No changes in this chat yet",
                    "Files the agent edits here show up line by line.",
                )
                .debug_selector(|| "no-chat-changes".to_owned())
                .children(self.see_uncommitted("pre-existing ", cx))
            }),
        }
    }

    fn see_uncommitted(&self, kind: &str, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let files = &self.snapshot()?.status.files;
        let noun = match files.len() {
            0 => return None,
            1 => "file",
            _ => "files",
        };
        let added: u32 = files.iter().map(|file| file.added).sum();
        let lines = if added > 0 {
            format!(" (+{added})")
        } else {
            String::new()
        };
        let label = format!("See {} {kind}uncommitted {noun}{lines}", files.len());
        let tab = cx.weak_entity();
        let see = Rc::new(move |_: &mut Window, cx: &mut App| {
            tab.update(cx, |tab, cx| {
                tab.show(Showing::Repo(Scope::Uncommitted), cx);
            })
            .ok();
        });
        Some(
            notice_button("see-uncommitted", label, see)
                .debug_selector(|| "see-uncommitted".to_owned()),
        )
    }

    fn list(&self, cx: &Context<Self>) -> Stateful<Div> {
        let diffs = self.diffs().unwrap_or_default();
        let mut list = div()
            .id("changes")
            .flex_1()
            .min_h_0()
            .p(px(6.))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .children(
                diffs
                    .into_iter()
                    .enumerate()
                    .map(|(index, diff)| self.file_row(index, diff, cx)),
            );
        list.style().restrict_scroll_to_axis = Some(true);
        list
    }

    fn file_row(&self, index: usize, diff: &Diff, cx: &Context<Self>) -> Stateful<Div> {
        let path = diff.path.to_string();
        let file_name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let selected = self.open_path() == Some(path.as_str());
        let in_chat = match self.showing {
            Showing::ThisChat => self.chat.file(&path),
            Showing::Repo(_) => None,
        };
        let counts = in_chat.map_or_else(
            || diff::counts(diff),
            |file| diff::line_counts(file.added, file.removed),
        );
        let explained = in_chat.map_or_else(|| path.clone(), ChatFile::explained);
        list_row(("changed", index), selected)
            .debug_selector(move || format!("changed-{index}"))
            .pl(px(8.))
            .pr(px(8.))
            .tooltip(hint(explained))
            .children(self.tick_box(index, &path, cx))
            .children(in_chat.map(status_badge))
            .child(FileIcon::file(&file_name).render(14.))
            .child(name(file_name.into()))
            .child(
                counts
                    .debug_selector(|| "changed-counts".to_owned())
                    .gap(px(4.))
                    .text_size(px(10.5)),
            )
            .on_click(cx.listener(move |tab, _, _, cx| tab.open(&path, cx)))
    }

    fn tick_box(&self, index: usize, path: &str, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if self.showing != Showing::Repo(Scope::Uncommitted) {
            return None;
        }
        let mut files = self.snapshot()?.status.files.iter();
        let ticked = files.any(|file| file.path == path && self.ticked(file));
        let other = if ticked {
            Tick::LeftOut
        } else {
            Tick::Included
        };
        let path = path.to_owned();
        Some(
            checkbox(("tick", index), ticked).on_click(cx.listener(move |tab, _, _, cx| {
                cx.stop_propagation();
                tab.set_tick(path.clone(), other, cx);
            })),
        )
    }

    fn change(&self, open: &OpenChange, cx: &Context<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.change_header(open))
            .child(self.scroll.over(self.code(open, cx)))
    }

    fn change_header(&self, open: &OpenChange) -> Div {
        div()
            .h(px(BAR))
            .flex_none()
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .child(ui::file_path(&open.diff.path))
            .child(div().flex_1())
            .when(!self.size.is_narrow(), |header| {
                header.child(self.open_in.clone())
            })
    }

    fn code(&self, open: &OpenChange, cx: &Context<Self>) -> Stateful<Div> {
        let shown = open.shown();
        if shown.hunks.is_empty() {
            let why = if self.chat.file(&shown.path).is_some_and(ChatFile::is_cut) {
                "This chat changed too many lines to show them all."
            } else {
                "This file was renamed, or it is a picture or another file that isn't text."
            };
            return div()
                .id("no-lines")
                .flex_1()
                .child(notice("Nothing to read here", why));
        }
        let picked = self.unfinished_comment().map(UnfinishedComment::lines);
        let picker = cx.weak_entity();
        let mut under = |line: u32| self.under_line(open, line, cx);
        let review = Review {
            picked,
            pick: Rc::new(move |line, extend, window, cx| {
                picker
                    .update(cx, |tab, cx| tab.pick(line, extend, window, cx))
                    .ok();
            }),
            undo: (open.undo == Undo::Offered)
                .then(|| Self::act(cx, |tab, hunk, cx| tab.undo_change(hunk, cx))),
            show_more: Self::act(cx, |tab, gap, cx| {
                if let Some(open) = tab.project.open.as_mut() {
                    open.show_more(gap);
                }
                cx.notify();
            }),
            file_length: open.file_length(),
            under: &mut under,
        };
        match self.fitting_shape() {
            Shape::Unified => {
                diff::unified(&shown, &self.style, review).scrolling(&self.scroll.handle)
            }
            Shape::SideBySide => {
                let sides = diff::side_by_side(&shown, &self.style, review);
                Columns::beside(sides.old, sides.new, &self.scroll.handle)
            }
        }
    }

    fn act<A: 'static>(
        cx: &Context<Self>,
        run: impl Fn(&mut Self, A, &mut Context<Self>) + 'static,
    ) -> OnReview<A> {
        let tab = cx.weak_entity();
        Rc::new(move |argument, _, cx| {
            tab.update(cx, |tab, cx| run(tab, argument, cx)).ok();
        })
    }

    fn under_line(&self, open: &OpenChange, line: u32, cx: &Context<Self>) -> Vec<Inline> {
        let mut inlines: Vec<Inline> = self
            .comments
            .in_folder(&self.project.folder)
            .enumerate()
            .filter(|(_, comment)| comment.path == open.diff.path && comment.lines.1 == line)
            .map(|(index, comment)| self.written(index, comment, cx))
            .collect();
        if let Some(comment) = self.unfinished_comment()
            && comment.lines().1 == line
        {
            inlines.push(self.comment_box(&comment.text, comment.lines(), cx));
        }
        inlines
    }

    fn written(&self, index: usize, comment: &Comment, cx: &Context<Self>) -> Inline {
        let removed = comment.clone();
        let content = inline_card(self.size.comment_width(self.fitting_shape()))
            .id(("comment", index))
            .debug_selector(move || format!("comment-{index}"))
            .h(px(COMMENT_LINE_HEIGHT - 6.))
            .pl(px(10.))
            .pr(px(4.))
            .flex()
            .items_center()
            .gap(px(8.))
            .tooltip(hint(comment.text.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(comment.text.clone()),
            )
            .child(
                ui::icon_button(("remove-comment", index), 20., 5.)
                    .on_click(cx.listener(move |tab, _, _, cx| {
                        tab.comments.remove(&tab.project.folder, &removed);
                        cx.notify();
                    }))
                    .child(Icon::X.render(11., theme::text_muted())),
            )
            .into_any_element();
        Inline {
            height: COMMENT_LINE_HEIGHT,
            content,
        }
    }

    fn comment_box(
        &self,
        text: &Entity<TextareaState>,
        (first, last): (u32, u32),
        cx: &Context<Self>,
    ) -> Inline {
        let lines: SharedString = if first == last {
            format!("Line {first}").into()
        } else {
            format!("Lines {first} to {last}").into()
        };
        let content = inline_card(self.size.comment_width(self.fitting_shape()))
            .debug_selector(|| "comment-box".to_owned())
            .h(px(COMMENT_BOX_HEIGHT - 8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .px(px(10.))
                    .pt(px(8.))
                    .child(TextBox::new(text)),
            )
            .child(
                div()
                    .flex_none()
                    .p(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .pl(px(6.))
                            .text_size(px(11.5))
                            .text_color(theme::text_faint())
                            .child(lines),
                    )
                    .child(
                        text_button("attach-lines", "Add to chat")
                            .tooltip(hint("Put these lines in your next message"))
                            .on_click(cx.listener(|tab, _, _, cx| tab.attach_lines(cx))),
                    )
                    .child(
                        text_button("add-comment", "Comment")
                            .debug_selector(|| "add-comment".to_owned())
                            .text_color(theme::text())
                            .on_click(cx.listener(|tab, _, _, cx| tab.add_comment(cx))),
                    ),
            )
            .into_any_element();
        Inline {
            height: COMMENT_BOX_HEIGHT,
            content,
        }
    }

    fn bottom(&self, cx: &Context<Self>) -> Option<Div> {
        let Reading::Read(snapshot) = &self.project.read else {
            return None;
        };
        let rows: Vec<AnyElement> = [
            self.comments_row(cx),
            self.commit_row(snapshot, cx),
            self.newer_online(snapshot),
            self.project
                .unfinished
                .commit
                .activity
                .said()
                .map(|said| said_line(said, cx)),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!rows.is_empty()).then(|| {
            div()
                .flex_none()
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .border_t_1()
                .border_color(theme::divider())
                .children(rows)
        })
    }

    fn comments_row(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let count = self.comments.in_folder(&self.project.folder).count();
        let counted: SharedString = match count {
            0 => return None,
            1 => "1 comment waiting".into(),
            count => format!("{count} comments waiting").into(),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.5))
                .child(
                    div()
                        .debug_selector(|| "comments-waiting".to_owned())
                        .flex_1()
                        .pl(px(6.))
                        .text_color(theme::text_soft())
                        .child(counted),
                )
                .child(
                    primary_button("send-comments", "Send to agent")
                        .debug_selector(|| "send-comments".to_owned())
                        .on_click(cx.listener(|tab, _, _, cx| tab.send_comments(cx))),
                )
                .into_any_element(),
        )
    }

    fn commit_row(&self, snapshot: &Snapshot, cx: &Context<Self>) -> Option<AnyElement> {
        let commits =
            self.showing == Showing::Repo(Scope::Uncommitted) && !snapshot.status.files.is_empty();
        let branch = &snapshot.status.branch;
        let pushes =
            !commits && (branch.ahead > 0 || branch.upstream.is_none()) && snapshot.has_commits();
        let pulls = is_feature_branch(branch, snapshot.base());
        let ticked = self.ticked_files(snapshot).count();
        let button = |doing: Doing, label: SharedString, explained: &'static str| {
            self.action_button(doing, label)
                .tooltip(hint(explained))
                .on_click(cx.listener(move |tab, _, window, cx| tab.run(doing, window, cx)))
        };
        if !(commits || pushes || pulls) {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(2.))
                .when(commits, |row| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(8.))
                            .bg(theme::on_glass())
                            .text_size(px(12.5))
                            .child(TextBox::new(&self.project.unfinished.commit.message)),
                    )
                    .child(div().w(px(4.)))
                    .child(button(
                        Doing::Commit,
                        format!("Commit {ticked}").into(),
                        "Save the ticked files on this branch",
                    ))
                    .child(button(
                        Doing::CommitAndPush,
                        "Commit and push".into(),
                        "Save the ticked files and send them online",
                    ))
                })
                .when(pushes, |row| {
                    row.child(button(
                        Doing::Push,
                        "Push".into(),
                        "Send this branch's commits online",
                    ))
                })
                .when(pulls, |row| {
                    row.child(button(
                        Doing::CreatePr,
                        "Create PR".into(),
                        "Open a pull request for this branch",
                    ))
                })
                .into_any_element(),
        )
    }

    fn action_button(&self, doing: Doing, label: SharedString) -> Stateful<Div> {
        let running = self.project.unfinished.commit.activity.running();
        let label = if running == Some(doing) {
            "Working…".into()
        } else {
            label
        };
        let button = match doing {
            Doing::Commit => primary_button(doing.id(), label),
            Doing::CommitAndPush | Doing::Push | Doing::CreatePr => {
                text_button(doing.id(), label).px(px(8.))
            }
        };
        button.when(running.is_some_and(|other| other != doing), |button| {
            button.opacity(0.5)
        })
    }

    fn newer_online(&self, snapshot: &Snapshot) -> Option<AnyElement> {
        let text = match snapshot.status.branch.behind {
            0 => return None,
            1 => "The online copy of this branch has 1 newer commit.".to_owned(),
            count => format!("The online copy of this branch has {count} newer commits."),
        };
        Some(message(text.into(), theme::text_muted()))
    }
}

fn nothing_changed(scope: Scope, snapshot: &Snapshot) -> (&'static str, SharedString) {
    match (scope, snapshot.base()) {
        (Scope::Uncommitted, _) => (
            "No uncommitted changes",
            "Everything in this project is saved in a commit.".into(),
        ),
        (Scope::Branch, Some(base)) => (
            "Nothing changed on this branch",
            format!("It is the same as {base}.").into(),
        ),
        (Scope::Branch, None) => (
            "Nothing to compare with",
            "This project has no main branch yet.".into(),
        ),
    }
}

fn file_count(files: usize) -> Div {
    div()
        .font_family(theme::MONO_FONT)
        .text_size(px(10.5))
        .text_color(theme::text_faint())
        .child(files.to_string())
}

pub(crate) fn status_badge(file: &ChatFile) -> Div {
    let (letter, color) = file.badge();
    div()
        .w(px(9.))
        .flex_none()
        .font_family(theme::MONO_FONT)
        .text_size(px(11.))
        .text_color(color)
        .child(letter)
}

fn filling(content: impl IntoElement) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(content)
        .into_any_element()
}

fn inline_card(width: f32) -> Div {
    div()
        .w(px(width))
        .mt(px(3.))
        .ml(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::floating())
        .font_family(theme::UI_FONT)
        .text_size(px(12.5))
        .text_color(theme::text())
        .overflow_hidden()
        .cursor_default()
}

fn segment(label: &'static str, chosen: bool) -> Stateful<Div> {
    div()
        .id(label)
        .debug_selector(move || label.to_owned())
        .h(px(24.))
        .gap(px(5.))
        .px(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(6.))
        .text_size(px(12.))
        .cursor_pointer()
        .map(|option| {
            if chosen {
                option.bg(theme::hover()).text_color(theme::text())
            } else {
                option
                    .text_color(theme::text_muted())
                    .hover(|style| style.text_color(theme::text()))
            }
        })
        .child(label)
}

fn said_line(said: &Said, cx: &Context<GitTab>) -> AnyElement {
    match said {
        Said::Done(text) => message(text.clone(), theme::text_muted()),
        Said::CommittedButNotPushed(why) => message(
            format!("Committed. Push failed: {why}").into(),
            theme::coral(),
        ),
        Said::Failed(text) => message(text.clone(), theme::coral()),
        Said::Opened(address) => {
            let open = address.clone();
            div()
                .id("opened-pull")
                .px(px(6.))
                .text_size(px(12.))
                .text_color(theme::accent())
                .cursor_pointer()
                .hover(|style| style.underline())
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&open)))
                .child(format!("Opened {address}"))
                .into_any_element()
        }
    }
}

fn message(text: SharedString, color: gpui::Rgba) -> AnyElement {
    div()
        .px(px(6.))
        .text_size(px(12.))
        .text_color(color)
        .child(text)
        .into_any_element()
}

fn checkbox(id: (&'static str, usize), ticked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.25))
        .when(ticked, |box_| {
            box_.bg(theme::with_alpha(theme::accent(), 0.5))
                .child(Icon::CHECK.render(10., theme::text()))
        })
}
