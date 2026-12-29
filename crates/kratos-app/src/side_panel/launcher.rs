use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    px,
};
use gpui_base::input::TextareaState;

use super::{ActionAct, Actions, Launcher, Mark, PanelAct, PanelTab, needs_you_dot};
use crate::{
    assets::Icon,
    frost,
    motion::{appear, rise_in},
    saved::PanelAction,
    text_box::TextBox,
    theme,
    ui::{self, hint},
};

pub(crate) const FOOTER: &str = "Press a key to open, or hold Ctrl to open beside";
const SEARCH_FOOTER: &str = "Enter opens it, Ctrl+Enter opens it beside";
const NOTHING_FOUND: &str = "Nothing has that name. Try part of a file name.";
const WIDEST: f32 = 448.;
const ROW: f32 = 32.;
const FIELD: f32 = 36.;
const LABEL: f32 = 28.;
const SECTION_GAP: f32 = 22.;
const MARK_GAP: f32 = 14.;
const MARK: f32 = 16.;
const TEXT: f32 = 13.5;
const NOTE: f32 = 12.5;
const KEYCAP: f32 = 20.;
const RESTING_KEYCAP: f32 = 0.38;
const RESTING_FOOTER: f32 = 0.45;
const ROW_GROUP: &str = "launcher-row";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keys {
    Live,
    Resting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Tab(PanelTab),
    Terminal,
    Search,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Note {
    Nothing,
    Quiet(SharedString),
    NeedsYou(SharedString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Beside {
    Offered,
    NotHere,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Offer {
    pub(crate) target: Target,
    pub(crate) mark: Mark,
    pub(crate) name: SharedString,
    pub(crate) key: &'static str,
    pub(crate) note: Note,
    pub(crate) beside: Beside,
}

impl Offer {
    pub(crate) fn tab(tab: PanelTab, key: &'static str, note: Note) -> Self {
        let name = match tab {
            PanelTab::Follow => "Follow the agent".into(),
            _ => tab.label(),
        };
        Self {
            mark: tab.mark(),
            name,
            target: Target::Tab(tab),
            key,
            note,
            beside: Beside::NotHere,
        }
    }

    pub(crate) fn terminal(note: Note) -> Self {
        Self {
            target: Target::Terminal,
            mark: Mark::Icon(Icon::TERMINAL),
            name: "Terminal".into(),
            key: "T",
            note,
            beside: Beside::NotHere,
        }
    }

    pub(crate) fn search() -> Self {
        Self {
            target: Target::Search,
            mark: Mark::Icon(Icon::SEARCH),
            name: "Search".into(),
            key: "/",
            note: Note::Nothing,
            beside: Beside::NotHere,
        }
    }

    pub(crate) fn act(&self) -> PanelAct {
        match &self.target {
            Target::Tab(tab) => PanelAct::Show(tab.clone()),
            Target::Terminal => PanelAct::OpenTerminal,
            Target::Search => PanelAct::Launch(Launcher::Search),
        }
    }

    pub(crate) fn act_beside(&self) -> Option<PanelAct> {
        match &self.target {
            Target::Tab(tab) => Some(PanelAct::Beside(tab.clone())),
            Target::Terminal | Target::Search => None,
        }
    }

    fn id(&self) -> String {
        match &self.target {
            Target::Tab(tab) => tab.id(),
            Target::Terminal => "panel-terminal".to_owned(),
            Target::Search => "panel-search".to_owned(),
        }
    }
}

pub(crate) enum Adding<'a> {
    Button,
    Form {
        command: &'a Entity<TextareaState>,
        name: &'a Entity<TextareaState>,
        presets: Vec<PanelAction>,
    },
}

pub(crate) struct Pinned<'a> {
    pub(crate) actions: &'a [PanelAction],
    pub(crate) removed: Option<(usize, SharedString)>,
    pub(crate) adding: Adding<'a>,
}

pub(crate) struct Contents<'a> {
    pub(crate) keys: Keys,
    pub(crate) context: Vec<(Icon, SharedString)>,
    pub(crate) pinned: Option<Pinned<'a>>,
    pub(crate) title: SharedString,
    pub(crate) offers: Vec<Offer>,
    pub(crate) open_already: Vec<Offer>,
}

pub(crate) struct Found<'a> {
    pub(crate) input: &'a Entity<TextareaState>,
    pub(crate) offers: Vec<Offer>,
    pub(crate) selected: usize,
}

