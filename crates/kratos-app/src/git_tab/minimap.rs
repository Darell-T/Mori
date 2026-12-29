use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _, Rgba,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Task,
    canvas, div, fill, point, px, relative, size,
};

use super::{ChatFile, GitTab, Showing, Tick, status_badge, view::checkbox};
use crate::{
    assets::Icon,
    diff::{self, Diff, Line},
    frost::{floating_card, floating_shadow},
    git::Scope,
    side_panel::needs_you_dot,
    theme,
    ui::{self, hint, list_row},
};

pub(super) const WIDTH: f32 = 18.;
const BAR: f32 = 8.;
const SLOTS: usize = 160;
const TALLEST_LINE: f32 = 4.;
const SHORTEST_FILE: f32 = 5.;
const BETWEEN_FILES: f32 = 2.;
const LIST_WIDTH: f32 = 380.;
const LIST_GAP: f32 = 4.;
const LIST_TOP: f32 = 6.;
const TIME_TO_REACH_THE_LIST: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Strip,
    List,
}

#[derive(Default)]
pub(super) enum FileList {
    #[default]
    Closed,
    Open {
        pointer_on: Part,
        closing: Task<()>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Same,
    Added,
    Removed,
}

impl Kind {
    fn of(line: &Line) -> Self {
        match line {
            Line::Same(_) => Self::Same,
            Line::Added(_) => Self::Added,
            Line::Removed(_) => Self::Removed,
        }
    }

    fn of_most(lines: &[Self]) -> Self {
        let count = |kind| lines.iter().filter(|line| **line == kind).count();
        match (count(Self::Added), count(Self::Removed)) {
            (0, 0) => Self::Same,
            (added, removed) if added >= removed => Self::Added,
            _ => Self::Removed,
        }
    }

