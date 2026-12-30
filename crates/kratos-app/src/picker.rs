mod roll;

use std::{cell::Cell, iter, rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, Context, DispatchPhase,
    Div, ElementId, Entity, EventEmitter, Focusable as _, FontWeight, InteractiveElement,
    IntoElement, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, Rgba, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    antigravity_models::AGY_PICKS,
    assets::Icon,
    effort::{self, Colors, Effort, METER_HEIGHT, Meter, Thumb},
    engine, menu, motion,
    provider::{Model, Provider},
    text_box::TextBox,
    theme, ui, usage,
};
use roll::NameRoll;

const WIDTH: f32 = 440.;
const BELOW_NEW_THREAD_BUTTON: f32 = 42.;
const RAIL_WIDTH: f32 = 46.;
const TAB_SIZE: f32 = 30.;
const TAB_GAP: f32 = 4.;
const TAB_INSET: f32 = 8.;
const SEARCH_HEIGHT: f32 = 38.;
const ROW_HEIGHT: f32 = 30.;
const HEADING_HEIGHT: f32 = 26.;
const BODY_HEIGHT: f32 = 286.;
const TALLEST_PLAN: f32 = 172.;
const MOST_RECENT: usize = 2;
const SWITCH: Duration = Duration::from_millis(220);
const SWITCH_RISE: f32 = 8.;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Choice {
    Model(Model),
    Effort(Effort),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowHighlight {
    Plain,
    Highlighted,
}

struct ModelRow {
    index: usize,
    model: Model,
    highlight: RowHighlight,
}

struct Section {
    name: &'static str,
    models: Vec<Model>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PickerEvent {
    Chose(Choice),
    Closed,
    SavedModelsChanged,
}

impl EventEmitter<PickerEvent> for ModelPicker {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelTab {
    Favorites,
    Subscription(Provider),
}

#[derive(Clone, Copy, Debug)]
struct TabSwitch {
    from: usize,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChipPlace {
    Settings,
    NewThread,
    Thread,
}

struct ChipLook {
    height: f32,
    radius: f32,
    mark: f32,
    weight: FontWeight,
    effort: Rgba,
    arrow: Option<Icon>,
}

impl ChipPlace {
    fn look(self) -> ChipLook {
        match self {
            Self::Settings | Self::NewThread => ChipLook {
                height: 30.,
                radius: 8.,
                mark: 15.,
                weight: FontWeight::MEDIUM,
                effort: theme::text_hint(),
                arrow: Some(Icon::CHEVRON_DOWN),
            },
            Self::Thread => ChipLook {
                height: 24.,
                radius: 6.,
                mark: 13.,
                weight: FontWeight::NORMAL,
                effort: theme::text_muted(),
                arrow: None,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chip {
    Picked,
    Says(&'static str),
}

struct OpenMenu {
    tab: ModelTab,
    switch: Option<TabSwitch>,
    switches: u64,
    highlighted: usize,
    thumb: Thumb,
    name: NameRoll,
    meter_bounds: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
}

impl OpenMenu {
    fn new(current: (Model, Effort), first: Provider) -> Self {
        let effort = current.1.within(current.0);
        Self {
            tab: ModelTab::Subscription(first),
            switch: None,
            switches: 0,
            highlighted: 0,
            thumb: Thumb::new(effort),
            name: NameRoll::new(effort),
            meter_bounds: Rc::default(),
            scroll: ScrollHandle::new(),
        }
    }
}

pub(crate) struct ModelPicker {
    pub(crate) current: (Model, Effort),
    menu: Option<OpenMenu>,
    pub(crate) favorites: Vec<Model>,
    pub(crate) recent: Vec<Model>,
    search: Entity<TextareaState>,
    pub(crate) colors: Colors,
    pub(crate) place: ChipPlace,
    pub(crate) chip: Chip,
    pub(crate) used_up: Vec<Provider>,
    _keys: gpui::Subscription,
}

impl ModelPicker {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| ui::textarea((1, 1), "Search models", window, cx));
        cx.subscribe(&search, |picker, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                picker.reset_highlight(cx);
                cx.notify();
            }
        })
        .detach();
        let picker = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            picker
                .update(cx, |picker, cx| {
                    picker.handle_key(&event.keystroke, window, cx);
                })
                .ok();
        });
        Self {
            current: (Model::default(), Effort::default()),
            menu: None,
            favorites: Vec::new(),
            recent: Vec::new(),
            search,
            colors: Colors::default(),
            place: ChipPlace::Thread,
            chip: Chip::Picked,
            used_up: Vec::new(),
            _keys: keys,
        }
    }

    pub(crate) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current.0.subscription;
        let first = iter::once(current)
            .chain(Provider::ALL)
            .find(|provider| !self.used_up.contains(provider) && engine::can_run(*provider))
            .unwrap_or(current);
        self.menu = Some(OpenMenu::new(self.current, first));
        self.search.update(cx, |state, cx| {
            state.clean(window, cx);
            crate::text_box::type_in(state, window, cx);
        });
        self.reset_highlight(cx);
        cx.notify();
    }

    pub(crate) fn close(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(PickerEvent::Closed);
        cx.notify();
    }

    fn show_tab(&mut self, tab: ModelTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if let (Some(from), Some(to)) = (rail_slot(menu.tab), rail_slot(tab))
            && from != to
        {
            menu.switches += 1;
            menu.switch = Some(TabSwitch {
                from,
                serial: menu.switches,
            });
        }
        menu.tab = tab;
        self.search.update(cx, |state, cx| state.clean(window, cx));
        self.reset_highlight(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn sections(&self, tab: ModelTab, cx: &App) -> Vec<Section> {
        let mut sections = self.all_sections(tab, cx);
        for section in &mut sections {
            section
                .models
                .retain(|model| !self.used_up.contains(&model.subscription));
        }
        filled(sections)
    }

    fn all_sections(&self, tab: ModelTab, cx: &App) -> Vec<Section> {
        let query = self.query(cx);
        if !query.is_empty() {
            let searched = match tab {
                ModelTab::Favorites => &self.favorites,
                ModelTab::Subscription(provider) => provider.models(),
            };
            let found = searched
                .iter()
                .filter(|model| matches_query(model, &query))
                .copied()
                .collect();
            return filled([Section {
                name: "Results",
                models: found,
            }]);
        }
        match tab {
            ModelTab::Favorites => filled([Section {
                name: "Favorites",
                models: self.favorites.clone(),
            }]),
            ModelTab::Subscription(provider) => filled([
                Section {
                    name: "Recent",
                    models: self.recent_besides_current(),
                },
                Section {
                    name: "All",
                    models: provider.models().to_vec(),
                },
            ]),
        }
    }

    fn recent_besides_current(&self) -> Vec<Model> {
        let others = self.recent.iter().copied();
        others
            .filter(|model| *model != self.current.0 && *model != AGY_PICKS)
            .take(MOST_RECENT)
            .collect()
    }

    fn visible_models(&self, tab: ModelTab, cx: &App) -> Vec<Model> {
        self.sections(tab, cx)
            .into_iter()
            .flat_map(|section| section.models)
            .collect()
    }

    fn reset_highlight(&mut self, cx: &App) {
        let Some(tab) = self.menu.as_ref().map(|menu| menu.tab) else {
            return;
        };
        let highlighted = if !self.query(cx).is_empty() {
            0
        } else {
            let current = self.current.0;
            self.visible_models(tab, cx)
                .iter()
                .rposition(|model| *model == current)
                .unwrap_or(0)
        };
        if let Some(menu) = self.menu.as_mut() {
            menu.highlighted = highlighted;
        }
    }

    fn handle_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .menu
            .as_ref()
            .filter(|_| !keystroke.modifiers.modified())
            .map(|menu| menu.tab)
        else {
            return;
        };
        let key = keystroke.key.as_str();
        let step = if matches!(key, "up" | "left") { -1 } else { 1 };
        let searching = !self.query(cx).is_empty();
        match key {
            "up" | "down" => self.step_highlight(step, cx),
            "left" | "right" if !searching => self.step_effort(step, cx),
            "tab" => self.show_tab(next_tab(tab), window, cx),
            "enter" => self.select_highlighted(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn step_highlight(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some((tab, highlighted)) = self.menu.as_ref().map(|menu| (menu.tab, menu.highlighted))
        else {
            return;
        };
        let last = self.visible_models(tab, cx).len().saturating_sub(1);
        let next = highlighted.saturating_add_signed(step).min(last);
        let place = place_in_list(&self.sections(tab, cx), next);
        if let Some(menu) = self.menu.as_mut() {
            menu.highlighted = next;
            menu.scroll.scroll_to_item(place);
        }
    }

    fn select_highlighted(&mut self, cx: &mut Context<Self>) {
        let highlighted = self.menu.as_ref().and_then(|menu| {
            let models = self.visible_models(menu.tab, cx);
            models.get(menu.highlighted).copied()
        });
        if let Some(model) = highlighted {
            self.select(Choice::Model(model), cx);
        }
    }

    fn step_effort(&mut self, step: isize, cx: &mut Context<Self>) {
        let levels = self.effort_levels();
        let current = self.current.1.within(self.current.0);
        let next = levels
            .iter()
            .position(|level| *level == current)
            .and_then(|at| at.checked_add_signed(step))
            .and_then(|at| levels.get(at));
        if let Some(&level) = next {
            self.select(Choice::Effort(level), cx);
        }
    }

    fn select(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if matches!(choice, Choice::Model(model) if !engine::can_run(model.subscription)) {
            return;
        }
        cx.emit(PickerEvent::Chose(choice));
        match choice {
            Choice::Model(model) => {
                self.remember_leaving(self.current.0, model, cx);
                self.current.0 = model;
                self.current.1 = self.current.1.within(model);
                self.close(cx);
            }
            Choice::Effort(effort) => self.current.1 = effort,
        }
        cx.notify();
    }

    fn remember_leaving(&mut self, left: Model, picked: Model, cx: &mut Context<Self>) {
        if left == picked {
            return;
        }
        self.recent.retain(|model| *model != left);
        self.recent.insert(0, left);
        self.recent.truncate(MOST_RECENT + 1);
        cx.emit(PickerEvent::SavedModelsChanged);
    }

    fn toggle_favorite(&mut self, model: Model, cx: &mut Context<Self>) {
        match self.favorites.iter().position(|each| *each == model) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(model),
        }
        cx.emit(PickerEvent::SavedModelsChanged);
    }

    fn effort_levels(&self) -> &'static [Effort] {
        Effort::offered(self.current.0)
    }

    fn start_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let levels = self.effort_levels();
        if let Some(menu) = self.menu.as_mut() {
            menu.thumb
                .hold(effort::at_x(menu.meter_bounds.get(), x, levels));
            cx.notify();
        }
    }

    fn update_effort_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.thumb.held().is_some())
        {
            self.start_effort_drag(x, cx);
        }
    }

    fn finish_effort_drag(&mut self, cx: &mut Context<Self>) {
        let levels = self.effort_levels();
        let Some(position) = self.menu.as_ref().and_then(|menu| menu.thumb.held()) else {
            return;
        };
        let level = effort::nearest(levels, position);
        if let Some(menu) = self.menu.as_mut() {
            menu.thumb.glide_to(level);
        }
        self.select(Choice::Effort(level), cx);
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (model, effort) = self.current;
        let open = self.menu.is_some();
        let picked: SharedString = format!("picked-{:?}", model.icon()).into();
        let shows_effort = self.chip == Chip::Picked && !model.efforts.is_empty();
        let look = self.place.look();
        let opening = cx.weak_entity();
        div()
            .relative()
            .min_w_0()
            .child(
                menu::opens_menu(
                    div()
                        .id("model-picker")
                        .group("model-picker")
                        .debug_selector(|| "model-picker".to_owned())
                        .h(px(look.height))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(look.radius))
                        .cursor_pointer()
                        .when(open, |button| button.bg(theme::hover()))
                        .hover(|style| style.bg(theme::hover())),
                    open,
                    &self.search.focus_handle(cx),
                    move |window, cx| {
                        opening
                            .update(cx, |picker, cx| picker.toggle(window, cx))
                            .ok();
                    },
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .map(|label| match self.chip {
                            Chip::Picked => label
                                .child(div().flex_none().child(model.logo(look.mark)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(look.weight)
                                        .child(model.label()),
                                ),
                            Chip::Says(words) => label.child(words),
                        })
                        .with_animation(picked, motion::appear(SWITCH), |label, shown| {
                            label.opacity(shown).ml(px((1. - shown) * -4.))
                        }),
                )
                .when(shows_effort, |button| {
                    button.child(
                        div()
                            .flex_none()
                            .text_color(look.effort)
                            .child(effort.within(model).name()),
                    )
                })
                .children(look.arrow.map(|arrow| {
                    div()
                        .opacity(if open { 1. } else { 0. })
                        .group_hover("model-picker", |arrow| arrow.opacity(1.))
                        .child(arrow.render(10., theme::text_muted()))
                })),
            )
            .when(open, |picker| {
                let corner = div().absolute().top_0();
                let corner = match self.place {
                    ChipPlace::Settings | ChipPlace::Thread => corner.right_0(),
                    ChipPlace::NewThread => corner.left_0(),
                };
                picker.child(corner.child(self.menu(cx)))
            })
    }
}

impl ModelPicker {
    fn menu(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(menu) = self.menu.as_ref() else {
            return div().into_any_element();
        };
        let (tab, switch, highlighted) = (menu.tab, menu.switch, menu.highlighted);
        let scroll = menu.scroll.clone();
        let sections = self.sections(tab, cx);
        let list = self.model_list(tab, highlighted, &scroll, sections, cx);
        let body = div()
            .h(px(BODY_HEIGHT))
            .flex()
            .flex_col()
            .children(plan_section(tab, cx))
            .child(list);
        let contents = div()
            .m(px(-4.))
            .flex()
            .flex_col()
            .child(
                div().flex().child(self.rail(tab, switch, cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(self.search_box())
                        .child(self.switched_in(tab, switch, body)),
                ),
            )
            .child(self.effort_section(cx));
        let (corner, offset) = match self.place {
            ChipPlace::Settings => (Anchor::TopRight, point(px(0.), px(BELOW_NEW_THREAD_BUTTON))),
            ChipPlace::NewThread => (Anchor::TopLeft, point(px(0.), px(BELOW_NEW_THREAD_BUTTON))),
            ChipPlace::Thread => (Anchor::BottomRight, point(px(0.), px(-8.))),
        };
        menu::popover(
            "model-menu",
            corner,
            offset,
            WIDTH,
            cx.listener(|picker, _, _, cx| {
                picker.close(cx);
            }),
            [contents.into_any_element()],
        )
        .into_any_element()
    }

    fn switched_in(&self, tab: ModelTab, switch: Option<TabSwitch>, content: Div) -> AnyElement {
        let Some((switch, to)) = switch.zip(rail_slot(tab)) else {
            return content.into_any_element();
        };
        let from_below = if to > switch.from { 1. } else { -1. };
        content
            .relative()
            .with_animation(
                ("switched-in", switch.serial),
                motion::appear(SWITCH),
                move |content, shown| {
                    content
                        .opacity(shown)
                        .top(px((1. - shown) * SWITCH_RISE * from_below))
                },
            )
            .into_any_element()
    }

    fn tab_highlight(&self, tab: ModelTab, switch: Option<TabSwitch>) -> Option<AnyElement> {
        let at = rail_slot(tab)?;
        let highlight = |top: f32| {
            div()
                .absolute()
                .left(px(TAB_INSET))
                .top(px(top))
                .size(px(TAB_SIZE))
                .rounded(px(7.))
                .bg(theme::hover())
        };
        Some(match switch {
            Some(switch) => {
                let (from, to) = (tab_top(switch.from), tab_top(at));
                highlight(to)
                    .with_animation(
                        ("tab-highlight", switch.serial),
                        motion::appear(SWITCH),
                        move |highlight, shown| highlight.top(px(from + (to - from) * shown)),
                    )
                    .into_any_element()
            }
            None => highlight(tab_top(at))
                .debug_selector(|| "tab-highlight".to_owned())
                .into_any_element(),
        })
    }

    fn rail(
        &self,
        tab: ModelTab,
        switch: Option<TabSwitch>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let favorites_active = tab == ModelTab::Favorites;
        let star = if favorites_active {
            Icon::STAR_FILLED.render(15., theme::text())
        } else {
            Icon::STAR.render(15., theme::text_soft())
        };
        div()
            .relative()
            .w(px(RAIL_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(TAB_GAP))
            .p(px(TAB_INSET))
            .border_r_1()
            .border_color(theme::divider())
            .children(self.tab_highlight(tab, switch))
            .child(
                tab_button("favorites", favorites_active)
                    .debug_selector(|| "tab-0".to_owned())
                    .tooltip(ui::hint("Favorites"))
                    .on_click(cx.listener(|picker, _, window, cx| {
                        picker.show_tab(ModelTab::Favorites, window, cx);
                    }))
                    .child(star),
            )
            .children(Provider::ALL.into_iter().map(|provider| {
                let active = tab == ModelTab::Subscription(provider);
                tab_button(("subscription", provider as usize), active)
                    .debug_selector(move || {
                        let slot = rail_slot(ModelTab::Subscription(provider)).unwrap_or_default();
                        format!("tab-{slot}")
                    })
                    .tooltip(ui::hint(provider.harness_name()))
                    .on_click(cx.listener(move |picker, _, window, cx| {
                        picker.show_tab(ModelTab::Subscription(provider), window, cx);
                    }))
                    .child(provider.logo(15.))
            }))
    }

    fn search_box(&self) -> impl IntoElement + use<> {
        div()
            .h(px(SEARCH_HEIGHT))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::divider())
            .text_size(px(13.5))
            .child(Icon::SEARCH.render(14., theme::text_muted()))
            .child(div().flex_1().min_w_0().child(TextBox::new(&self.search)))
    }

    fn model_list(
        &self,
        tab: ModelTab,
        highlighted: usize,
        scroll: &ScrollHandle,
        sections: Vec<Section>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let list = div()
            .id("models")
            .debug_selector(|| "models".to_owned())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .px(px(8.))
            .py(px(4.))
            .flex()
            .flex_col();
        if sections.is_empty() {
            let message = match tab {
                ModelTab::Favorites if self.query(cx).is_empty() => "Star a model to keep it here.",
                ModelTab::Subscription(provider) if provider.models().is_empty() => {
                    "Its models haven't loaded yet."
                }
                _ => "No model matches the search.",
            };
            return list
                .items_center()
                .justify_center()
                .text_color(theme::text_muted())
                .child(message);
        }
        let mut next_index = 0;
        sections.into_iter().fold(list, |list, section| {
            let first = next_index;
            next_index += section.models.len();
            list.child(section_heading(&section)).children(
                section
                    .models
                    .into_iter()
                    .zip(first..)
                    .map(|(model, index)| {
                        let highlight = if index == highlighted {
                            RowHighlight::Highlighted
                        } else {
                            RowHighlight::Plain
                        };
                        self.model_row(
                            ModelRow {
                                index,
                                model,
                                highlight,
                            },
                            cx,
                        )
                    }),
            )
        })
    }

    fn model_row(&self, row: ModelRow, cx: &mut Context<Self>) -> AnyElement {
        let ModelRow {
            index,
            model,
            highlight,
        } = row;
        let selected = model == self.current.0;
        let favorite = self.favorites.contains(&model);
        let can_run = engine::can_run(model.subscription);
        let group: SharedString = format!("model-{index}").into();
        menu::item(("model", index))
            .debug_selector(move || format!("model-{index}"))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .group(group.clone())
            .text_color(if can_run {
                theme::text()
            } else {
                theme::text_faint()
            })
            .when(!can_run, |row| row.cursor_default())
            .when(highlight == RowHighlight::Highlighted, |row| {
                row.bg(theme::hover())
            })
            .on_hover(cx.listener(move |picker, hovered: &bool, _, cx| {
                if *hovered && let Some(menu) = picker.menu.as_mut() {
                    menu.highlighted = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |picker, _, _, cx| {
                picker.select(Choice::Model(model), cx);
            }))
            .text_size(px(13.))
            .child(
                div()
                    .when(!can_run, |mark| mark.opacity(0.4))
                    .child(model.logo(14.)),
            )
            .child(div().min_w_0().truncate().child(model.label()))
            .when(model.max_context_tokens().is_some(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child(model.context),
                )
            })
            .child(div().flex_1())
            .when(!can_run, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .child("Not available yet"),
                )
            })
            .child(
                ui::icon_button(("star", index), 20., 5.)
                    .when(!favorite, |star| {
                        star.opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                    })
                    .on_click(cx.listener(move |picker, _, _, cx| {
                        cx.stop_propagation();
                        picker.toggle_favorite(model, cx);
                        cx.notify();
                    }))
                    .child(if favorite {
                        Icon::STAR_FILLED.render(12., theme::text_soft())
                    } else {
                        Icon::STAR.render(12., theme::text_muted())
                    }),
            )
            .child(div().w(px(14.)).flex_none().when(selected, |mark| {
                mark.child(Icon::CHECK.render(13., theme::text()))
            }))
            .into_any_element()
    }

    fn effort_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.current.0;
        let levels = self.effort_levels();
        if levels.is_empty() {
            return div().into_any_element();
        }
        let effort = self.current.1.within(model);
        let colors = self.colors;
        let Some(menu) = self.menu.as_mut() else {
            return div().into_any_element();
        };
        if menu.thumb.held().is_none() {
            menu.thumb.glide_to(effort);
        }
        let displayed = menu
            .thumb
            .held()
            .map_or(effort, |position| effort::nearest(levels, position));
        menu.name.show(displayed);
        let meter = Meter {
            thumb: menu.thumb,
            levels,
            colors,
        };
        let name = menu.name;
        let bounds = menu.meter_bounds.clone();
        let picker = cx.weak_entity();
        let meter_canvas = canvas(
            |_, _, _| {},
            move |rect, (), window, cx| {
                bounds.set(rect);
                let time = motion::frame(window);
                effort::paint_meter(rect, &meter, time, window, cx);
                let drag_picker = picker.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        drag_picker
                            .update(cx, |picker, cx| {
                                picker.update_effort_drag(event.position.x, cx)
                            })
                            .ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        picker
                            .update(cx, |picker, cx| picker.finish_effort_drag(cx))
                            .ok();
                    }
                });
            },
        )
        .size_full();
        div()
            .px(px(14.))
            .pt(px(10.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_t_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(model.label()),
                    )
                    .child(div().text_color(theme::text_muted()).child("Effort"))
                    .child(div().flex_1())
                    .child(div().text_color(theme::text()).child(name.render())),
            )
            .child(
                div()
                    .id("effort-meter")
                    .h(px(METER_HEIGHT))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|picker, event: &MouseDownEvent, _, cx| {
                            picker.start_effort_drag(event.position.x, cx);
                        }),
                    )
                    .child(meter_canvas),
            )
            .into_any_element()
    }
}

