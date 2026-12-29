use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, BoxShadow, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Point, Size, StatefulInteractiveElement as _, Styled, div, point, px, relative,
};
use gpui_base::input::TextareaState;

use crate::{
    assets::Icon,
    composer::{ComposerControls, composer},
    connect::ConnectAgents,
    environment::Environment,
    home_tips::Tip,
    theme::{self, Backing},
    ui::{WindowAction, hint},
};

const COMPOSER_WIDTH: f32 = 736.;
const HORIZONTAL_PADDING: f32 = 34.;
pub(crate) const MAX_PANEL_WIDTH: f32 = COMPOSER_WIDTH + HORIZONTAL_PADDING * 2.;
const SPACE_ABOVE: f32 = 0.42;
const GAP_BELOW_CARDS: f32 = 16.;
const GAP_BELOW_WELCOME: f32 = 22.;
const GAP_BELOW_ALERT: f32 = 8.;
const MIN_BOTTOM_PADDING: f32 = 20.;
const HALO_BLUR: f32 = 32.;
const HALO_STRENGTH: f32 = 0.66;

pub(crate) enum HomeTop {
    Connect(Entity<ConnectAgents>),
    Welcome(Welcome),
}

pub(crate) struct Welcome {
    pub(crate) tip: &'static Tip,
    pub(crate) keys: Vec<String>,
    pub(crate) backing: Backing,
    pub(crate) next_tip: WindowAction,
}

pub(crate) fn wallpaper_focus(panel: Size<Pixels>) -> Point<Pixels> {
    point(panel.width / 2., panel.height / 2.)
}

pub(crate) fn home(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    (top, environment): (HomeTop, Entity<Environment>),
    alert: Option<AnyElement>,
    backdrop_dim: f32,
) -> impl IntoElement {
    let header = match top {
        HomeTop::Connect(connect) => div()
            .flex()
            .flex_col()
            .child(connect)
            .child(div().h(px(GAP_BELOW_CARDS)))
            .into_any_element(),
        HomeTop::Welcome(welcome) => welcome_header(welcome).into_any_element(),
    };
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .px(px(HORIZONTAL_PADDING))
        .pb(px(MIN_BOTTOM_PADDING))
        .child(div().h(relative(SPACE_ABOVE)))
        .child(
            div()
                .relative()
                .flex_none()
                .w_full()
                .max_w(px(COMPOSER_WIDTH))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(relative(1.))
                        .flex()
                        .flex_col()
                        .child(header)
                        .children(alert.map(|alert| div().pb(px(GAP_BELOW_ALERT)).child(alert))),
                )
                .child(composer(message, controls, environment, backdrop_dim)),
        )
}

fn welcome_header(welcome: Welcome) -> impl IntoElement {
    let mint = theme::dark_or_light(0x48C78E, 0x1E9E68);
    div()
        .debug_selector(|| "home-welcome".to_owned())
        .w_full()
        .pb(px(GAP_BELOW_WELCOME))
        .flex()
        .justify_center()
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .when(welcome.backing == Backing::Picture, |header| {
                    header.child(halo())
                })
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .child(Icon::MORI_MARK.render_sized(29., 20., mint))
                        .child(
                            div()
                                .text_size(px(21.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child("mori"),
                        ),
                )
                .child(tip_line(welcome)),
        )
}

fn halo() -> impl IntoElement {
    let shade = theme::with_alpha(theme::current().background, HALO_STRENGTH);
    div()
        .absolute()
        .inset_0()
        .rounded_full()
        .shadow(vec![BoxShadow {
            color: shade.into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(HALO_BLUR),
            spread_radius: px(HALO_BLUR / 4.),
            inset: false,
        }])
}

fn tip_line(welcome: Welcome) -> impl IntoElement {
    let Welcome {
        tip,
        keys,
        next_tip,
        backing,
    } = welcome;
    let (resting, pointed) = match backing {
        Backing::Glass => (theme::text_muted(), theme::text_soft()),
        Backing::Picture => (theme::text_soft(), theme::text()),
    };
    div()
        .id("home-tip")
        .debug_selector(|| "home-tip".to_owned())
        .relative()
        .px(px(8.))
        .py(px(2.))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(resting)
        .cursor_pointer()
        .hover(move |line| line.text_color(pointed))
        .tooltip(hint("Next tip"))
        .on_click(move |_, window, cx| next_tip(window, cx))
        .child(tip.words)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .children(keys.into_iter().map(keycap)),
        )
}

fn keycap(label: String) -> impl IntoElement {
    div()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.14))
        .bg(theme::ink(0.06))
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_soft())
        .child(label)
}