pub(crate) fn sheet(content: impl IntoElement) -> impl IntoElement {
    div()
        .debug_selector(|| "launcher-sheet".to_owned())
        .occlude()
        .absolute()
        .inset_0()
        .child(frost::thick_glass(
            0.,
            div()
                .size_full()
                .bg(theme::pane(theme::Backing::Picture))
                .child(content),
        ))
        .with_animation("launcher-sheet", appear(crate::motion::QUICK_DURATION), {
            |sheet, shown| sheet.opacity(if cfg!(test) { 1. } else { shown })
        })
}

pub(crate) fn launcher(
    contents: &Contents,
    focus: &FocusHandle,
    actions: &Actions,
) -> impl IntoElement + use<> {
    let keys = contents.keys;
    let rows = |offers: &[Offer]| -> Vec<AnyElement> {
        offers
            .iter()
            .map(|offer| row(offer, keys, actions).into_any_element())
            .collect()
    };
    let context = contents.context.iter().map(|(icon, words)| {
        line()
            .text_color(theme::text_soft())
            .child(icon.render(MARK, theme::text_muted()))
            .child(div().min_w_0().truncate().child(words.clone()))
    });
    let sections = div()
        .relative()
        .w_full()
        .max_w(px(WIDEST))
        .m_auto()
        .flex()
        .flex_col()
        .gap(px(SECTION_GAP))
        .when(!contents.context.is_empty(), |sections| {
            sections.child(
                div()
                    .debug_selector(|| "launcher-context".to_owned())
                    .children(context),
            )
        })
        .children(
            contents
                .pinned
                .as_ref()
                .map(|pinned| pinned_actions(pinned, keys, actions)),
        )
        .child(
            div()
                .debug_selector(|| "launcher-open".to_owned())
                .child(label(contents.title.clone()))
                .children(rows(&contents.offers)),
        )
        .when(!contents.open_already.is_empty(), |sections| {
            sections.child(
                div()
                    .child(label("Open tabs"))
                    .children(rows(&contents.open_already)),
            )
        });
    page(focus)
        .debug_selector(|| "launcher".to_owned())
        .child(
            scroller("launcher-rows")
                .pt(px(28.))
                .child(rise_in(sections, "launcher-rise", 0)),
        )
        .child(footer(FOOTER, keys))
}

pub(crate) fn search(
    found: &Found,
    focus: &FocusHandle,
    actions: &Actions,
) -> impl IntoElement + use<> {
    let mut rows = Vec::new();
    let mut group = "";
    for (index, offer) in found.offers.iter().enumerate() {
        let next = match &offer.target {
            Target::Tab(PanelTab::File { .. }) => "Files",
            Target::Tab(_) | Target::Terminal | Target::Search => "Open",
        };
        if next != group {
            rows.push(label(next).mt(px(6.)).into_any_element());
            group = next;
        }
        let is_selected = index == found.selected;
        rows.push(
            row(offer, Keys::Live, actions)
                .when(is_selected, |row| row.bg(theme::hover()))
                .into_any_element(),
        );
    }
    let nothing = found.offers.is_empty().then(|| {
        div()
            .px(px(8.))
            .py(px(14.))
            .text_color(theme::text_muted())
            .child(NOTHING_FOUND)
    });
    page(focus)
        .debug_selector(|| "launcher-search".to_owned())
        .child(
            scroller("launcher-found").pt(px(40.)).child(
                div()
                    .w_full()
                    .max_w(px(WIDEST))
                    .mx_auto()
                    .child(field(Icon::SEARCH, found.input))
                    .child(div().mt(px(8.)).children(rows).children(nothing)),
            ),
        )
        .child(footer(SEARCH_FOOTER, Keys::Live))
}

fn page(focus: &FocusHandle) -> Div {
    div()
        .track_focus(focus)
        .size_full()
        .flex()
        .flex_col()
        .text_size(px(TEXT))
}

fn scroller(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .px(px(24.))
}

fn line() -> Div {
    div()
        .h(px(ROW))
        .flex_none()
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(MARK_GAP))
}

