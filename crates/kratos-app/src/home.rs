use gpui::{
    AnyElement, Entity, IntoElement, ParentElement, Pixels, Point, Size, Styled, div, point, px,
    relative,
};
use gpui_base::input::TextareaState;

use crate::{
    block_row::{self, BlockRow},
    composer::{ComposerControls, composer},
    connect::ConnectAgents,
    environment::Environment,
    lift::{Tall, lift_view},
};

const COMPOSER_WIDTH: f32 = 720.;
const HORIZONTAL_PADDING: f32 = 34.;
pub(crate) const MAX_PANEL_WIDTH: f32 = COMPOSER_WIDTH + HORIZONTAL_PADDING * 2.;
const WALLPAPER_FOCUS_Y_OFFSET: f32 = 176.;
const SPACE_ABOVE: f32 = 0.42;
const GAP_BELOW_CARDS: f32 = 16.;
const GAP_BELOW_ALERT: f32 = 8.;
const MIN_BOTTOM_PADDING: f32 = 20.;

pub(crate) fn wallpaper_focus(panel: Size<Pixels>) -> Point<Pixels> {
    point(
        panel.width / 2.,
        panel.height / 2. - px(WALLPAPER_FOCUS_Y_OFFSET),
    )
}

pub(crate) fn home(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    (connect, blocks, environment): (Entity<ConnectAgents>, Entity<BlockRow>, Entity<Environment>),
    alert: Option<AnyElement>,
    backdrop_dim: f32,
) -> impl IntoElement {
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
                        .child(connect)
                        .child(div().h(px(GAP_BELOW_CARDS)))
                        .children(alert.map(|alert| div().pb(px(GAP_BELOW_ALERT)).child(alert)))
                        .child(lift_view(&blocks, Tall::Exactly(px(block_row::ROOM)))),
                )
                .child(composer(message, controls, environment, backdrop_dim)),
        )
}
