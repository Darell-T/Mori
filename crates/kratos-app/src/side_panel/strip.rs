use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Div, InteractiveElement, IntoElement, MouseButton, ParentElement,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Transformation, div,
    percentage, px,
};

use super::{
    Actions, FileKeep, Launcher, Mark, NARROWEST, PanelAct, PanelSize, PanelTab, SidePanel,
    TabSlot, dot, needs_you_dot,
};
use crate::{
    assets::Icon,
    theme,
    ui::{self, hint},
};

pub(crate) const HEIGHT: f32 = 42.;
const TAB: f32 = 29.;
const BUTTON: f32 = 28.;
const BESIDE: f32 = 7.;
const GAP: f32 = 2.;
const MARK: f32 = 14.;
const TEXT: f32 = 13.;
const LETTER: f32 = 7.;
const LONGEST_NAME: f32 = 150.;
const CLIPPED_NAME: f32 = 54.;
const SPOT: f32 = 18.;
const INSET: f32 = 8.;
const BETWEEN: f32 = 6.;
const ROOM_TO_SPLIT: f32 = NARROWEST + 100.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Quiet,
    Count(usize),
    Working,
    NeedsYou,
}

impl Status {
    pub(crate) fn of_count(count: usize) -> Self {
        if count == 0 {
            Self::Quiet
        } else {
            Self::Count(count)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabLook {
    pub(crate) mark: Mark,
    pub(crate) name: SharedString,
    pub(crate) status: Status,
}

pub(crate) struct Strip<'a> {
    pub(crate) panel: &'a SidePanel,
    pub(crate) look: &'a dyn Fn(&PanelTab) -> TabLook,
    pub(crate) size: PanelSize,
    pub(crate) width: f32,
    pub(crate) scroll: &'a ScrollHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Full,
    Slim,
    Bare,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    InFront,
    Behind,
}

struct Half<'a> {
    tab: &'a PanelTab,
    look: TabLook,
}

impl Half<'_> {
    fn name_room(&self, shape: Shape) -> f32 {
        let whole = (self.look.name.chars().count() as f32 * LETTER).min(LONGEST_NAME);
        let is_file = matches!(self.tab, PanelTab::File { .. });
        match shape {
            Shape::Full => whole,
            Shape::Slim if is_file => whole.min(CLIPPED_NAME),
            Shape::Slim | Shape::Bare => 0.,
        }
    }

    fn width(&self, shape: Shape) -> f32 {
        let name = self.name_room(shape);
        let named = if name > 0. { name + BETWEEN } else { 0. };
        let close = match (shape, self.look.status) {
            (Shape::Full, Status::Quiet) | (Shape::Slim | Shape::Bare, _) => 0.,
            (Shape::Full, _) => SPOT + BETWEEN,
        };
        INSET * 2. + MARK + named + BETWEEN + SPOT + close
    }
}

fn shapes(widths: &[[f32; 3]], front: usize, room: f32) -> Vec<Shape> {
    let mut shapes = vec![Shape::Full; widths.len()];
    let mut farthest_first: Vec<usize> = (0..widths.len()).collect();
    farthest_first.sort_by_key(|index| std::cmp::Reverse(index.abs_diff(front)));
    let gaps = GAP * widths.len().saturating_sub(1) as f32;
    let mut taken = gaps
        + widths
            .iter()
            .map(|width| width[Shape::Full as usize])
            .sum::<f32>();
    for smaller in [Shape::Slim, Shape::Bare] {
        for &index in &farthest_first {
            if taken <= room {
                return shapes;
            }
            let width = widths[index];
            taken -= width[shapes[index] as usize] - width[smaller as usize];
            shapes[index] = smaller;
        }
    }
    shapes
}

