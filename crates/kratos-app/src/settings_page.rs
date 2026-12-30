use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div,
    px, rgb,
};
use gpui_base::input::TextareaState;
use kratos_protocol::{CodeWriter, HelperKind};

use crate::{
    access::{self, Access},
    advisor_settings::{AdvisorChange, AdvisorChoices},
    agent_check::Readiness,
    appearance::{ThemeSettings, theme_dropdown},
    deleted::{DeletedChats, deleted_section},
    effort::{self, Colors, Effort, Slot},
    helper_models::{HelperSettings, helpers_section},
    keys,
    motion::Glide,
    notifications::{NoticeSwitch, NoticeSwitches},
    projects::{ProjectChange, Projects, projects_section},
    provider::{Model, Provider},
    reviewer_settings::{ReviewerChange, ReviewerSettings},
    saved::ComposerQuota,
    slider::stepped_slider,
    text_box::TextBox,
    text_size::TextSize,
    theme::{self, Appearance, Glass},
    theme_catalog::Mode,
    threads::ThreadDefaults,
    tool_rules::{ToolRuleChange, ToolRuleList, tool_rules_section},
    ui::{self, toggle_switch},
    wallpaper::{InChats, WallpaperSettings, WallpaperSlider},
};

pub(crate) const PAGE_WIDTH: f32 = 620.;
const SECTIONS_WIDTH: f32 = 196.;
const ROW_HEIGHT: f32 = 58.;
const NARROWEST_LABEL: f32 = 180.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Section {
    #[default]
    Agents,
    Projects,
    NewThreads,
    ToolRules,
    Notices,
    Appearance,
    Terminal,
    DeletedThreads,
    Shortcuts,
}

impl Section {
    const ALL: [Self; 9] = [
        Self::Agents,
        Self::Projects,
        Self::NewThreads,
        Self::ToolRules,
        Self::Notices,
        Self::Appearance,
        Self::Terminal,
        Self::DeletedThreads,
        Self::Shortcuts,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Projects => "Projects",
            Self::NewThreads => "New threads",
            Self::ToolRules => "Tool rules",
            Self::Notices => "Notices",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::DeletedThreads => "Deleted threads",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Section(Section),
    Shortcut(ShortcutChange),
    Notice(NoticeSwitch),
    Model(Model),
    Effort(Effort),
    Access(Access),
    Plan(bool),
    Wallpaper(WallpaperChange),
    Shell(usize),
    Palette(usize),
    ColorSlot(Slot),
    Theme(ThemeChange),
    TextSize(TextSize),
    ComposerQuota,
    ToolRule(ToolRuleChange),
    Connect(Provider),
    CodeWriter(CodeWriter),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutChange {
    Record(keys::ShortcutId),
    Reset(keys::ShortcutId),
    ResetAll,
}

pub(crate) struct Recording {
    pub(crate) target: keys::ShortcutId,
    pub(crate) problem: Option<keys::ShortcutId>,
}

pub(crate) struct SettingsState {
    pub(crate) shortcuts: keys::Shortcuts,
    pub(crate) recording: Option<Recording>,
    pub(crate) section: Section,
    pub(crate) scroll: Glide,
    pub(crate) tool_rules: ToolRuleList,
    pub(crate) tool_name: Entity<TextareaState>,
    pub(crate) helpers: HelperSettings,
    pub(crate) reviewer: ReviewerSettings,
    pub(crate) advisor: AdvisorChoices,
    pub(crate) deleted_chats: DeletedChats,
    pub(crate) projects: Projects,
    pub(crate) test_command: Entity<TextareaState>,
}

pub(crate) struct Settings<'a> {
    pub(crate) state: &'a SettingsState,
    pub(crate) defaults: ThreadDefaults,
    pub(crate) notices: NoticeSwitches,
    pub(crate) colors: Colors,
    pub(crate) color_slot: Slot,
    pub(crate) color_hex: Entity<TextareaState>,
    pub(crate) agents: Vec<(Provider, Readiness)>,
    pub(crate) wallpaper: Option<SharedString>,
    pub(crate) wallpaper_settings: WallpaperSettings,
    pub(crate) shells: Vec<&'static str>,
    pub(crate) shell: usize,
    pub(crate) text_size: TextSize,
    pub(crate) composer_quota: ComposerQuota,
    pub(crate) themes: ThemeSettings,
}

pub(crate) fn on_pick(
    on_change: &OnChange,
    change: Change,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
    let on_change = on_change.clone();
    move |_, window, cx| on_change(change, window, cx)
}

pub(crate) fn settings_page(settings: &Settings, on_change: &OnChange) -> Div {
    let page = div()
        .id("settings-page")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&settings.state.scroll.handle)
        .px(px(28.))
        .pt(px(26.))
        .pb(px(40.))
        .child(
            div()
                .max_w(px(PAGE_WIDTH))
                .flex()
                .flex_col()
                .gap(px(26.))
                .children(chosen_section(settings, on_change)),
        );
    div()
        .size_full()
        .flex()
        .child(section_list(settings.state.section, on_change))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(page)
                .child(settings.state.scroll.wheel()),
        )
}

