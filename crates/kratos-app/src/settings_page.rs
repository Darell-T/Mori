use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div,
    px, rgb,
};
use gpui_base::input::TextareaState;
use kratos_protocol::HelperKind;

use crate::{
    access::{self, Access},
    advisor_settings::{AdvisorChange, AdvisorChoices},
    appearance::{ThemeSettings, theme_dropdown},
    assets::Icon,
    deleted::{DeletedChats, deleted_section},
    effort::{self, Colors, Effort, Slot},
    helper_models::{HelperSettings, helpers_section},
    keys,
    motion::Glide,
    projects::{ProjectChange, Projects, projects_section},
    provider::{AgentColors, Model, Provider, SWATCHES},
    reviewer_settings::{ReviewerChange, ReviewerSettings},
    slider::stepped_slider,
    text_box::TextBox,
    text_size::TextSize,
    theme::{self, Appearance, Glass},
    theme_catalog::Mode,
    tool_rules::{ToolRuleChange, ToolRuleList, tool_rules_section},
    ui::{self, toggle_switch},
    wallpaper::{InChats, WallpaperSettings, WallpaperSlider},
};

pub(crate) const PAGE_WIDTH: f32 = 680.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Model(Model),
    Effort(Effort),
    Access(Access),
    Plan(bool),
    Wallpaper(WallpaperChange),
    Shell(usize),
    Palette(usize),
    ColorSlot(Slot),
    AgentColor(Provider, u32),
    Theme(ThemeChange),
    TextSize(TextSize),
    ToolRule(ToolRuleChange),
    HelperSameAsChat(HelperKind),
    Reviewer(ReviewerChange),
    Advisor(AdvisorChange),
    BringBack(usize),
    Project(ProjectChange),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeChange {
    Mode(Mode),
    Glass(Glass),
    Theme(usize),
    Menu(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WallpaperChange {
    Choose,
    Remove,
    Settings(WallpaperSettings),
}

pub(crate) type OnChange = Rc<dyn Fn(Change, &mut Window, &mut App)>;

pub(crate) struct Settings {
    pub(crate) model: Model,
    pub(crate) effort: Effort,
    pub(crate) colors: Colors,
    pub(crate) color_slot: Slot,
    pub(crate) color_hex: Entity<TextareaState>,
    pub(crate) agent_colors: AgentColors,
    pub(crate) agent_hex: [Entity<TextareaState>; Provider::ALL.len()],
    pub(crate) access: Access,
    pub(crate) plan: bool,
    pub(crate) tool_rules: ToolRuleList,
    pub(crate) tool_name: Entity<TextareaState>,
    pub(crate) wallpaper: Option<SharedString>,
    pub(crate) wallpaper_settings: WallpaperSettings,
    pub(crate) shells: Vec<&'static str>,
    pub(crate) shell: usize,
    pub(crate) scroll: Glide,
    pub(crate) themes: ThemeSettings,
    pub(crate) text_size: TextSize,
    pub(crate) deleted: DeletedChats,
    pub(crate) helpers: HelperSettings,
    pub(crate) reviewer: ReviewerSettings,
    pub(crate) advisor: AdvisorChoices,
    pub(crate) projects: Projects,
    pub(crate) test_command: Entity<TextareaState>,
}

pub(crate) fn on_pick(
    on_change: &OnChange,
    change: Change,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
    let on_change = on_change.clone();
    move |_, window, cx| on_change(change, window, cx)
}

pub(crate) fn settings_page(settings: &Settings, on_change: &OnChange) -> Div {
    let providers = Provider::ALL.into_iter().map(|provider| {
        option_button(
            ("provider", provider as usize),
            provider == settings.model.subscription,
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(provider.logo(13.))
                .child(provider.name()),
        )
        .on_click(on_pick(on_change, Change::Model(provider.default_model())))
        .into_any_element()
    });
    let offered = settings.model.subscription.models();
    let kept = (!offered.contains(&settings.model)).then_some(&settings.model);
    let models = offered
        .iter()
        .chain(kept)
        .enumerate()
        .map(|(index, &model)| {
            let maker_icon = (model.maker != model.subscription).then(|| model.maker.logo(12.));
            option_button(
                ("model", index),
                model == settings.model,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .children(maker_icon)
                    .child(model.name),
            )
            .on_click(on_pick(on_change, Change::Model(model)))
            .into_any_element()
        });
    let efforts = Effort::offered(settings.model).iter().map(|&effort| {
        option_button(
            ("effort", effort as usize),
            effort == settings.effort,
            div().child(effort.name()),
        )
        .on_click(on_pick(on_change, Change::Effort(effort)))
        .into_any_element()
    });
    let effort = (!settings.model.efforts.is_empty()).then(|| field("Effort", segmented(efforts)));
    let shells = settings.shells.iter().enumerate().map(|(index, name)| {
        option_button(
            ("shell", index),
            index == settings.shell,
            div().child(*name),
        )
        .on_click(on_pick(on_change, Change::Shell(index)))
        .into_any_element()
    });
    let page = div()
        .id("settings-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&settings.scroll.handle)
        .flex()
        .flex_col()
        .items_center()
        .px(px(24.))
        .py(px(40.))
        .child(
            div()
                .flex_none()
                .w(px(PAGE_WIDTH))
                .max_w_full()
                .flex()
                .flex_col()
                .gap(px(28.))
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Settings"),
                )
                .child(projects_section(
                    &settings.projects,
                    &settings.reviewer,
                    &settings.test_command,
                    on_change,
                ))
                .child(helpers_section(
                    &settings.helpers,
                    (&settings.reviewer, &settings.advisor),
                    on_change,
                ))
                .child(appearance_section(&settings.themes, settings.text_size, on_change))
                .child(section(
                    "New threads",
                    "What a thread starts with. You can change each thread on its own from its composer.",
                    [
                        field("Provider", segmented(providers)),
                        field("Model", segmented(models)),
                    ].into_iter().chain(effort).chain([
                        field("Permissions", permission_cards(settings.model.subscription, settings.access, on_change)),
                        field(
                            "Plan mode",
                            div()
                                .id("plan")
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .cursor_pointer()
                                .on_click(on_pick(on_change, Change::Plan(!settings.plan)))
                                .child(toggle_switch(settings.plan))
                                .child(
                                    div()
                                        .text_color(theme::text_soft())
                                        .child(access::PLAN_DETAIL),
                                ),
                        ),
                    ]).collect(),
                ))
                .child(tool_rules_section(
                    &settings.tool_rules,
                    &settings.tool_name,
                    on_change,
                ))
                .child(effort_colors_section(settings, on_change))
                .child(agent_colors_section(settings, on_change))
                .child(wallpaper_section(settings, on_change))
                .child(section(
                    "Terminal",
                    "The shell a new terminal starts. The + menu in the terminal starts any of them.",
                    vec![field("Default shell", segmented(shells))],
                ))
                .child(deleted_section(&settings.deleted, on_change))
                .child(section(
                    "Keyboard shortcuts",
                    "",
                    keys::SHORTCUTS
                        .iter()
                        .map(|(_, _, description)| (keys::label(description), *description))
                        .chain(keys::COMPOSER_SHORTCUTS)
                        .map(|(binding, description)| shortcut_row(binding, description))
                        .collect(),
                )),
        );
    div()
        .relative()
        .size_full()
        .child(page)
        .child(settings.scroll.wheel())
}

fn permission_cards(provider: Provider, current: Access, on_change: &OnChange) -> Div {
    let cards = Access::ALL.into_iter().map(|access| {
        let selected = access == current;
        div()
            .id(("access", access as usize))
            .flex_grow(1.)
            .flex_basis(px(190.))
            .min_w_0()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(10.))
            .border_1()
            .cursor_pointer()
            .map(|card| {
                if selected {
                    card.border_color(theme::ink(0.2)).bg(theme::hover())
                } else {
                    card.border_color(theme::ink(0.07))
                        .hover(|style| style.bg(theme::on_glass()))
                }
            })
            .debug_selector(|| format!("access-{}", access.name()))
            .on_click(on_pick(on_change, Change::Access(access)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_color(access.color())
                    .child(access.icon().render(13., access.color()))
                    .child(access.name()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme::text_muted())
                    .child(access.detail(provider)),
            )
    });
    div().flex().flex_wrap().gap(px(8.)).children(cards)
}

fn text_sizes(current: TextSize, on_change: &OnChange) -> Div {
    segmented(TextSize::ALL.into_iter().map(|size| {
        option_button(
            ("text-size", size as usize),
            size == current,
            div().child(size.name()),
        )
        .debug_selector(|| format!("text-size-{}", size.name()))
        .on_click(on_pick(on_change, Change::TextSize(size)))
        .into_any_element()
    }))
}

fn appearance_section(themes: &ThemeSettings, text_size: TextSize, on_change: &OnChange) -> Div {
    let modes = Mode::ALL.into_iter().map(|mode| {
        option_button(
            ("theme-mode", mode as usize),
            mode == themes.choice.mode,
            div().child(mode.name()),
        )
        .on_click(on_pick(on_change, Change::Theme(ThemeChange::Mode(mode))))
        .into_any_element()
    });
    let active_appearance = match themes.showing {
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    let mode_detail: SharedString = match themes.choice.mode {
        Mode::System => format!("Follows your system, which is {active_appearance} now.").into(),
        Mode::Light | Mode::Dark => format!("Always {active_appearance}.").into(),
    };
    let glass_options = Glass::ALL.into_iter().map(|glass| {
        option_button(
            ("window-glass", glass as usize),
            glass == themes.choice.glass,
            div().child(glass.name()),
        )
        .debug_selector(|| format!("window-glass-{}", glass.name()))
        .on_click(on_pick(on_change, Change::Theme(ThemeChange::Glass(glass))))
        .into_any_element()
    });
    let glass_detail = match themes.choice.glass {
        Glass::SeeThrough => "Your desktop shows through, blurred.",
        Glass::Clear => "Your desktop shows sharp. The sidebar keeps a tint.",
        Glass::Solid => "Filled with the theme's color.",
    };
    let theme_label = match themes.showing {
        Appearance::Light => "Light theme",
        Appearance::Dark => "Dark theme",
    };
    section(
        "Appearance",
        "How Kratos looks on this computer. Themes come from Kratos, a few popular ones, and the VS Code and Zed themes you have installed.",
        vec![
            field("Mode", with_description(segmented(modes), mode_detail)),
            field(theme_label, theme_dropdown(themes, on_change)),
            field(
                "Text size",
                with_description(
                    text_sizes(text_size, on_change),
                    "Messages, code and the message box.",
                ),
            ),
            field(
                "Window",
                with_description(segmented(glass_options), glass_detail),
            ),
        ],
    )
}

fn effort_colors_section(settings: &Settings, on_change: &OnChange) -> Div {
    let presets = effort::PRESETS.iter().enumerate().map(|(index, preset)| {
        option_button(
            ("palette", index),
            preset.colors == settings.colors,
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .children(preset.colors.levels.map(color_swatch)),
                )
                .child(preset.name),
        )
        .on_click(on_pick(on_change, Change::Palette(index)))
        .into_any_element()
    });
    let custom_option = settings.colors.preset().is_none().then(|| {
        option_button(("palette", usize::MAX), true, div().child("Custom")).into_any_element()
    });
    let colors = settings.colors;
    let preview = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| effort::paint_levels(bounds, &colors, window),
            )
            .w_full()
            .h(px(30.)),
        )
        .child(div().flex().children(Effort::ALL[..5].iter().map(|level| {
            div()
                .flex_1()
                .flex()
                .justify_center()
                .text_size(px(11.))
                .text_color(theme::text_muted())
                .child(level.name())
        })));
    let slots = Slot::ALL.into_iter().enumerate().map(|(index, slot)| {
        let selected = slot == settings.color_slot;
        div()
            .id(("color-slot", index))
            .h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(7.))
            .border_1()
            .cursor_pointer()
            .map(|chip| {
                if selected {
                    chip.border_color(theme::ink(0.25))
                        .bg(theme::hover())
                        .text_color(theme::text())
                } else {
                    chip.border_color(theme::ink(0.07))
                        .text_color(theme::text_muted())
                        .hover(|style| style.text_color(theme::text()))
                }
            })
            .on_click(on_pick(on_change, Change::ColorSlot(slot)))
            .child(color_swatch(colors.get(slot)).size(px(12.)).rounded(px(3.)))
            .child(slot.name())
            .into_any_element()
    });
    section(
        "Effort colors",
        "The colors of the effort slider's dots, from Low to Max. Sparks light up the Ultra levels.",
        vec![
            field("Palette", segmented(presets.chain(custom_option))),
            field("Preview", preview),
            field(
                "Customize",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(slots))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_color(theme::text_muted())
                                    .child(format!("{} #", settings.color_slot.name())),
                            )
                            .child(
                                div()
                                    .w(px(120.))
                                    .h(px(30.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(7.))
                                    .bg(theme::on_glass())
                                    .font_family(theme::MONO_FONT)
                                    .child(TextBox::new(&settings.color_hex)),
                            ),
                    ),
            ),
        ],
    )
}