impl Strip<'_> {
    fn can_split(&self) -> bool {
        self.width > ROOM_TO_SPLIT
    }

    fn room_for_tabs(&self) -> f32 {
        let buttons = if self.can_split() { 3. } else { 2. };
        self.width - BESIDE * 2. - (BUTTON + GAP) * buttons - GAP
    }

    pub(crate) fn render(&self, actions: &Actions) -> Div {
        let halves: Vec<Vec<Half>> = self
            .panel
            .slots
            .iter()
            .map(|slot| {
                slot.tabs()
                    .map(|tab| Half {
                        tab,
                        look: (self.look)(tab),
                    })
                    .collect()
            })
            .collect();
        let widths: Vec<[f32; 3]> = halves
            .iter()
            .map(|slot| {
                [Shape::Full, Shape::Slim, Shape::Bare]
                    .map(|shape| slot.iter().map(|half| half.width(shape)).sum())
            })
            .collect();
        let shapes = shapes(&widths, self.panel.active, self.room_for_tabs());
        let slots = halves.iter().zip(shapes).enumerate().map(|(index, slot)| {
            let standing = if index == self.panel.active {
                Standing::InFront
            } else {
                Standing::Behind
            };
            tab(slot, standing, actions)
        });
        div()
            .debug_selector(|| "panel-strip".to_owned())
            .h(px(HEIGHT))
            .flex_none()
            .px(px(BESIDE))
            .flex()
            .items_center()
            .gap(px(GAP))
            .border_b_1()
            .border_color(theme::divider())
            .text_size(px(TEXT))
            .child({
                let scroll = self.scroll.clone();
                div()
                    .id("panel-tabs")
                    .track_scroll(&scroll)
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .overflow_x_scroll()
                    .on_scroll_wheel(move |event, _, cx| {
                        let max_x = scroll.max_offset().x;
                        if max_x <= px(0.) {
                            return;
                        }
                        let dy = event.delta.pixel_delta(px(28.)).y;
                        if dy != px(0.) {
                            let offset = scroll.offset();
                            let next_x = (offset.x + dy).clamp(-max_x, px(0.));
                            scroll.set_offset(gpui::point(next_x, offset.y));
                            cx.stop_propagation();
                        }
                    })
                    .children(slots)
            })
            .child(self.plus(actions))
            .child(div().flex_1())
            .children(self.can_split().then(|| self.split(actions)))
            .child(self.resize(actions))
    }

    fn plus(&self, actions: &Actions) -> Stateful<Div> {
        let is_open = matches!(self.panel.launcher, Launcher::Open | Launcher::Search);
        let (to, words, turn) = if is_open {
            (
                Launcher::Closed,
                "Back to what you were reading (Esc)",
                0.125,
            )
        } else {
            (Launcher::Open, "Open something", 0.)
        };
        icon_button("panel-launcher")
            .tooltip(hint(words))
            .when(is_open, |button| button.bg(theme::on_glass()))
            .on_click(actions.press(PanelAct::Launch(to)))
            .child(
                Icon::PLUS
                    .render(15., color_of(is_open))
                    .with_transformation(Transformation::rotate(percentage(turn))),
            )
    }

    fn split(&self, actions: &Actions) -> Stateful<Div> {
        let is_paired = matches!(self.panel.current(), Some(TabSlot::Pair(..)));
        let is_choosing = self.panel.launcher == Launcher::Half;
        let (to, words) = if is_paired {
            (PanelAct::Unpair, "Unpair these tabs")
        } else if is_choosing {
            (
                PanelAct::Launch(Launcher::Closed),
                "Close the empty half (Esc)",
            )
        } else {
            (
                PanelAct::Launch(Launcher::Half),
                "Split: put something beside this",
            )
        };
        let is_on = is_paired || is_choosing;
        icon_button("split-panel")
            .tooltip(hint(words))
            .when(is_on, |button| button.bg(theme::on_glass()))
            .on_click(actions.press(to))
            .child(Icon::SPLIT.render(15., color_of(is_on)))
    }

    fn resize(&self, actions: &Actions) -> Stateful<Div> {
        let (icon, words) = match self.size {
            PanelSize::Beside => (Icon::MAXIMIZE, "Expand to full width"),
            PanelSize::Full => (Icon::MINIMIZE, "Back beside the chat"),
        };
        let toggle_full = actions.toggle_full.clone();
        icon_button("resize-panel")
            .tooltip(hint(words))
            .on_click(move |_, window, cx| toggle_full(window, cx))
            .child(icon.render(14., theme::text_muted()))
    }
}

fn color_of(is_on: bool) -> gpui::Rgba {
    if is_on {
        theme::text()
    } else {
        theme::text_muted()
    }
}

