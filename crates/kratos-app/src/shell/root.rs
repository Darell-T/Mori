use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, Stateful, Styled as _, Window, div, px,
};

use super::{
    Overlay, RunMode, Shell, bind_commands,
    panes::{Coverage, FRAME_MARGIN},
    regions::{ChatOverComposer, Region, Regions},
};
use crate::{
    frost, keys,
    lift::Motion,
    motion::{self, Arrival},
    palette as command_palette, theme,
    threads::Place,
    title_bar::{self, WindowChrome, around_title_bar},
    wallpaper::Backdrop,
};

const PANEL_RADIUS: f32 = 12.;

impl EventEmitter<Region> for Shell {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Settling {
    Done,
    Due,
}

pub(crate) struct Root {
    shell: Entity<Shell>,
    regions: Regions,
    arrival: Arrival<(usize, Place)>,
    settling: Settling,
}

impl Root {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shell: impl FnOnce(&mut Window, &mut Context<Shell>) -> Shell,
    ) -> Self {
        let shell = cx.new(|cx| shell(window, cx));
        let regions = Regions::new(&shell, cx);
        cx.observe_in(&shell, window, |root, _, window, cx| {
            root.settle_soon(window, cx);
        })
        .detach();
        cx.subscribe(&shell, |root, _, region: &Region, cx| {
            root.regions.of(*region).changed(cx);
        })
        .detach();
        cx.observe_window_visibility(window, |root, window, cx| {
            motion::follow_visibility(window.visibility(), cx);
            root.shell.update(cx, |shell, cx| {
                shell.rest_the_caret(window, cx);
                shell.watch_git(cx);
            });
        })
        .detach();
        let screen = shell.read(cx).screen_in_front();
        let mut root = Self {
            shell,
            regions,
            arrival: Arrival::of(screen),
            settling: Settling::Done,
        };
        root.settle(window, cx);
        root
    }

    #[cfg(test)]
    pub(crate) fn shell(&self) -> &Entity<Shell> {
        &self.shell
    }

    fn settle_soon(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.settling == Settling::Due {
            return;
        }
        self.settling = Settling::Due;
        cx.defer_in(window, Self::settle);
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settling = Settling::Done;
        self.shell.update(cx, |shell, cx| shell.settle(window, cx));
        self.regions.all_changed(cx);
        cx.notify();
    }
}

#[cfg(test)]
pub(super) fn open_shell(
    cx: &mut gpui::TestAppContext,
    shell: impl FnOnce(&mut Window, &mut Context<Shell>) -> Shell,
) -> (Entity<Shell>, &mut gpui::VisualTestContext) {
    let (root, cx) = cx.add_window_view(|window, cx| Root::new(window, cx, shell));
    let shell = root.read_with(cx, |root, _| root.shell().clone());
    (shell, cx)
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::RootRender);
        let shell = self.shell.read(cx);
        let screen = shell.screen_in_front();
        let entering = match shell.mode {
            RunMode::Live => self.arrival.progress(screen, window, cx),
            RunMode::Test => 1.,
        };
        let regions = &self.regions;
        self.shell
            .update(cx, |shell, cx| shell.frame(regions, entering, window, cx))
    }
}

