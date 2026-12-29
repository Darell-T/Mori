use std::{path::PathBuf, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, App, AppContext as _, Bounds, Context, Div, Entity,
    InteractiveElement as _, IntoElement, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Point, Render, ScrollWheelEvent, SharedString, Styled as _, Task,
    WeakEntity, Window, anchored, canvas, deferred, div, point, px,
};

use crate::{
    code::CodeStyle,
    diff,
    file_link::FileLink,
    files_tab::{self, Unreadable},
    frost::{drop_shadow, floating_card},
    git_tab::GitTab,
    language::{Carry, Language},
    motion, theme, ui,
};

const REST_FIRST: Duration = Duration::from_millis(250);
const LINES: u32 = 9;
const LINES_BEFORE: u32 = 3;
const WIDTH: f32 = 520.;
const HEADING: f32 = 32.;
const PADDING: f32 = 6.;
const GAP: f32 = 6.;
const WINDOW_MARGIN: f32 = 8.;
const REASON: f32 = 44.;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spot {
    pub(crate) link: FileLink,
    pub(crate) place: Bounds<Pixels>,
}

type Lines = Vec<(u32, SharedString)>;

#[derive(Default)]
enum Pointing {
    #[default]
    Elsewhere,
    Resting {
        spot: Spot,
        _opening: Task<()>,
    },
    Looking {
        spot: Spot,
        lines: Result<Lines, Unreadable>,
    },
}

impl Pointing {
    fn spot(&self) -> Option<&Spot> {
        match self {
            Self::Elsewhere => None,
            Self::Resting { spot, .. } | Self::Looking { spot, .. } => Some(spot),
        }
    }
}

pub(crate) struct FilePeek {
    git: Entity<GitTab>,
    folder: PathBuf,
    style: CodeStyle,
    pointing: Pointing,
}

impl FilePeek {
    pub(crate) fn new(git: Entity<GitTab>, style: &CodeStyle) -> Self {
        Self {
            git,
            folder: PathBuf::new(),
            style: style.clone(),
            pointing: Pointing::Elsewhere,
        }
    }

    pub(crate) fn look_in(&mut self, folder: &PathBuf, cx: &mut Context<Self>) {
        if self.folder != *folder {
            self.folder.clone_from(folder);
            self.leave(cx);
        }
    }

    pub(crate) fn set_style(&mut self, style: &CodeStyle) {
        self.style.clone_from(style);
    }

    pub(crate) fn point_at(&mut self, spot: Spot, cx: &mut Context<Self>) {
        if self.pointing.spot() == Some(&spot) {
            return;
        }
        let (folder, link) = (self.folder.clone(), spot.link.clone());
        let opened = spot.clone();
        let opening = cx.spawn(async move |peek, cx| {
            cx.background_executor().timer(REST_FIRST).await;
            let read = cx.background_spawn(async move {
                files_tab::read(&folder.join(link.path.as_ref()), &link.path)
                    .map(|lines| around(link.line(), &lines))
            });
            let lines = read.await;
            peek.update(cx, |peek, cx| {
                peek.pointing = Pointing::Looking {
                    spot: opened,
                    lines,
                };
                cx.notify();
            })
            .ok();
        });
        self.pointing = Pointing::Resting {
            spot,
            _opening: opening,
        };
        cx.notify();
    }

    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        if self.pointing.spot().is_some() {
            self.pointing = Pointing::Elsewhere;
            cx.notify();
        }
    }

    fn move_to(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let is_still_there = self
            .pointing
            .spot()
            .is_some_and(|spot| spot.place.dilate(px(1.)).contains(&mouse));
        if !is_still_there {
            self.leave(cx);
        }
    }

    fn card(&self, spot: &Spot, lines: &Result<Lines, Unreadable>, cx: &App) -> Div {
        div()
            .w(px(WIDTH))
            .overflow_hidden()
            .child(self.heading(&spot.link, cx))
            .child(match lines {
                Ok(lines) => self.code(&spot.link, lines),
                Err(why) => div()
                    .h(px(REASON))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(why.title),
            })
    }

    fn heading(&self, link: &FileLink, cx: &App) -> Div {
        div()
            .h(px(HEADING))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(theme::text())
            .border_b_1()
            .border_color(theme::divider())
            .child(ui::file_path(&link.path).flex_1())
            .children(self.git.read(cx).counts_of(&link.path).map(|change| {
                diff::counts(change)
                    .debug_selector(|| "file-peek-counts".to_owned())
                    .flex_none()
            }))
            .children(link.line().map(|line| {
                div()
                    .flex_none()
                    .text_color(theme::text_faint())
                    .child(format!("line {line}"))
            }))
    }

    fn code(&self, link: &FileLink, lines: &[(u32, SharedString)]) -> Div {
        let style = self.style.reading(Language::of_file(&link.path));
        let mut carry = Carry::Nothing;
        div()
            .bg(style.surface)
            .py(px(PADDING))
            .font_family(style.font.clone())
            .text_size(px(style.size))
            .text_color(style.plain)
            .children(lines.iter().map(|(number, line)| {
                div()
                    .h(px(style.line_height()))
                    .flex()
                    .items_center()
                    .when(link.line() == Some(*number), |row| {
                        row.bg(theme::ink(0.07))
                            .debug_selector(|| "file-peek-line".to_owned())
                    })
                    .child(diff::line_number(Some(*number), &style))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(10.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(style.next_line(line, None, &mut carry)),
                    )
            }))
    }

    fn height(&self, lines: &Result<Lines, Unreadable>) -> f32 {
        let body = lines.as_ref().map_or(REASON, |lines| {
            lines.len() as f32 * self.style.line_height() + PADDING * 2.
        });
        HEADING + body + 2.
    }
}