fn tab((halves, shape): (&Vec<Half>, Shape), standing: Standing, actions: &Actions) -> Div {
    let is_pair = halves.len() > 1;
    let is_in_front = standing == Standing::InFront;
    div()
        .h(px(TAB))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(8.))
        .when(is_pair, |tab| {
            tab.debug_selector(|| "panel-pair".to_owned())
                .shadow(vec![gpui::BoxShadow {
                    color: theme::divider().into(),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: true,
                }])
                .bg(theme::ink(0.03))
        })
        .when(is_in_front, |tab| tab.bg(theme::ink(0.09)))
        .children(halves.iter().enumerate().map(|(index, half)| {
            div()
                .flex()
                .items_center()
                .when(index > 0, |half| {
                    half.child(div().w(px(1.)).h(px(14.)).bg(theme::ink(0.14)))
                })
                .child(one_half(half, shape, standing, actions))
        }))
}

fn one_half(half: &Half, shape: Shape, standing: Standing, actions: &Actions) -> Stateful<Div> {
    let id = half.tab.id();
    let group = SharedString::from(format!("tab-{id}"));
    let color = color_of(standing == Standing::InFront);
    let is_preview = is_preview(half.tab);
    let close = actions.act.clone();
    let closed = half.tab.clone();
    let name = (half.name_room(shape) > 0.).then(|| {
        div()
            .max_w(px(match shape {
                Shape::Full => LONGEST_NAME,
                Shape::Slim | Shape::Bare => CLIPPED_NAME,
            }))
            .overflow_hidden()
            .whitespace_nowrap()
            .when(shape == Shape::Full, |name| name.text_ellipsis())
            .when(is_preview, |name| name.italic())
            .child(half.look.name.clone())
    });
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .group(group.clone())
        .h(px(TAB))
        .px(px(INSET))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(BETWEEN))
        .rounded(px(8.))
        .cursor_pointer()
        .text_color(color)
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .tooltip(hint(explained(half)))
        .on_click(select(half.tab, actions))
        .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
            close(PanelAct::Close(closed.clone()), window, cx);
        })
        .child(
            div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(px(BETWEEN))
                .child(half.look.mark.render(MARK, color))
                .children(name),
        )
        .children(spots(half, shape, standing, &group, actions))
}

fn is_preview(tab: &PanelTab) -> bool {
    matches!(
        tab,
        PanelTab::File {
            kept: FileKeep::Preview,
            ..
        }
    )
}

fn explained(half: &Half) -> SharedString {
    match half.tab {
        PanelTab::File {
            path,
            kept: FileKeep::Preview,
        } => format!("{path}. Double-click to keep it open").into(),
        PanelTab::File { path, .. } => path.clone(),
        PanelTab::Follow => "Follow: shows what the agent edits".into(),
        _ => half.look.name.clone(),
    }
}

fn select(
    tab: &PanelTab,
    actions: &Actions,
) -> impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + use<> {
    let (act, target) = (actions.act.clone(), tab.clone());
    move |event, window, cx| {
        let mut tab = target.clone();
        if let PanelTab::File { kept, .. } = &mut tab
            && matches!(event, ClickEvent::Mouse(mouse) if mouse.down.click_count == 2)
        {
            *kept = FileKeep::Kept;
        }
        let to = if event.modifiers().secondary() {
            PanelAct::Beside(tab)
        } else {
            PanelAct::Show(tab)
        };
        act(to, window, cx);
    }
}

fn spots(
    half: &Half,
    shape: Shape,
    standing: Standing,
    group: &SharedString,
    actions: &Actions,
) -> Vec<AnyElement> {
    let status = shown_status(half.look.status);
    let close = close_button(half.tab, actions);
    let on_hover = |close: Stateful<Div>| {
        close
            .opacity(0.)
            .group_hover(group.clone(), |style| style.opacity(1.))
    };
    match (shape, status) {
        (Shape::Full, status) => {
            let close = match standing {
                Standing::InFront => close,
                Standing::Behind => on_hover(close),
            };
            let status = status.map(|status| spot().child(status).into_any_element());
            status
                .into_iter()
                .chain([close.into_any_element()])
                .collect()
        }
        (Shape::Slim | Shape::Bare, status) => {
            let status = status.map(|status| {
                spot()
                    .absolute()
                    .inset_0()
                    .group_hover(group.clone(), |style| style.opacity(0.))
                    .child(status)
            });
            let both = spot()
                .relative()
                .children(status)
                .child(on_hover(close).absolute().inset_0());
            vec![both.into_any_element()]
        }
    }
}