impl Shell {
    fn screen_in_front(&self) -> (usize, Place) {
        (self.tabs.front_index(), self.place())
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::ShellRender);
        self.sync_panes_folder(window, cx);
        self.keep_panel_tabs();
        self.place_terminal(cx);
        self.file_peek.update(cx, |peek, cx| {
            peek.look_in(&self.panes.folder, &self.code_style, cx);
        });
        self.settle_side_box(window, cx);
        self.settle_steering(window, cx);
        self.settle_dictation(window, cx);
        self.show_message_hints(window, cx);
        self.settle_question_box(window, cx);
        self.sync_pickers(cx);
        self.follow_active_chats(cx);
        self.watch_git(cx);
        self.watch_branch_pull(cx);
        self.backdrop = self.backdrop_now(window);
        self.make_wallpaper(cx);
        let behind_chat = self.backdrop.behind_chat();
        self.sync_live_lines(behind_chat, cx);
        self.sync_test_rows(behind_chat, cx);
        self.sync_review_menu(cx);
        self.sync_helpers(behind_chat, window, cx);
        for lifted in [self.live_line.entity_id(), self.side_live_line.entity_id()] {
            App::notify(cx, lifted);
        }
    }

    pub(super) fn draw_region(
        &mut self,
        region: Region,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let drawn = self.region(region, window, cx);
        if matches!(region, Region::Screen | Region::Column) {
            self.look_up_files(cx);
        }
        drawn
    }

    fn region(
        &mut self,
        region: Region,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match region {
            Region::TitleBar => {
                title_bar::title_bar(self.title_bar_props(window, cx)).into_any_element()
            }
            Region::Sidebar => {
                let width = self.sidebar_width(window);
                let sidebar = self.render_sidebar(width, cx);
                div().size_full().flex().child(sidebar).into_any_element()
            }
            Region::Backdrop => self.picture_behind(),
            Region::Screen => self.screen_over_picture(window, cx),
            Region::Composer => self.composer_over_picture(window, cx),
            Region::SessionCard => self.card_over_picture(window, cx),
            Region::Column => self.column(window, cx),
            Region::Overlay => self.overlay_on_top(window, cx),
        }
    }

    fn screen_over_picture(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let backing = self.backdrop.behind_chat();
        let frosted = match &self.backdrop {
            Backdrop::Chat(picture) => Some(picture.frosted()),
            Backdrop::Home(picture) => Some(picture.frosted()),
            Backdrop::Glass => None,
        };
        let screen = || theme::drawn_over(backing, || self.screen(window, cx));
        div()
            .relative()
            .size_full()
            .child(frost::over_picture(frosted, screen))
            .into_any_element()
    }

    fn composer_over_picture(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let backing = self.backdrop.behind_chat();
        let frosted = match &self.backdrop {
            Backdrop::Chat(picture) => Some(picture.frosted()),
            Backdrop::Home(picture) => Some(picture.frosted()),
            Backdrop::Glass => None,
        };
        let glide_y = self.composer_glide.offset_y();
        let composer = || theme::drawn_over(backing, || self.chat_composer(window, cx));
        div()
            .relative()
            .top(px(glide_y))
            .w_full()
            .children(frost::over_picture(frosted, composer))
            .into_any_element()
    }

    fn card_over_picture(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let backing = self.backdrop.behind_chat();
        let card = || theme::on_card(|| self.card_on_show(window, cx));
        div()
            .relative()
            .size_full()
            .children(theme::drawn_over(backing, card))
            .into_any_element()
    }

    fn picture_behind(&self) -> AnyElement {
        match self.backdrop.clone() {
            Backdrop::Glass => div().into_any_element(),
            Backdrop::Home(layer) => layer.render().into_any_element(),
            Backdrop::Chat(picture) => picture.render().into_any_element(),
        }
    }

    fn overlay_on_top(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        match &self.overlay {
            Overlay::Palette(palette) => command_palette::render(
                palette,
                &self.filtered_commands(cx),
                Self::callback(cx, Self::execute_command),
                Self::action(cx, Self::close_palette),
            )
            .into_any_element(),
            Overlay::Pictures(viewer) => crate::viewer::viewer(
                viewer,
                window.viewport_size(),
                &Self::callback(cx, Self::handle_viewer_action),
            ),
            Overlay::None | Overlay::ThreadMenu(_) | Overlay::Renaming(..) => {
                div().into_any_element()
            }
        }
    }

    fn frame(
        &mut self,
        regions: &Regions,
        entering: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let sidebar_shown = self.sidebar.progress(window);
        if self.mode == RunMode::Live && self.composer_glide.is_active() {
            self.composer_glide.advance(window, cx);
            regions.of(Region::Composer).changed(cx);
        }
        if self.mode == RunMode::Live && self.wallpaper.is_crossfading() {
            let finished = self.wallpaper.advance_crossfade(window, cx);
            Self::drop_pictures(finished, cx);
            self.backdrop = self.backdrop_now(window);
            regions.of(Region::Backdrop).changed(cx);
        }
        self.lay_out_panes(window, cx);
        let sidebar_width = self.sidebar_width(window);
        let covers_window = matches!(self.overlay, Overlay::Palette(_) | Overlay::Pictures(_));
        let chrome = if window.is_fullscreen() {
            WindowChrome::Fullscreen
        } else {
            WindowChrome::Windowed
        };
        let dragging = if cx.has_active_drag() {
            Motion::Moving
        } else {
            Motion::AtRest
        };
        let title_bar = regions.of(Region::TitleBar).draw(dragging, window);
        bind_commands(self.listening(cx), cx)
            .child(around_title_bar(chrome, title_bar))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar_shown > 0., |row| {
                        let sidebar = regions
                            .of(Region::Sidebar)
                            .draw(Motion::at(sidebar_shown), window);
                        row.child(sliding_sidebar(sidebar, sidebar_width, sidebar_shown))
                    })
                    .child(self.main_panel(
                        regions,
                        (sidebar_width * sidebar_shown, sidebar_shown),
                        entering,
                        window,
                        cx,
                    ))
                    .when(sidebar_shown >= 1., |row| {
                        row.child(self.sidebar_edge(sidebar_width, cx))
                    }),
            )
            .when(self.has_room_for_updates(window), |root| {
                root.child(
                    div()
                        .debug_selector(|| "updates".to_owned())
                        .absolute()
                        .top(px(title_bar::HEIGHT + 10.))
                        .right(px(FRAME_MARGIN + 10. + self.panes.covered_right))
                        .child(self.updates.clone()),
                )
            })
            .child(self.file_peek.clone())
            .when(covers_window, |root| {
                let overlay = regions.of(Region::Overlay).draw(Motion::AtRest, window);
                root.child(div().absolute().inset_0().child(overlay))
            })
    }

    fn listening(&self, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("shell")
            .key_context("Kratos")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::window_tint())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .on_action(cx.listener(|shell, _: &keys::BackToTyping, window, cx| {
                shell.back_to_typing(window, cx);
            }))
            .capture_action(cx.listener(|shell, _: &gpui_base::input::Copy, _, cx| {
                if shell.copy_selection(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|shell, _: &keys::CopySelection, _, cx| {
                shell.copy_selection(cx);
            }))
            .on_action(|_: &keys::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &keys::FocusPrevious, window, cx| window.focus_prev(cx))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                shell.on_key(event, window, cx);
            }))
            .child(Self::resize_follower(cx))
    }

    fn main_panel(
        &self,
        regions: &Regions,
        (sidebar_room, sidebar_shown): (f32, f32),
        entering: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let margin = FRAME_MARGIN * (1. - sidebar_shown);
        let viewport = window.viewport_size();
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .ml(px(margin))
            .mr(px(FRAME_MARGIN))
            .mb(px(FRAME_MARGIN))
            .rounded(px(PANEL_RADIUS))
            .border_1()
            .border_color(theme::ink(0.07))
            .overflow_hidden()
            .map(|panel| match self.backdrop {
                Backdrop::Glass => panel.bg(theme::glass()),
                Backdrop::Home(_) | Backdrop::Chat(_) => {
                    let picture = regions.of(Region::Backdrop).draw(Motion::AtRest, window);
                    panel.child(
                        div()
                            .absolute()
                            .left(px(-(sidebar_room + margin)))
                            .top(px(-title_bar::HEIGHT))
                            .w(viewport.width)
                            .h(viewport.height)
                            .child(picture),
                    )
                }
            })
            .child(self.with_panes(regions, entering, window, cx))
    }

    pub(super) fn screen_or_chat(
        &self,
        regions: &Regions,
        (entering, coverage): (f32, Coverage),
        window: &Window,
    ) -> AnyElement {
        let motion = match coverage {
            Coverage::InView => Motion::at(entering),
            Coverage::Covered => Motion::Moving,
        };
        let shown = match self.place() {
            Place::Thread(_) => ChatOverComposer {
                chat: (coverage == Coverage::InView).then(|| regions.of(Region::Screen).clone()),
                composer: regions.of(Region::Composer).clone(),
                motion,
            }
            .into_any_element(),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                regions.of(Region::Screen).draw(motion, window)
            }
        };
        let enter_y = if self.composer_glide.is_active() {
            0.
        } else {
            motion::SCREEN_ENTER_OFFSET_Y * (1. - entering)
        };
        div()
            .relative()
            .size_full()
            .opacity(entering)
            .top(px(enter_y))
            .child(shown)
            .into_any_element()
    }
}

fn sliding_sidebar(sidebar: AnyElement, width: f32, shown: f32) -> Div {
    div()
        .w(px(width * shown))
        .flex_none()
        .flex()
        .overflow_hidden()
        .opacity(shown)
        .child(
            div()
                .ml(px(-width * (1. - shown)))
                .w(px(width))
                .flex_none()
                .child(sidebar),
        )
}