fn label(words: impl Into<SharedString>) -> Div {
    div()
        .h(px(LABEL))
        .px(px(8.))
        .flex()
        .items_center()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .child(words.into())
}

fn footer(words: &'static str, keys: Keys) -> Div {
    div()
        .flex_none()
        .px(px(24.))
        .pt(px(16.))
        .pb(px(14.))
        .flex()
        .justify_center()
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .when(keys == Keys::Resting, |footer| {
            footer.opacity(RESTING_FOOTER)
        })
        .child(words)
}

fn keycap(key: impl Into<SharedString>, keys: Keys) -> Div {
    div()
        .flex_none()
        .min_w(px(KEYCAP))
        .h(px(KEYCAP))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(theme::ink(0.075))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_soft())
        .when(keys == Keys::Resting, |keycap| {
            keycap.opacity(RESTING_KEYCAP)
        })
        .child(key.into())
}

fn pressable(id: String) -> Stateful<Div> {
    line()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .group(ROW_GROUP)
        .pr(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
}

fn mark(mark: AnyElement) -> Div {
    div()
        .w(px(MARK))
        .flex_none()
        .flex()
        .justify_center()
        .child(mark)
}

fn named(words: SharedString) -> Div {
    div()
        .flex_none()
        .max_w(gpui::relative(0.7))
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .child(words)
}

fn row(offer: &Offer, keys: Keys, actions: &Actions) -> Stateful<Div> {
    let id = offer.id();
    let (dot, words) = match &offer.note {
        Note::Nothing => (None, None),
        Note::Quiet(words) => (None, Some(words.clone())),
        Note::NeedsYou(words) => (Some(needs_you_dot()), Some(words.clone())),
    };
    let is_file = matches!(offer.target, Target::Tab(PanelTab::File { .. }));
    let words = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(7.))
        .children(dot)
        .children(words.map(|words| div().min_w_0().truncate().child(words)));
    let note = |words: Div| {
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .when(!is_file, |note| note.justify_end())
            .items_center()
            .text_size(px(NOTE))
            .text_color(theme::text_muted())
            .child(words)
    };
    let beside = offer
        .act_beside()
        .filter(|_| offer.beside == Beside::Offered)
        .map(|act| beside_button(&id).on_click(actions.press_inside(act)));
    let gives_way = beside.is_some();
    pressable(format!("open-{id}"))
        .on_click({
            let (act, open, beside) = (actions.act.clone(), offer.act(), offer.act_beside());
            move |event, window, cx| {
                let act_beside = beside.clone().filter(|_| event.modifiers().secondary());
                act(act_beside.unwrap_or_else(|| open.clone()), window, cx);
            }
        })
        .child(mark(offer.mark.render(MARK, theme::text_soft())))
        .child(named(offer.name.clone()))
        .child(
            note(words.when(gives_way, |words| {
                words.group_hover(ROW_GROUP, |style| style.opacity(0.))
            }))
            .children(beside),
        )
        .when(!offer.key.is_empty(), |row| {
            row.child(keycap(offer.key, keys))
        })
}

fn beside_button(id: &str) -> Stateful<Div> {
    let id = format!("beside-{id}");
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .absolute()
        .right_0()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(theme::ink(0.1))
        .text_size(px(12.))
        .text_color(theme::text())
        .cursor_pointer()
        .opacity(0.)
        .group_hover(ROW_GROUP, |style| style.opacity(1.))
        .hover(|style| style.bg(theme::ink(0.2)))
        .focus_visible(|style| style.opacity(1.))
        .tooltip(hint("Open it next to what you are reading"))
        .child("Beside")
}

fn pinned_actions(pinned: &Pinned, keys: Keys, actions: &Actions) -> Div {
    let undo_at = |index: usize| {
        let (at, name) = pinned.removed.as_ref()?;
        (*at == index).then(|| removed_line(name, actions))
    };
    let mut rows = Vec::new();
    for (index, action) in pinned.actions.iter().enumerate() {
        rows.extend(undo_at(index).map(IntoElement::into_any_element));
        rows.push(action_row((index, action), keys, actions).into_any_element());
    }
    rows.extend(undo_at(pinned.actions.len()).map(IntoElement::into_any_element));
    let adding = match &pinned.adding {
        Adding::Button => pressable("add-action".to_owned())
            .text_color(theme::text_muted())
            .on_click(actions.press(PanelAct::Action(ActionAct::Write)))
            .child(mark(
                Icon::PLUS
                    .render(MARK, theme::text_muted())
                    .into_any_element(),
            ))
            .child(named("Add action".into()))
            .into_any_element(),
        Adding::Form {
            command,
            name,
            presets,
        } => form((command, name), presets, actions).into_any_element(),
    };
    div()
        .debug_selector(|| "launcher-actions".to_owned())
        .child(label("Actions"))
        .children(rows)
        .child(adding)
}