fn section_list(chosen: Section, on_change: &OnChange) -> Div {
    let names = Section::ALL.into_iter().map(|section| {
        div()
            .id(("settings-section", section as usize))
            .debug_selector(move || format!("section-{}", section.name()))
            .tab_index(0)
            .h(px(31.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .map(|name| {
                if section == chosen {
                    name.bg(theme::hover()).text_color(theme::text())
                } else {
                    name.text_color(theme::text_muted())
                        .hover(|style| style.text_color(theme::text()))
                }
            })
            .on_click(on_pick(on_change, Change::Section(section)))
            .child(section.name())
    });
    div()
        .w(px(SECTIONS_WIDTH))
        .flex_none()
        .pt(px(24.))
        .pl(px(16.))
        .pr(px(10.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .text_size(px(13.5))
        .child(
            div()
                .px(px(10.))
                .pb(px(13.))
                .text_size(px(17.))
                .font_weight(FontWeight::MEDIUM)
                .child("Settings"),
        )
        .children(names)
}

fn chosen_section(settings: &Settings, on_change: &OnChange) -> Vec<Div> {
    match settings.state.section {
        Section::Agents => vec![
            agents_section(&settings.agents, on_change),
            helpers_section(
                &settings.state.helpers,
                (&settings.state.reviewer, &settings.state.advisor),
                on_change,
            ),
        ],
        Section::Projects => vec![projects_section(
            &settings.state.projects,
            &settings.state.reviewer,
            &settings.state.test_command,
            on_change,
        )],
        Section::NewThreads => vec![new_threads_section(settings, on_change)],
        Section::ToolRules => vec![tool_rules_section(
            &settings.state.tool_rules,
            &settings.state.tool_name,
            on_change,
        )],
        Section::Notices => vec![notices_section(&settings.notices, on_change)],
        Section::Appearance => vec![
            appearance_section(
                &settings.themes,
                settings.text_size,
                settings.composer_quota,
                on_change,
            ),
            wallpaper_section(settings, on_change),
            effort_colors_section(settings, on_change),
        ],
        Section::Terminal => vec![terminal_section(settings, on_change)],
        Section::DeletedThreads => vec![deleted_section(&settings.state.deleted_chats, on_change)],
        Section::Shortcuts => vec![shortcuts_section(settings.state, on_change)],
    }
}

fn notices_section(notices: &NoticeSwitches, on_change: &OnChange) -> Div {
    let rows = NoticeSwitch::offered().iter().map(|&switch| {
        row(
            switch.label(),
            switch.detail(),
            switch_button(
                switch.saved_as(),
                notices.is_on(switch),
                on_change,
                Change::Notice(switch),
            ),
        )
    });
    section(
        "Notices",
        "Shown when you're in another app or another chat.",
        rows.collect(),
    )
}

fn shortcuts_section(state: &SettingsState, on_change: &OnChange) -> Div {
    let rows = keys::SHORTCUTS
        .iter()
        .map(|&id| shortcut_row(id, state, on_change));
    let hints = keys::COMPOSER_SHORTCUTS.map(|(binding, description)| {
        shortcut_line().child(row(description, "", key_label(binding)))
    });
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(heading(
            "Shortcuts",
            "Select a shortcut to change it. Press Esc to cancel.",
        ))
        .when(!state.shortcuts.is_empty(), |header| {
            header.child(
                option_button(("reset-all-shortcuts", 0), false, div().child("Reset all"))
                    .debug_selector(|| "reset-all-shortcuts".into())
                    .on_click(on_pick(
                        on_change,
                        Change::Shortcut(ShortcutChange::ResetAll),
                    )),
            )
        });
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(header)
        .child(div().text_size(px(13.5)).children(rows))
        .child(heading("Composer", ""))
        .child(div().text_size(px(13.5)).children(hints))
}

fn new_threads_section(settings: &Settings, on_change: &OnChange) -> Div {
    let providers = Provider::ALL.into_iter().map(|provider| {
        option_button(
            ("provider", provider as usize),
            provider == settings.defaults.model.subscription,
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
    let offered = settings.defaults.model.subscription.models();
    let kept = (!offered.contains(&settings.defaults.model)).then_some(&settings.defaults.model);
    let models = offered
        .iter()
        .chain(kept)
        .enumerate()
        .map(|(index, &model)| {
            option_button(
                ("model", index),
                model == settings.defaults.model,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(model.logo(12.))
                    .child(model.label()),
            )
            .on_click(on_pick(on_change, Change::Model(model)))
            .into_any_element()
        });
    let efforts = Effort::offered(settings.defaults.model)
        .iter()
        .map(|&effort| {
            option_button(
                ("effort", effort as usize),
                effort == settings.defaults.effort(),
                div().child(effort.name()),
            )
            .on_click(on_pick(on_change, Change::Effort(effort)))
            .into_any_element()
        });
    let effort = (!settings.defaults.model.efforts.is_empty())
        .then(|| row("Effort", "", segmented(efforts)));
    let agent = [
        row("Agent", "", segmented(providers)),
        row("Model", "", segmented(models)),
    ];
    let rows = agent.into_iter().chain(effort).chain([
        row(
            "Permission",
            settings
                .defaults
                .access
                .detail(settings.defaults.model.subscription),
            permission_options(settings.defaults.access, on_change),
        ),
        row(
            "Plan first",
            access::PLAN_DETAIL,
            switch_button(
                "plan",
                settings.defaults.plan,
                on_change,
                Change::Plan(!settings.defaults.plan),
            ),
        ),
    ]);
    section(
        "New threads",
        "What a thread starts with. You can change it in any thread.",
        rows.collect(),
    )
}

fn terminal_section(settings: &Settings, on_change: &OnChange) -> Div {
    let shells = settings.shells.iter().enumerate().map(|(index, name)| {
        option_button(
            ("shell", index),
            index == settings.shell,
            div().child(*name),
        )
        .on_click(on_pick(on_change, Change::Shell(index)))
        .into_any_element()
    });
    section(
        "Terminal",
        "",
        vec![row(
            "Opens with",
            "The + menu in the terminal starts any of them.",
            segmented(shells),
        )],
    )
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

fn agents_section(agents: &[(Provider, Readiness)], on_change: &OnChange) -> Div {
    let rows = agents.iter().map(|&(provider, readiness)| {
        let status = match readiness {
            Readiness::Unchecked => "Checking",
            Readiness::Connected => "Connected",
            Readiness::SignedOut => "Signed out",
            Readiness::NotInstalled => "Not installed",
            Readiness::Unclear => "Couldn't check",
        };
        div()
            .debug_selector(move || format!("agent-{}", provider.name()))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(provider.logo(18.))
            .child(label(provider.name(), status).flex_1().min_w_0())
            .children(readiness.next_step().map(|step| {
                ui::pill_button(("set-up-agent", provider as usize), None, step.name())
                    .debug_selector(move || format!("set-up-{}", provider.name()))
                    .on_click(on_pick(on_change, Change::Connect(provider)))
            }))
            .into_any_element()
    });
    section(
        "Agents",
        "The agents Kratos can run on this computer.",
        rows.collect(),
    )
}

fn permission_options(current: Access, on_change: &OnChange) -> Div {
    segmented(Access::ALL.into_iter().map(|access| {
        option_button(
            ("access", access as usize),
            access == current,
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(access.icon().render(13., access.color()))
                .child(access.name()),
        )
        .debug_selector(|| format!("access-{}", access.name()))
        .on_click(on_pick(on_change, Change::Access(access)))
        .into_any_element()
    }))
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

fn appearance_section(
    themes: &ThemeSettings,
    text_size: TextSize,
    quota: ComposerQuota,
    on_change: &OnChange,
) -> Div {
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
        "",
        vec![
            row("Theme", mode_detail, segmented(modes)),
            row(
                theme_label,
                "Includes the VS Code and Zed themes you have installed.",
                theme_dropdown(themes, on_change),
            ),
            row("Window", glass_detail, segmented(glass_options)),
            row(
                "Text size",
                "Messages, code and the message box.",
                text_sizes(text_size, on_change),
            ),
            row(
                "Show quota above composer",
                "See how much of your session and weekly limits you have left.",
                switch_button(
                    "composer-quota",
                    quota == ComposerQuota::Shown,
                    on_change,
                    Change::ComposerQuota,
                ),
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
                move |bounds, (), window, cx| effort::paint_levels(bounds, &colors, window, cx),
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
        "The colors that fill the effort slider, and the lines that run through it.",
        vec![
            wide_row("Palette", segmented(presets.chain(custom_option))),
            wide_row("Preview", preview),
            wide_row(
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
                                    .child(div().flex_1().child(TextBox::new(&settings.color_hex))),
                            ),
                    ),
            ),
        ],
    )
}

fn wallpaper_section(settings: &Settings, on_change: &OnChange) -> Div {
    let wallpaper_settings = settings.wallpaper_settings;
    let picture_row = row(
        "Picture",
        settings.wallpaper.clone().unwrap_or("None".into()),
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(settings.wallpaper.is_some(), |buttons| {
                buttons.child(
                    ui::text_button("remove-wallpaper", "Remove").on_click(on_pick(
                        on_change,
                        Change::Wallpaper(WallpaperChange::Remove),
                    )),
                )
            })
            .child(
                ui::pill_button("choose-wallpaper", None, "Choose picture").on_click(on_pick(
                    on_change,
                    Change::Wallpaper(WallpaperChange::Choose),
                )),
            ),
    );
    let switched = |settings| Change::Wallpaper(WallpaperChange::Settings(settings));
    let in_chats_row = settings.wallpaper.as_ref().map(|_| {
        row(
            "Show in chats",
            "The same picture behind every chat.",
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
    let dither_row = row(
        "Draw it in dots",
        "",
        switch_button(
            "dither",
            wallpaper_settings.dither,
            on_change,
            switched(WallpaperSettings {
                dither: !wallpaper_settings.dither,
                ..wallpaper_settings
            }),
        ),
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
                        switched(slider.apply(wallpaper_settings, next_value)),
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

fn key_label(binding: impl Into<SharedString>) -> Div {
    div()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .child(binding.into())
}

fn shortcut_line() -> Div {
    div()
        .min_h(px(42.))
        .py(px(6.))
        .flex()
        .flex_col()
        .justify_center()
        .border_b_1()
        .border_color(theme::divider())
}

fn shortcut_row(id: keys::ShortcutId, state: &SettingsState, on_change: &OnChange) -> Div {
    let recording = state.recording.as_ref().filter(|r| r.target == id);
    let active = recording.is_some();
    let binding = if active {
        "Press keys…".into()
    } else {
        state.shortcuts.label(id)
    };
    let pill = option_button(("shortcut", id as usize), active, key_label(binding))
        .debug_selector(move || format!("shortcut-{id:?}"))
        .border_1()
        .border_color(if active {
            theme::accent()
        } else {
            theme::rule()
        })
        .on_click(on_pick(
            on_change,
            Change::Shortcut(ShortcutChange::Record(id)),
        ));
    let controls = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .when(state.shortcuts.is_custom(id), |controls| {
            controls.child(
                option_button(("reset", id as usize), false, div().child("Reset"))
                    .debug_selector(move || format!("reset-{id:?}"))
                    .on_click(on_pick(
                        on_change,
                        Change::Shortcut(ShortcutChange::Reset(id)),
                    )),
            )
        })
        .child(pill);
    shortcut_line()
        .child(row(id.description(), "", controls))
        .when_some(recording.and_then(|r| r.problem), |line, other| {
            line.child(
                div()
                    .debug_selector(|| "shortcut-conflict".into())
                    .text_size(px(12.))
                    .text_color(theme::orange())
                    .child(format!("Already used by {}", other.description())),
            )
        })
}

fn color_swatch(color: u32) -> Div {
    div().size(px(10.)).bg(rgb(color))
}

fn heading(title: &'static str, description: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .when(!description.is_empty(), |heading| {
            heading.child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::text_muted())
                    .child(description),
            )
        })
}

pub(crate) fn section(
    title: &'static str,
    description: &'static str,
    rows: Vec<AnyElement>,
) -> Div {
    let last = rows.len().saturating_sub(1);
    let rows = rows.into_iter().enumerate().map(|(index, row)| {
        div()
            .min_h(px(ROW_HEIGHT))
            .py(px(10.))
            .flex()
            .flex_col()
            .justify_center()
            .when(index < last, |row| {
                row.border_b_1().border_color(theme::divider())
            })
            .child(row)
    });
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(heading(title, description))
        .child(div().flex().flex_col().text_size(px(13.)).children(rows))
}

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

fn wide_row(title: &'static str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(label(title, ""))
        .child(control)
        .into_any_element()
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
        .tab_index(0)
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
                code: crate::code::CodePalette::for_appearance(Appearance::Dark),
            }]),
            choice: ThemeChoice {
                glass,
                ..ThemeChoice::default()
            },
            showing: Appearance::Dark,
            open: false,
            scroll: ScrollHandle::new(),
        };
        appearance_section(&themes, TextSize::Normal, ComposerQuota::Shown, on_change)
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
    fn permission_options_sit_side_by_side_at_page_width(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| {
            SettingsPreview(|on_change| {
                section(
                    "New threads",
                    "",
                    vec![row(
                        "Permission",
                        Access::Ask.detail(Provider::Claude),
                        permission_options(Access::Ask, on_change),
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
            "the options start at {tops:?}"
        );
    }
}
