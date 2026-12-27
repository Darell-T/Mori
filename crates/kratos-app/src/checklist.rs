use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    point, px,
};
use kratos_protocol::{Todo, TodoStatus};

use crate::{
    assets::Icon,
    menu,
    theme::{self, Backing},
    threads::ThreadId,
    trouble::Fold,
};

const WIDTH: f32 = 300.;
const ROW: f32 = 30.;
const LINE: f32 = 20.;
const MARK: f32 = 13.;
const RING: f32 = 1.3;
const HALF_INSET: f32 = 2.5;
const NEXT_SHOWN: usize = 3;
const FEWEST_FOLDED: usize = 2;
const KEPT_BELOW: f32 = 240.;
const LOWEST: f32 = 4. * ROW;
const TALLEST: f32 = 12. * ROW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Closed,
    Open { finished: Fold, later: Fold },
}

pub(crate) struct Checklist {
    chat: Option<ThreadId>,
    steps: Arc<[Todo]>,
    backing: Backing,
    shown: Shown,
    rows: FocusHandle,
}

struct Stages<'a> {
    finished: Vec<&'a Todo>,
    current: Vec<&'a Todo>,
    next: Vec<&'a Todo>,
    later: Vec<&'a Todo>,
}

impl<'a> Stages<'a> {
    fn of(steps: &'a [Todo]) -> Self {
        let at = |status| steps.iter().filter(move |step| step.status == status);
        let mut next: Vec<&Todo> = at(TodoStatus::Pending).collect();
        let later = if next.len() >= NEXT_SHOWN + FEWEST_FOLDED {
            next.split_off(NEXT_SHOWN)
        } else {
            Vec::new()
        };
        Self {
            finished: at(TodoStatus::Completed).collect(),
            current: at(TodoStatus::InProgress).collect(),
            next,
            later,
        }
    }
}

impl Checklist {
    pub(crate) fn new(cx: &Context<Self>) -> Self {
        Self {
            chat: None,
            steps: Arc::default(),
            backing: Backing::Glass,
            shown: Shown::Closed,
            rows: cx.focus_handle(),
        }
    }

    pub(crate) fn show(&mut self, chat: Option<ThreadId>, steps: Arc<[Todo]>, backing: Backing) {
        if self.chat != chat || steps.is_empty() {
            self.shown = Shown::Closed;
        }
        (self.chat, self.steps, self.backing) = (chat, steps, backing);
    }

    pub(crate) fn close(&mut self) {
        self.shown = Shown::Closed;
    }

    fn put(&mut self, shown: Shown, cx: &mut Context<Self>) {
        self.shown = shown;
        cx.notify();
    }

    fn count(&self, is_open: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (step, count) = where_it_is(&self.steps);
        let chevron = if is_open {
            Icon::CHEVRON_DOWN
        } else {
            Icon::CHEVRON_RIGHT
        };
        let opening = cx.weak_entity();
        let button = div()
            .id("live-todo-count")
            .debug_selector(|| "live-todo-count".to_owned())
            .tab_index(0)
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(theme::text_muted())
            .hover(|style| style.text_color(theme::text()))
            .children(step.filter(|_| !is_open).map(|step| {
                div()
                    .debug_selector(|| "live-todo-step".to_owned())
                    .min_w_0()
                    .truncate()
                    .child(step)
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::text_soft())
                    .child(count),
            )
            .child(chevron.render(12., theme::text_muted()));
        menu::opens_menu(button, is_open, &self.rows, move |_, cx| {
            let open = Shown::Open {
                finished: Fold::Folded,
                later: Fold::Folded,
            };
            opening.update(cx, |list, cx| list.put(open, cx)).ok();
        })
    }

    fn list(
        &self,
        (finished, later): (Fold, Fold),
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let stages = Stages::of(&self.steps);
        let room = f32::from(window.viewport_size().height) - KEPT_BELOW;
        let body = div()
            .id("checklist")
            .debug_selector(|| "checklist".to_owned())
            .max_h(px(room.clamp(LOWEST, TALLEST)))
            .overflow_y_scroll()
            .p(px(2.))
            .flex()
            .flex_col()
            .text_size(px(14.))
            .line_height(px(LINE))
            .text_color(theme::text_soft());
        let many_finished = stages.finished.len() >= FEWEST_FOLDED;
        let body = if many_finished && finished == Fold::Folded {
            let open = Shown::Open {
                finished: Fold::Open,
                later,
            };
            let words = format!("{} done", stages.finished.len());
            body.child(self.folded("checklist-finished", Some(done_mark()), words, open, cx))
        } else {
            body.children(stages.finished.into_iter().map(step_row))
        };
        let body = body
            .children(stages.current.into_iter().map(step_row))
            .children(stages.next.into_iter().map(step_row));
        let body = match later {
            Fold::Open => body.children(stages.later.into_iter().map(step_row)),
            Fold::Folded => body.when(!stages.later.is_empty(), |body| {
                let open = Shown::Open {
                    finished,
                    later: Fold::Open,
                };
                let words = format!("{} more", stages.later.len());
                body.child(self.folded("checklist-later", None, words, open, cx))
            }),
        };
        menu::arrow_key_rows(&self.rows, [body.into_any_element()])
    }

    fn folded(
        &self,
        id: &'static str,
        mark: Option<AnyElement>,
        words: String,
        open: Shown,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let rows = self.rows.clone();
        row(mark)
            .id(id)
            .debug_selector(move || id.to_owned())
            .tab_index(0)
            .cursor_pointer()
            .text_color(theme::text_muted())
            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            .on_click(cx.listener(move |list, _, window, cx| {
                window.focus(&rows, cx);
                list.put(open, cx);
            }))
            .child(words)
    }
}

impl Render for Checklist {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.shown != Shown::Closed;
        let count = theme::drawn_over(self.backing, || self.count(is_open, cx).into_any_element());
        let popup = match self.shown {
            Shown::Closed => None,
            Shown::Open { finished, later } => Some(menu::corner_popover(
                "checklist-menu",
                Anchor::BottomRight,
                point(px(0.), px(-8.)),
                WIDTH,
                cx.listener(|list, _, _, cx| list.put(Shown::Closed, cx)),
                [self.list((finished, later), window, cx)],
            )),
        };
        div()
            .debug_selector(|| "live-todo".to_owned())
            .relative()
            .max_w(px(280.))
            .when(!is_open, |todo| todo.min_w(px(120.)))
            .flex()
            .justify_end()
            .child(count)
            .children(popup)
    }
}