fn around(line: Option<u32>, lines: &[SharedString]) -> Lines {
    let last_start = (lines.len() as u32).saturating_sub(LINES);
    let start = line
        .map_or(0, |line| line.saturating_sub(LINES_BEFORE + 1))
        .min(last_start);
    (start + 1..)
        .zip(lines.iter().skip(start as usize).cloned())
        .take(LINES as usize)
        .collect()
}

fn beside(place: Bounds<Pixels>, height: f32, window: &Window) -> (Anchor, Point<Pixels>) {
    let below = place.bottom() + px(GAP);
    if below + px(height + WINDOW_MARGIN) <= window.viewport_size().height {
        (Anchor::TopLeft, point(place.left(), below))
    } else {
        (
            Anchor::BottomLeft,
            point(place.left(), place.top() - px(GAP)),
        )
    }
}

fn leaving(peek: WeakEntity<FilePeek>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            let mover = peek.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() {
                    let mouse = event.position;
                    mover.update(cx, |peek, cx| peek.move_to(mouse, cx)).ok();
                }
            });
            let leaver = peek.clone();
            window.on_mouse_event(move |_: &MouseExitEvent, _, _, cx| {
                leaver.update(cx, FilePeek::leave).ok();
            });
            let scroller = peek.clone();
            window.on_mouse_event(move |_: &ScrollWheelEvent, _, _, cx| {
                scroller.update(cx, FilePeek::leave).ok();
            });
            window.on_mouse_event(move |_: &MouseDownEvent, _, _, cx| {
                peek.update(cx, FilePeek::leave).ok();
            });
        },
    )
    .absolute()
    .size_0()
}

impl Render for FilePeek {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = match &self.pointing {
            Pointing::Elsewhere => return div(),
            Pointing::Resting { .. } => None,
            Pointing::Looking { spot, lines } => Some((spot, lines)),
        };
        let card = card.map(|(spot, lines)| {
            let (anchor, position) = beside(spot.place, self.height(lines), window);
            let body = div()
                .debug_selector(|| "file-peek".to_owned())
                .occlude()
                .child(floating_card(
                    12.,
                    drop_shadow(10., 28., 0.35),
                    self.card(spot, lines, cx),
                ))
                .with_animation(
                    "file-peek-in",
                    motion::appear(motion::QUICK_DURATION),
                    |body, shown| body.opacity(shown),
                );
            deferred(
                anchored()
                    .anchor(anchor)
                    .position(position)
                    .snap_to_window_with_margin(px(WINDOW_MARGIN))
                    .child(body),
            )
            .with_priority(1)
        });
        div()
            .absolute()
            .size_0()
            .child(leaving(cx.weak_entity()))
            .children(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(line: Option<u32>, length: u32) -> Vec<u32> {
        let lines: Vec<SharedString> = (1..=length).map(|at| at.to_string().into()).collect();
        let shown = around(line, &lines);
        for (number, text) in &shown {
            assert_eq!(text.as_ref(), number.to_string(), "each keeps its number");
        }
        shown.into_iter().map(|(number, _)| number).collect()
    }

    #[test]
    fn a_peek_shows_the_top_of_a_file_or_the_lines_around_the_one_named() {
        assert_eq!(numbers(None, 40), (1..=9).collect::<Vec<_>>());
        assert_eq!(numbers(Some(20), 40), (17..=25).collect::<Vec<_>>());
        assert_eq!(numbers(Some(2), 40), (1..=9).collect::<Vec<_>>());
        assert_eq!(numbers(Some(40), 40), (32..=40).collect::<Vec<_>>());
        assert_eq!(numbers(Some(99), 4), [1, 2, 3, 4], "the file got shorter");
        assert!(numbers(None, 0).is_empty());
    }
}