fn agent_colors_section(settings: &Settings, on_change: &OnChange) -> Div {
    let rows = Provider::ALL
        .into_iter()
        .zip(&settings.agent_hex)
        .map(|(provider, hex_input)| {
            agent_color_row(
                provider,
                settings.agent_colors.get(provider),
                hex_input,
                on_change,
            )
        })
        .collect();
    section(
        "Agent colors",
        "The color of each company's working ring in chat and its working grid in the sidebar and on tabs. Pick one, or type \
         any color as hex.",
        rows,
    )
}

fn agent_color_row(
    provider: Provider,
    color: u32,
    hex_input: &Entity<TextareaState>,
    on_change: &OnChange,
) -> AnyElement {
    let swatch_id_prefix = SharedString::from(format!("agent-swatch-{}", provider.name()));
    let swatches = SWATCHES.iter().enumerate().map(|(index, &swatch_hex)| {
        div()
            .id((swatch_id_prefix.clone(), index))
            .size(px(18.))
            .rounded(px(5.))
            .bg(rgb(swatch_hex))
            .cursor_pointer()
            .when(swatch_hex == color, |chosen| {
                chosen.border_2().border_color(theme::text())
            })
            .on_click(on_pick(on_change, Change::AgentColor(provider, swatch_hex)))
    });
    div()
        .h(px(40.))
        .flex()
        .items_center()
        .gap(px(12.))
        .border_b_1()
        .border_color(theme::divider())
        .child(
            div()
                .w(px(64.))
                .text_color(theme::text_soft())
                .child(provider.name()),
        )
        .child(div().ml(px(6.)).flex().gap(px(8.)).children(swatches))
        .child(div().flex_1())
        .child(
            div()
                .w(px(96.))
                .h(px(28.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(2.))
                .rounded(px(7.))
                .bg(theme::on_glass())
                .font_family(theme::MONO_FONT)
                .child(div().text_color(theme::text_muted()).child("#"))
                .child(div().flex_1().child(TextBox::new(hex_input))),
        )
        .when(color != provider.color(), |row| {
            let reset_id = SharedString::from(format!("agent-reset-{}", provider.name()));
            row.child(ui::pill_button(reset_id, None, "Reset").on_click(on_pick(
                on_change,
                Change::AgentColor(provider, provider.color()),
            )))
        })
        .into_any_element()
}

fn switch_button(
    id: &'static str,
    is_on: bool,
    on_change: &OnChange,
    change: Change,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .tab_index(0)
        .p(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .on_click(on_pick(on_change, change))
        .child(toggle_switch(is_on))
}

fn wallpaper_section(settings: &Settings, on_change: &OnChange) -> Div {
    let wallpaper_settings = settings.wallpaper_settings;
    let picture_row = field(
        "Picture",
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_soft())
                    .child(settings.wallpaper.clone().unwrap_or("None".into())),
            )
            .child(
                ui::pill_button("choose-wallpaper", Some(Icon::IMAGE), "Choose picture…").on_click(
                    on_pick(on_change, Change::Wallpaper(WallpaperChange::Choose)),
                ),
            )
            .when(settings.wallpaper.is_some(), |row| {
                row.child(
                    ui::text_button("remove-wallpaper", "Remove").on_click(on_pick(
                        on_change,
                        Change::Wallpaper(WallpaperChange::Remove),
                    )),
                )
            }),
    );
    let switched = |settings| Change::Wallpaper(WallpaperChange::Settings(settings));
    let in_chats_row = settings.wallpaper.as_ref().map(|_| {
        field(
            "Show in chats",
            switch_button(
                "wallpaper-in-chats",
                wallpaper_settings.in_chats == InChats::Shown,
                on_change,
                switched(WallpaperSettings {
                    in_chats: wallpaper_settings.in_chats.toggled(),
                    ..wallpaper_settings
                }),
            ),
        )
    });
    let toggled_settings = WallpaperSettings {
        dither: !wallpaper_settings.dither,
        ..wallpaper_settings
    };
    let dither_row = field(
        "Dither",
        div()
            .id("dither")
            .cursor_pointer()
            .on_click(on_pick(
                on_change,
                Change::Wallpaper(WallpaperChange::Settings(toggled_settings)),
            ))
            .child(with_description(
                toggle_switch(wallpaper_settings.dither),
                "Draw the picture as a fine pattern of dots. Off, it shows as it is.",
            )),
    );
    let shows_in_chats =
        settings.wallpaper.is_some() && wallpaper_settings.in_chats == InChats::Shown;
    let sliders = WallpaperSlider::ALL
        .into_iter()
        .filter(|slider| *slider != WallpaperSlider::ShowsInChat || shows_in_chats)
        .map(|slider| {
            let on_change = on_change.clone();
            stepped_slider(
                slider.label(),
                slider.value(wallpaper_settings),
                slider.range(),
                move |next_value, window, cx| {
                    on_change(
                        Change::Wallpaper(WallpaperChange::Settings(
                            slider.apply(wallpaper_settings, next_value),
                        )),
                        window,
                        cx,
                    );
                },
            )
        });
    let rows: Vec<AnyElement> = [Some(picture_row), in_chats_row, Some(dither_row)]
        .into_iter()
        .flatten()
        .chain(sliders)
        .collect();
    section(
        "Wallpaper",
        "Shows behind the box on the new thread page.",
        rows,
    )
}