    fn color(self) -> Option<Rgba> {
        match self {
            Self::Same => None,
            Self::Added => Some(theme::green()),
            Self::Removed => Some(theme::coral()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bar {
    kind: Kind,
    from: f32,
    length: f32,
}

fn length_of(diff: &Diff) -> usize {
    let lines: usize = diff.hunks.iter().map(|hunk| hunk.lines.len()).sum();
    lines.max(1)
}

fn bars(diff: &Diff, most_slots: usize) -> Vec<Bar> {
    let lines: Vec<Kind> = diff
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter().map(Kind::of))
        .collect();
    let whole = lines.len() as f32;
    let slot = lines.len().div_ceil(most_slots.max(1)).max(1);
    let slots: Vec<(Kind, usize)> = lines
        .chunks(slot)
        .map(|lines| (Kind::of_most(lines), lines.len()))
        .collect();
    let mut from = 0;
    slots
        .chunk_by(|(one, _), (next, _)| one == next)
        .filter_map(|run| {
            let length: usize = run.iter().map(|(_, lines)| lines).sum();
            let bar = Bar {
                kind: run[0].0,
                from: from as f32 / whole,
                length: length as f32 / whole,
            };
            from += length;
            (bar.kind != Kind::Same).then_some(bar)
        })
        .collect()
}

fn painted(bars: Vec<Bar>) -> Vec<Div> {
    bars.into_iter()
        .filter_map(|bar| {
            Some(
                div()
                    .absolute()
                    .left(px((WIDTH - BAR) / 2.))
                    .w(px(BAR))
                    .top(relative(bar.from))
                    .h(relative(bar.length))
                    .min_h(px(1.5))
                    .rounded(px(1.))
                    .bg(theme::with_alpha(bar.kind.color()?, 0.8)),
            )
        })
        .collect()
}

fn in_view(scroll: ScrollHandle) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let view = f32::from(scroll.bounds().size.height);
            let whole = view + f32::from(scroll.max_offset().y);
            if whole <= 0. {
                return;
            }
            let above = (-f32::from(scroll.offset().y) / whole).clamp(0., 1.);
            let shown = (view / whole).clamp(0., 1.);
            let height = bounds.size.height;
            let place = gpui::Bounds::new(
                bounds.origin + point(px(0.), height * above),
                size(bounds.size.width, height * shown),
            );
            window.paint_quad(fill(place, theme::ink(0.12)));
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

impl GitTab {
    pub(super) fn close_file_list(&mut self) {
        self.file_list = FileList::Closed;
    }

    pub(super) fn point_at(&mut self, part: Part, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.file_list = FileList::Open {
                pointer_on: part,
                closing: Task::ready(()),
            };
            cx.notify();
        } else if let FileList::Open {
            pointer_on,
            closing,
        } = &mut self.file_list
            && *pointer_on == part
        {
            *closing = cx.spawn(async move |tab, cx| {
                cx.background_executor().timer(TIME_TO_REACH_THE_LIST).await;
                tab.update(cx, |tab, cx| {
                    tab.close_file_list();
                    cx.notify();
                })
                .ok();
            });
        }
    }

    pub(super) fn minimap(&self, diffs: &[&Diff], cx: &Context<Self>) -> Stateful<Div> {
        let whole: usize = diffs.iter().map(|diff| length_of(diff)).sum();
        div()
            .id("minimap")
            .debug_selector(|| "minimap".to_owned())
            .w(px(WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(BETWEEN_FILES))
            .py(px(BETWEEN_FILES))
            .border_l_1()
            .border_color(theme::divider())
            .overflow_hidden()
            .hover(|style| style.bg(theme::ink(0.03)))
            .on_hover(cx.listener(|tab, hovered: &bool, _, cx| {
                tab.point_at(Part::Strip, *hovered, cx);
            }))
            .children(
                diffs
                    .iter()
                    .enumerate()
                    .map(|(index, diff)| self.file_on_map(index, diff, whole, cx)),
            )
    }

    fn file_on_map(
        &self,
        index: usize,
        diff: &Diff,
        whole: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let path = diff.path.to_string();
        let length = length_of(diff);
        let share = length as f32 / whole.max(1) as f32;
        let slots = (SLOTS as f32 * share).ceil() as usize;
        let is_open = self.open_path() == Some(path.as_str());
        div()
            .id(("map-file", index))
            .debug_selector(move || format!("changed-{index}"))
            .relative()
            .w_full()
            .flex_shrink(1.)
            .h(relative(share))
            .max_h(px((length as f32 * TALLEST_LINE).max(SHORTEST_FILE * 2.)))
            .min_h(px(SHORTEST_FILE))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .when(is_open, |file| {
                file.bg(theme::ink(0.06))
                    .child(in_view(self.scroll.handle.clone()))
            })
            .children(painted(bars(diff, slots)))
            .when(self.is_unseen(&path), |file| {
                file.child(
                    needs_you_dot()
                        .debug_selector(move || format!("unseen-on-map-{index}"))
                        .size(px(5.))
                        .absolute()
                        .top_0()
                        .right(px(1.)),
                )
            })
            .on_click(cx.listener(move |tab, _, _, cx| tab.open(&path, cx)))
    }

    pub(super) fn file_list(&self, diffs: &[&Diff], cx: &Context<Self>) -> Option<Div> {
        if matches!(self.file_list, FileList::Closed) {
            return None;
        }
        let mut rows = div()
            .id("file-list-rows")
            .max_h(px(420.))
            .p(px(5.))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .children(
                diffs
                    .iter()
                    .enumerate()
                    .map(|(index, diff)| self.file_row(index, diff, cx)),
            );
        rows.style().restrict_scroll_to_axis = Some(true);
        let room = (self.size.width - WIDTH - LIST_GAP - LIST_TOP).clamp(0., LIST_WIDTH);
        let list = div()
            .id("file-list")
            .debug_selector(|| "file-list".to_owned())
            .occlude()
            .w(px(room))
            .on_hover(cx.listener(|tab, hovered: &bool, _, cx| {
                tab.point_at(Part::List, *hovered, cx);
            }))
            .child(rows);
        Some(
            div()
                .absolute()
                .top(px(LIST_TOP))
                .right(px(WIDTH + LIST_GAP))
                .child(floating_card(10., floating_shadow(), div().child(list))),
        )
    }

    fn file_row(&self, index: usize, diff: &Diff, cx: &Context<Self>) -> Stateful<Div> {
        let path = diff.path.to_string();
        let selected = self.open_path() == Some(path.as_str());
        let in_chat = match self.showing {
            Showing::ThisChat => self.chat.file(&path),
            Showing::Repo(_) => None,
        };
        let counts = in_chat.map_or_else(
            || diff::counts(diff),
            |file| diff::line_counts(file.added, file.removed),
        );
        let explained: SharedString = in_chat
            .map_or_else(|| path.clone(), ChatFile::explained)
            .into();
        list_row(("changed-file", index), selected)
            .debug_selector(move || format!("changed-file-{index}"))
            .pl(px(8.))
            .pr(px(8.))
            .tooltip(hint(explained))
            .children(self.tick_box(index, &path, cx))
            .children(in_chat.map(status_badge))
            .child(ui::file_path(&path).flex_1())
            .child(
                counts
                    .debug_selector(|| "changed-counts".to_owned())
                    .gap(px(4.))
                    .text_size(px(10.5)),
            )
            .child(self.seen_mark(index, &path))
            .on_click(cx.listener(move |tab, _, _, cx| tab.open(&path, cx)))
    }

    fn seen_mark(&self, index: usize, path: &str) -> Div {
        let place = div()
            .w(px(12.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center();
        if self.is_unseen(path) {
            place
                .debug_selector(move || format!("unseen-file-{index}"))
                .child(needs_you_dot().size(px(6.)))
        } else {
            place.child(Icon::CHECK.render(11., theme::text_faint()))
        }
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
            checkbox(("tick", index), ticked)
                .debug_selector(move || format!("tick-{index}"))
                .on_click(cx.listener(move |tab, _, _, cx| {
                    cx.stop_propagation();
                    tab.set_tick(path.clone(), other, cx);
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(diff: &str, slots: usize) -> Vec<(Kind, f32, f32)> {
        let patch = format!("diff --git a/a.rs b/a.rs\n{diff}");
        bars(&Diff::named("a.rs", &patch), slots)
            .into_iter()
            .map(|bar| (bar.kind, bar.from, bar.length))
            .collect()
    }

    #[test]
    fn neighbouring_lines_of_one_kind_are_one_bar_in_its_place() {
        let diff = "@@ -1,3 +1,3 @@\n same\n-old\n-older\n+new\n";
        assert_eq!(
            shown(diff, 100),
            [(Kind::Removed, 0.25, 0.5), (Kind::Added, 0.75, 0.25)]
        );
        assert!(shown("", 100).is_empty(), "a picture has no lines");
    }

    #[test]
    fn a_long_diff_keeps_few_bars_and_loses_no_change() {
        let lines: String = (0..1000)
            .map(|at| if at == 501 { "+new\n" } else { " same\n" })
            .collect();
        let bars = shown(&format!("@@ -1,999 +1,1000 @@\n{lines}"), 10);
        assert_eq!(bars, [(Kind::Added, 0.5, 0.1)]);
    }
}