fn plan_section(tab: ModelTab, cx: &App) -> Option<impl IntoElement + use<>> {
    let ModelTab::Subscription(provider) = tab else {
        return None;
    };
    let plan = usage::plan_of(provider, cx)?;
    Some(
        div()
            .id("plan")
            .flex_none()
            .max_h(px(TALLEST_PLAN))
            .overflow_y_scroll()
            .px(px(17.))
            .pt(px(10.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::divider())
            .child(plan),
    )
}

fn tab_button(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(TAB_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .when(!active, |button| {
            button
                .opacity(0.55)
                .hover(|style| style.opacity(1.).bg(theme::on_glass()))
        })
}

fn filled(sections: impl IntoIterator<Item = Section>) -> Vec<Section> {
    sections
        .into_iter()
        .filter(|section| !section.models.is_empty())
        .collect()
}

fn place_in_list(sections: &[Section], index: usize) -> usize {
    let mut rows_before = 0;
    let headings = sections
        .iter()
        .take_while(|section| {
            let starts_by = rows_before <= index;
            rows_before += section.models.len();
            starts_by
        })
        .count();
    index + headings
}

fn section_heading(section: &Section) -> impl IntoElement + use<> {
    div()
        .h(px(HEADING_HEIGHT))
        .flex_none()
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(section.name)
        .child(
            div()
                .text_color(theme::text_faint())
                .child(section.models.len().to_string()),
        )
}

fn next_tab(tab: ModelTab) -> ModelTab {
    let after = rail_slot(tab).unwrap_or_default();
    Provider::ALL
        .get(after)
        .map_or(ModelTab::Favorites, |provider| {
            ModelTab::Subscription(*provider)
        })
}

fn rail_slot(tab: ModelTab) -> Option<usize> {
    match tab {
        ModelTab::Favorites => Some(0),
        ModelTab::Subscription(provider) => Provider::ALL
            .into_iter()
            .position(|each| each == provider)
            .map(|place| place + 1),
    }
}

fn tab_top(slot: usize) -> f32 {
    TAB_INSET + slot as f32 * (TAB_SIZE + TAB_GAP)
}

fn matches_query(model: &Model, query: &str) -> bool {
    let harness = model.subscription;
    let label = format!(
        "{} {} {}",
        model.name,
        harness.name(),
        harness.harness_name()
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| label.contains(word))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::{
        provider::{Maker, ModelIcon},
        usage,
    };

    #[gpui::test]
    fn the_highlight_sits_behind_each_tab(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        picker.update_in(cx, |picker, window, cx| picker.toggle(window, cx));
        let tabs = std::iter::once(ModelTab::Favorites)
            .chain(Provider::ALL.into_iter().map(ModelTab::Subscription));
        for (slot, tab) in tabs.enumerate() {
            picker.update_in(cx, |picker, window, cx| {
                picker.show_tab(tab, window, cx);
                if let Some(menu) = picker.menu.as_mut() {
                    menu.switch = None;
                }
            });
            cx.run_until_parked();
            let tile = cx
                .debug_bounds(format!("tab-{slot}").leak())
                .expect("the tab is drawn");
            let highlight = cx
                .debug_bounds("tab-highlight")
                .expect("the highlight is drawn");
            assert_eq!(
                highlight.center(),
                tile.center(),
                "the highlight is behind tab {slot}"
            );
        }
    }

    #[test]
    fn tabs_take_their_place_in_the_row_in_order() {
        assert_eq!(rail_slot(ModelTab::Favorites), Some(0));
        let first = Provider::ALL[0];
        assert_eq!(rail_slot(ModelTab::Subscription(first)), Some(1));
        assert!(tab_top(2) > tab_top(1) && tab_top(1) > tab_top(0));
    }

    #[gpui::test]
    fn a_pick_slides_the_highlight_and_opening_the_menu_does_not(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        let last = Provider::ALL[Provider::ALL.len() - 1];
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.show_tab(ModelTab::Subscription(last), window, cx);
        });
        let (tab, switch) = picker.read_with(cx, |picker, _| {
            let menu = picker.menu.as_ref().expect("the menu is open");
            (menu.tab, menu.switch)
        });
        assert!(switch.is_some(), "the pick slid the highlight");
        assert_eq!(rail_slot(tab), rail_slot(ModelTab::Subscription(last)));
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.toggle(window, cx);
        });
        assert!(picker.read_with(cx, |picker, _| {
            picker.menu.as_ref().and_then(|menu| menu.switch).is_none()
        }));
    }

    #[gpui::test]
    fn closing_mid_drag_drops_held_thumb_state(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        picker.update_in(cx, |picker, window, cx| {
            picker.toggle(window, cx);
            picker.start_effort_drag(px(50.), cx);
            assert!(
                picker
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.thumb.held().is_some())
            );
            picker.close(cx);
            assert!(picker.menu.is_none());
            picker.toggle(window, cx);
            assert!(
                picker
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.thumb.held().is_none())
            );
        });
    }

    fn open_picker(cx: &mut TestAppContext) -> (Entity<ModelPicker>, &mut gpui::VisualTestContext) {
        cx.update(gpui_base::init);
        let (picker, cx) = cx.add_window_view(ModelPicker::new);
        cx.simulate_resize(gpui::size(px(1000.), px(900.)));
        picker.update_in(cx, |picker, window, cx| {
            picker.place = ChipPlace::NewThread;
            picker.toggle(window, cx);
        });
        cx.run_until_parked();
        (picker, cx)
    }

    fn sections_in(picker: &Entity<ModelPicker>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        picker.read_with(cx, |picker, cx| {
            let tab = picker.menu.as_ref().expect("the menu is open").tab;
            picker
                .sections(tab, cx)
                .iter()
                .map(|section| format!("{} {}", section.name, section.models.len()))
                .collect()
        })
    }

    #[gpui::test]
    fn the_models_you_leave_are_listed_as_recent_and_the_one_in_use_is_not(
        cx: &mut TestAppContext,
    ) {
        let (picker, cx) = open_picker(cx);
        assert_eq!(sections_in(&picker, cx), ["All 4"]);
        let [first, second, third, ..] = Provider::Claude.models() else {
            panic!("Claude offers at least three models");
        };
        picker.update_in(cx, |picker, window, cx| {
            for &model in [second, third, first, third, first] {
                picker.select(Choice::Model(model), cx);
            }
            picker.toggle(window, cx);
        });
        assert_eq!(sections_in(&picker, cx), ["Recent 2", "All 4"]);
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.recent_besides_current(), [*third, *second]);
        });
    }

    #[gpui::test]
    fn the_open_picker_answers_the_keyboard(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let effort = |cx: &mut gpui::VisualTestContext| picker.read_with(cx, |p, _| p.current.1);
        cx.simulate_keystrokes("right");
        assert_eq!(effort(cx), Effort::ExtraHigh);
        cx.simulate_keystrokes("left left left left left");
        assert_eq!(effort(cx), Effort::Low, "it stops at the lowest level");
        cx.simulate_keystrokes("tab down enter");
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.current.0, Provider::OpenAi.models()[1]);
            assert!(picker.menu.is_none(), "a pick closes the picker");
        });
    }

    #[gpui::test]
    fn every_chatgpt_model_can_be_reached_and_picked(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let models = Provider::OpenAi.models();
        let last = models.len() - 1;
        cx.simulate_keystrokes("tab");
        for _ in models {
            cx.simulate_keystrokes("down");
        }
        cx.run_until_parked();
        let list = cx.debug_bounds("models").expect("the list is drawn");
        let row = cx
            .debug_bounds(format!("model-{last}").leak())
            .expect("the last model is drawn");
        assert!(
            row.top() >= list.top() && row.bottom() <= list.bottom(),
            "{row:?} in {list:?}"
        );
        cx.simulate_keystrokes("enter");
        picker.read_with(cx, |picker, _| assert_eq!(picker.current.0, models[last]));
    }

    #[gpui::test]
    fn arrow_keys_bring_a_model_below_the_fold_into_view(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let models = Provider::GrokBuild.models();
        picker.update_in(cx, |picker, window, cx| {
            picker.recent = Provider::OpenAi.models()[..2].to_vec();
            picker.show_tab(ModelTab::Subscription(Provider::GrokBuild), window, cx);
        });
        cx.run_until_parked();
        let last = MOST_RECENT + models.len() - 1;
        for _ in 0..last {
            cx.simulate_keystrokes("down");
        }
        cx.run_until_parked();
        let list = cx.debug_bounds("models").expect("the list is drawn");
        let row = cx
            .debug_bounds(format!("model-{last}").leak())
            .expect("the last model is drawn");
        let rounding = px(1.);
        assert!(
            row.bottom() <= list.bottom() + rounding,
            "{row:?} in {list:?}"
        );
        assert!(row.top() >= list.top(), "{row:?} in {list:?}");
    }

    #[gpui::test]
    fn the_picker_keeps_its_size_from_one_subscription_to_the_next(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let mut sizes = Vec::new();
        for tab in std::iter::once(ModelTab::Favorites)
            .chain(Provider::ALL.into_iter().map(ModelTab::Subscription))
        {
            picker.update_in(cx, |picker, window, cx| picker.show_tab(tab, window, cx));
            cx.run_until_parked();
            sizes.push(cx.debug_bounds("menu").expect("the menu is drawn").size);
        }
        assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]), "{sizes:?}");
    }

    #[gpui::test]
    fn a_model_kratos_cannot_run_yet_cannot_be_picked(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let before = picker.read_with(cx, |picker, _| picker.current.0);
        picker.update_in(cx, |picker, window, cx| {
            picker.show_tab(ModelTab::Subscription(Provider::GrokBuild), window, cx);
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("model-0").expect("the model is listed");
        cx.simulate_click(row.center(), gpui::Modifiers::none());
        cx.simulate_keystrokes("enter");
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.current.0, before);
            assert!(picker.menu.is_some(), "the picker stays open");
        });
    }

    fn report_usage(picker: &Entity<ModelPicker>, cx: &mut gpui::VisualTestContext) {
        let report = serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "claude", "account": null, "plan": "Claude Max", "allowance": { "state": "allowed" },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null,
                "primary": { "usedPercent": 38, "windowMinutes": 300, "resetsAt": null },
                "secondary": { "usedPercent": 92, "windowMinutes": 10080, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .expect("a usage report");
        picker.update(cx, |_, cx| {
            cx.set_global(usage::Subscriptions(usage::subscriptions(&report)));
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn each_company_shows_its_plan_above_its_models(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        report_usage(&picker, cx);
        let bottom = |name: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds(name).map(|bounds| bounds.bottom())
        };
        let models = cx.debug_bounds("models").expect("the models");
        for limit in ["plan-limit-0", "plan-limit-1"] {
            assert!(bottom(limit, cx).expect("the limit is shown") < models.top());
        }
        let show = |tab, cx: &mut gpui::VisualTestContext| {
            picker.update_in(cx, |picker, window, cx| picker.show_tab(tab, window, cx));
            cx.run_until_parked();
        };
        show(ModelTab::Subscription(Provider::OpenAi), cx);
        assert!(
            bottom("plan", cx).is_some(),
            "it says the limits are unknown"
        );
        assert!(bottom("plan-limit-0", cx).is_none());
        for tab in [
            ModelTab::Subscription(Provider::GrokBuild),
            ModelTab::Favorites,
        ] {
            show(tab, cx);
            assert!(bottom("plan", cx).is_none());
        }
    }

    #[gpui::test]
    fn search_looks_only_through_the_chosen_company(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        cx.simulate_input("5");
        let companies = |cx: &mut gpui::VisualTestContext| {
            picker.read_with(cx, |picker, cx| {
                let tab = picker.menu.as_ref().expect("the menu is open").tab;
                let found = picker.visible_models(tab, cx);
                found
                    .iter()
                    .map(|model| model.subscription)
                    .collect::<Vec<_>>()
            })
        };
        let found = companies(cx);
        assert!(!found.is_empty());
        assert!(found.iter().all(|company| *company == Provider::Claude));
        cx.simulate_input(" grok");
        assert_eq!(companies(cx), []);
    }

    #[test]
    fn search_matches_whole_words_across_subscriptions() {
        let find = |query: &str| -> Vec<(Provider, &str)> {
            Provider::ALL
                .iter()
                .flat_map(|provider| provider.models())
                .filter(|model| matches_query(model, query))
                .map(|model| (model.subscription, model.name))
                .collect()
        };
        assert_eq!(find("opus"), [(Provider::Claude, "Opus 5.6")]);
        assert_eq!(find("Claude HAIKU"), [(Provider::Claude, "Haiku 5.5")]);
        assert_eq!(
            find("build fast"),
            [(Provider::GrokBuild, "Grok 4.7 Build Fast")]
        );
        assert!(find("opus grok").is_empty());
    }

    #[gpui::test]
    fn leaving_the_choice_to_antigravity_is_not_a_recent_model(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        picker.update(cx, |picker, _| picker.recent = vec![AGY_PICKS]);
        picker.read_with(cx, |picker, _| {
            assert!(picker.recent_besides_current().is_empty());
        });
    }

    #[gpui::test]
    fn an_updated_antigravity_model_still_matches_current_favorites_and_recent(
        cx: &mut TestAppContext,
    ) {
        let cached = Model {
            subscription: Provider::Antigravity,
            maker: Maker::Gemini,
            name: "Gemini Neon",
            engine_name: Some("gemini-4-neon"),
            context: "",
            efforts: &[Effort::Low, Effort::High],
        };
        let refreshed = Model {
            efforts: &[Effort::Low, Effort::Medium, Effort::High, Effort::ExtraHigh],
            ..cached
        };
        let (picker, cx) = open_picker(cx);
        picker.update(cx, |picker, cx| {
            picker.current = (cached, Effort::High);
            picker.favorites = vec![cached];
            picker.recent = vec![cached];
            picker.toggle_favorite(refreshed, cx);
        });
        picker.read_with(cx, |picker, _| {
            assert!(
                picker.favorites.is_empty(),
                "clicking the star on the refreshed model duplicated it instead of unfavoriting: {:?}",
                picker.favorites
            );
            assert!(
                picker.recent_besides_current().is_empty(),
                "recent did not filter out the current model"
            );
        });
    }

    fn opus_in_antigravity() -> Model {
        Provider::Antigravity.model_known_as("claude-opus-5-5")
    }

    #[gpui::test]
    fn favorites_recent_and_search_keep_the_model_name_and_icon(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let model = opus_in_antigravity();
        picker.update(cx, |picker, _| {
            picker.favorites = vec![model];
            picker.recent = vec![model];
        });
        let check = |tab, cx: &mut gpui::VisualTestContext| {
            picker.read_with(cx, |picker, cx| {
                let rows = picker.visible_models(tab, cx);
                let row = rows.iter().find(|row| **row == model).expect("Opus");
                assert_eq!(row.label(), "Opus 5.5");
                assert_eq!(row.icon(), ModelIcon::Maker(Maker::Claude));
            });
        };
        check(ModelTab::Favorites, cx);
        check(ModelTab::Subscription(Provider::Claude), cx);
        cx.simulate_input("opus");
        check(ModelTab::Favorites, cx);
    }

    #[gpui::test]
    fn a_claude_model_in_antigravity_opens_its_own_tab(cx: &mut TestAppContext) {
        let (picker, cx) = open_picker(cx);
        let model = opus_in_antigravity();
        assert_eq!(model.maker, Maker::Claude);
        assert_eq!(model.icon(), ModelIcon::Maker(Maker::Claude));
        assert_eq!(model.label(), "Opus 5.5");
        report_usage(&picker, cx);
        assert!(cx.debug_bounds("plan-limit-0").is_some());
        picker.update_in(cx, |picker, window, cx| {
            picker.close(cx);
            picker.current.0 = model;
            picker.open(window, cx);
        });
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| {
            let tab = picker.menu.as_ref().expect("the menu is open").tab;
            assert_eq!(tab, ModelTab::Subscription(Provider::Antigravity));
        });
        assert!(cx.debug_bounds("plan-limit-0").is_none());
    }

    #[test]
    fn search_finds_a_model_by_its_harness() {
        let model = Provider::OpenAi.model_known_as("deepseek");
        assert!(matches_query(&model, "deepseek codex"));
        assert!(matches_query(&model, "chatgpt"));
        assert!(!matches_query(&model, "deepseek antigravity"));
    }
}