fn shortcut_row(binding: &'static str, description: &'static str) -> AnyElement {
    div()
        .h(px(32.))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(theme::divider())
        .child(
            div()
                .flex_1()
                .text_color(theme::text_soft())
                .child(description),
        )
        .child(
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme::ink(0.1))
                .bg(theme::on_glass())
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(theme::text_soft())
                .child(binding),
        )
        .into_any_element()
}

fn color_swatch(color: u32) -> Div {
    div().size(px(10.)).bg(rgb(color))
}

pub(crate) fn section(
    title: &'static str,
    description: &'static str,
    rows: Vec<AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(!description.is_empty(), |heading| {
                    heading.child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::text_muted())
                            .child(description),
                    )
                }),
        )
        .child(
            ui::card()
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .text_size(px(13.))
                .children(rows),
        )
}

const NARROWEST_LABEL: f32 = 180.;
pub(crate) fn label(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let detail = detail.into();
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .truncate()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .child(title.into()),
        )
        .when(!detail.is_empty(), |label| {
            label.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme::text_muted())
                    .child(detail),
            )
        })
}

pub(crate) fn row(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    control: impl IntoElement,
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(16.))
        .gap_y(px(10.))
        .child(label(title, detail).flex_1().min_w(px(NARROWEST_LABEL)))
        .child(div().flex_none().max_w_full().child(control))
        .into_any_element()
}