fn action_row(
    (index, action): (usize, &PanelAction),
    keys: Keys,
    actions: &Actions,
) -> Stateful<Div> {
    let remove = format!("remove-action-{index}");
    let is_named = action.name != action.command;
    pressable(format!("run-action-{index}"))
        .on_click(actions.press(PanelAct::Action(ActionAct::Run(index))))
        .child(mark(
            Icon::PLAY
                .render(MARK, theme::text_soft())
                .into_any_element(),
        ))
        .child(named(action.name.clone().into()))
        .child(command_words(is_named.then(|| action.command.clone())).justify_end())
        .child(
            ui::icon_button(SharedString::from(remove.clone()), KEYCAP, 5.)
                .debug_selector(move || remove)
                .ml(px(-6.))
                .mr(px(-8.))
                .opacity(0.)
                .group_hover(ROW_GROUP, |style| style.opacity(1.))
                .focus_visible(|style| style.opacity(1.))
                .tooltip(hint("Remove this action"))
                .on_click(actions.press_inside(PanelAct::Action(ActionAct::Remove(index))))
                .child(Icon::X.render(12., theme::text_muted())),
        )
        .when(index < 9, |row| {
            row.child(keycap((index + 1).to_string(), keys))
        })
}

fn command_words(command: Option<String>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .children(command.map(|command| div().min_w_0().truncate().child(command)))
}

fn removed_line(name: &SharedString, actions: &Actions) -> Div {
    line()
        .debug_selector(|| "action-removed".to_owned())
        .pl(px(8. + MARK + MARK_GAP))
        .gap(px(8.))
        .text_size(px(13.))
        .text_color(theme::text_muted())
        .child(div().min_w_0().truncate().child(format!("Removed {name}")))
        .child(
            div()
                .id("undo-remove-action")
                .debug_selector(|| "undo-remove-action".to_owned())
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .rounded(px(5.))
                .cursor_pointer()
                .bg(theme::on_glass())
                .text_color(theme::text())
                .hover(|style| style.bg(theme::hover()))
                .on_click(actions.press(PanelAct::Action(ActionAct::PutBack)))
                .child("Undo"),
        )
}

fn field(icon: Icon, input: &Entity<TextareaState>) -> Div {
    div()
        .h(px(FIELD))
        .flex_none()
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(MARK_GAP))
        .rounded(px(8.))
        .bg(theme::on_glass())
        .child(icon.render(MARK, theme::text_muted()))
        .child(div().flex_1().min_w_0().child(TextBox::new(input)))
}

fn form(
    (command, name): (&Entity<TextareaState>, &Entity<TextareaState>),
    presets: &[PanelAction],
    actions: &Actions,
) -> Div {
    let presets = presets.iter().enumerate().map(|(index, preset)| {
        let keep = PanelAct::Action(ActionAct::Keep(preset.clone()));
        pressable(format!("preset-{index}"))
            .on_click(actions.press(keep))
            .child(mark(
                Icon::PLAY
                    .render(MARK, theme::text_muted())
                    .into_any_element(),
            ))
            .child(named(preset.name.clone().into()))
            .child(command_words(Some(preset.command.clone())).justify_end())
    });
    div()
        .debug_selector(|| "add-action-form".to_owned())
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field(Icon::TERMINAL, command))
        .child(
            field(Icon::PEN, name).child(
                ui::primary_button("keep-action", "Add")
                    .debug_selector(|| "keep-action".to_owned())
                    .h(px(26.))
                    .rounded(px(6.))
                    .on_click(actions.press(PanelAct::Action(ActionAct::KeepWritten))),
            ),
        )
        .child(div().children(presets))
}