fn where_it_is(steps: &[Todo]) -> (Option<SharedString>, String) {
    let current = steps
        .iter()
        .find(|step| step.status == TodoStatus::InProgress);
    let finished = steps
        .iter()
        .filter(|step| step.status == TodoStatus::Completed)
        .count();
    let reached = finished + usize::from(current.is_some());
    let step = current.map(|step| step.text.clone().into());
    (step, format!("{reached} of {}", steps.len()))
}

fn row(mark: Option<AnyElement>) -> Div {
    div()
        .min_h(px(ROW))
        .flex_none()
        .px(px(9.))
        .py(px((ROW - LINE) / 2.))
        .flex()
        .items_start()
        .gap(px(10.))
        .rounded(px(7.))
        .child(
            div()
                .w(px(MARK))
                .h(px(LINE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .children(mark),
        )
}

fn step_row(step: &Todo) -> Div {
    let (name, mark) = match step.status {
        TodoStatus::Completed => ("checklist-done", done_mark()),
        TodoStatus::InProgress => ("checklist-current", current_mark()),
        TodoStatus::Pending => ("checklist-next", circle().into_any_element()),
    };
    row(Some(mark))
        .debug_selector(move || name.to_owned())
        .when(step.status == TodoStatus::Completed, |row| {
            row.text_color(theme::text_muted())
        })
        .when(step.status == TodoStatus::InProgress, |row| {
            row.bg(theme::hover())
                .text_color(theme::text())
                .font_weight(FontWeight::MEDIUM)
        })
        .child(div().flex_1().min_w_0().child(step.text.clone()))
}

fn done_mark() -> AnyElement {
    Icon::CHECK.render(14., theme::green()).into_any_element()
}

fn circle() -> Div {
    div()
        .size(px(MARK))
        .flex_none()
        .rounded_full()
        .border(px(RING))
        .border_color(theme::text_muted())
}

fn current_mark() -> AnyElement {
    let inside = MARK - 2. * HALF_INSET;
    let edge = px(HALF_INSET - RING);
    circle()
        .border_color(theme::text())
        .relative()
        .child(
            div()
                .absolute()
                .top(edge)
                .left(edge)
                .w(px(inside / 2.))
                .h(px(inside))
                .rounded_l(px(inside / 2.))
                .bg(theme::text()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_it_is_counts_completed_steps_even_out_of_order() {
        let steps = [
            Todo {
                text: "Investigate".into(),
                status: TodoStatus::InProgress,
            },
            Todo {
                text: "Write test".into(),
                status: TodoStatus::Completed,
            },
            Todo {
                text: "Update docs".into(),
                status: TodoStatus::Completed,
            },
            Todo {
                text: "Ship".into(),
                status: TodoStatus::Pending,
            },
        ];
        let (step, count) = where_it_is(&steps);
        assert_eq!(step.as_deref(), Some("Investigate"));
        assert_eq!(
            count, "3 of 4",
            "two steps are already completed before the in-progress step"
        );
    }
}