fn field(label: &'static str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(label),
        )
        .child(control)
        .into_any_element()
}

fn with_description(control: Div, description: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(control.flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(theme::text_muted())
                .child(description.into()),
        )
}

pub(crate) fn segmented(options: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .p(px(3.))
        .flex()
        .flex_wrap()
        .gap(px(3.))
        .rounded(px(9.))
        .bg(theme::on_glass())
        .children(options)
}

pub(crate) fn option_button(
    id: (&'static str, usize),
    selected: bool,
    label: Div,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .map(|button| {
            if selected {
                button.bg(theme::hover()).text_color(theme::text())
            } else {
                button
                    .text_color(theme::text_muted())
                    .hover(|style| style.text_color(theme::text()))
            }
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, ScrollHandle, TestAppContext};

    use super::*;
    use crate::{
        theme::Palette,
        theme_catalog::{Source, Theme, ThemeChoice},
    };

    struct SettingsPreview(fn(&OnChange) -> Div);

    impl Render for SettingsPreview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let noop: OnChange = Rc::new(|_: Change, _: &mut Window, _: &mut App| {});
            div().w(px(PAGE_WIDTH)).child((self.0)(&noop))
        }
    }

    fn element_tops(
        cx: &mut gpui::VisualTestContext,
        selectors: &[&'static str],
    ) -> Vec<gpui::Pixels> {
        selectors
            .iter()
            .map(|selector| {
                cx.debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} is drawn"))
                    .origin
                    .y
            })
            .collect()
    }

    fn appearance_with_glass(glass: Glass, on_change: &OnChange) -> Div {
        let themes = ThemeSettings {
            themes: Rc::new(vec![Theme {
                name: "Kratos Dark".into(),
                source: Source::Kratos,
                palette: Palette::KRATOS_DARK,
            }]),
            choice: ThemeChoice {
                glass,
                ..ThemeChoice::default()
            },
            showing: Appearance::Dark,
            open: false,
            scroll: ScrollHandle::new(),
        };
        appearance_section(&themes, TextSize::Normal, on_change)
    }

    #[gpui::test]
    fn window_glass_options_stay_on_one_line_for_every_selection(cx: &mut TestAppContext) {
        let previews: [fn(&OnChange) -> Div; 3] = [
            |on_change| appearance_with_glass(Glass::SeeThrough, on_change),
            |on_change| appearance_with_glass(Glass::Clear, on_change),
            |on_change| appearance_with_glass(Glass::Solid, on_change),
        ];
        for (glass, preview) in Glass::ALL.into_iter().zip(previews) {
            let (_, cx) = cx.add_window_view(|_, _| SettingsPreview(preview));
            let tops = element_tops(
                cx,
                &[
                    "window-glass-See-through",
                    "window-glass-Clear",
                    "window-glass-Solid",
                ],
            );
            assert!(
                tops.iter().all(|top| *top == tops[0]),
                "with {} chosen the options start at {tops:?}",
                glass.name()
            );
        }
    }

    #[gpui::test]
    fn permission_cards_sit_side_by_side_at_page_width(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| {
            SettingsPreview(|on_change| {
                section(
                    "New threads",
                    "",
                    vec![field(
                        "Permissions",
                        permission_cards(Provider::Claude, Access::Ask, on_change),
                    )],
                )
            })
        });
        let tops = element_tops(
            cx,
            &["access-Ask me", "access-Approve for me", "access-Yolo"],
        );
        assert!(
            tops.iter().all(|top| *top == tops[0]),
            "the cards start at {tops:?}"
        );
    }
}