fn spot() -> Div {
    div()
        .size(px(SPOT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
}

fn shown_status(status: Status) -> Option<AnyElement> {
    Some(match status {
        Status::Quiet => return None,
        Status::Count(count) => div()
            .font_family(theme::MONO_FONT)
            .text_size(px(11.5))
            .text_color(theme::text_muted())
            .child(count.to_string())
            .into_any_element(),
        Status::Working => dot(theme::text_soft()).into_any_element(),
        Status::NeedsYou => needs_you_dot().into_any_element(),
    })
}

fn close_button(tab: &PanelTab, actions: &Actions) -> Stateful<Div> {
    let id = format!("close-{}", tab.id());
    ui::icon_button(SharedString::from(id.clone()), SPOT, 5.)
        .debug_selector(move || id)
        .tooltip(hint("Close this tab"))
        .on_click(actions.press_inside(PanelAct::Close(tab.clone())))
        .child(Icon::X.render(11., theme::text_muted()))
}

fn icon_button(id: &'static str) -> Stateful<Div> {
    ui::icon_button(id, BUTTON, 7.).debug_selector(move || id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTHS: [f32; 3] = [100., 60., 40.];

    #[test]
    fn tabs_lose_their_words_from_the_far_end_and_the_one_in_front_goes_last() {
        use Shape::{Bare, Full, Slim};
        let fit = |front, room| shapes(&[WIDTHS; 3], front, room);
        assert_eq!(fit(0, 304.), [Full, Full, Full]);
        assert_eq!(fit(0, 303.), [Full, Full, Slim]);
        assert_eq!(fit(0, 230.), [Full, Slim, Slim]);
        assert_eq!(fit(2, 230.), [Slim, Slim, Full]);
        assert_eq!(fit(0, 200.), [Slim, Slim, Slim]);
        assert_eq!(fit(0, 150.), [Slim, Bare, Bare]);
        assert_eq!(fit(0, 10.), [Bare, Bare, Bare]);
        assert!(shapes(&[], 0, 10.).is_empty());
    }

    #[test]
    fn a_narrow_tab_keeps_room_for_its_mark_and_status() {
        let file = PanelTab::File {
            path: "src/navigation.rs".into(),
            kept: FileKeep::Kept,
        };
        for (tab, name) in [(PanelTab::Changes, "Changes"), (file, "navigation.rs")] {
            let half = Half {
                look: TabLook {
                    mark: tab.mark(),
                    name: name.into(),
                    status: Status::Count(4),
                },
                tab: &tab,
            };
            let [full, slim, bare] = [Shape::Full, Shape::Slim, Shape::Bare].map(|s| half.width(s));
            assert!(full > slim && slim >= bare);
            assert!(bare >= INSET * 2. + MARK + SPOT);
        }
    }

    #[gpui::test]
    fn scrolling_the_wheel_moves_overflowing_side_panel_tabs(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, ScrollDelta, ScrollWheelEvent, Window, point, size};

        struct StripHost {
            panel: SidePanel,
            scroll: ScrollHandle,
            actions: Actions,
        }

        impl Render for StripHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let look = |tab: &PanelTab| TabLook {
                    mark: tab.mark(),
                    name: tab.label(),
                    status: Status::Quiet,
                };
                div().w(px(260.)).child(
                    Strip {
                        panel: &self.panel,
                        look: &look,
                        size: PanelSize::Beside,
                        width: 260.,
                        scroll: &self.scroll,
                    }
                    .render(&self.actions),
                )
            }
        }

        let scroll = ScrollHandle::new();
        let observed = scroll.clone();
        let (_, cx) = cx.add_window_view(|_, _| {
            let mut panel = SidePanel::default();
            for index in 0..12 {
                panel.open(PanelTab::File {
                    path: format!("src/very_long_file_name_{index}.rs").into(),
                    kept: FileKeep::Kept,
                });
            }
            StripHost {
                panel,
                scroll,
                actions: Actions {
                    act: std::rc::Rc::new(|_, _, _| {}),
                    toggle_full: std::rc::Rc::new(|_, _| {}),
                },
            }
        });
        cx.simulate_resize(size(px(260.), px(120.)));
        assert!(observed.max_offset().x > px(0.), "tabs overflow");
        let strip = cx.debug_bounds("panel-strip").expect("strip drawn");
        cx.simulate_event(ScrollWheelEvent {
            position: point(strip.left() + px(40.), strip.center().y),
            delta: ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(observed.offset().x < px(0.), "wheel scrolled tabs right");
    }
}
