use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    App, Bounds, IntoElement, Pixels, Rgba, SharedString, Styled, TransformationMatrix, Window,
    canvas, px,
};

use crate::theme;

const SIZE: f32 = 12.;
const STROKE: f32 = 1.75;
const RADIUS: f32 = (SIZE - STROKE) / 2.;
const STEPS: u32 = 200;

pub(crate) fn track() -> Rgba {
    theme::ink(0.16)
}

pub(crate) fn context_ring(used: f32) -> impl IntoElement {
    let used = used.clamp(0., 1.);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| paint(bounds, used, window, cx),
    )
    .size(px(SIZE))
    .flex_none()
}

pub(crate) fn fill(used: f32) -> Rgba {
    if used >= 0.9 {
        theme::coral()
    } else if used >= 0.75 {
        theme::accent()
    } else {
        theme::text_soft()
    }
}

fn paint(bounds: Bounds<Pixels>, used: f32, window: &mut Window, cx: &App) {
    paint_arc(bounds, STEPS, track(), window, cx);
    if used > 0. {
        paint_arc(bounds, steps_filled(used), fill(used), window, cx);
    }
}

fn steps_filled(used: f32) -> u32 {
    ((used * STEPS as f32).round() as u32).clamp(1, STEPS)
}

fn paint_arc(bounds: Bounds<Pixels>, steps: u32, color: Rgba, window: &mut Window, cx: &App) {
    let name = SharedString::from(format!("context-ring-{steps}"));
    let picture = arc(steps);
    let upright = TransformationMatrix::unit();
    window
        .paint_svg(
            bounds,
            name,
            Some(picture.as_bytes()),
            upright,
            color.into(),
            cx,
        )
        .ok();
}

fn arc(steps: u32) -> String {
    let middle = SIZE / 2.;
    let line = if steps >= STEPS {
        format!(r#"<circle cx="{middle}" cy="{middle}" r="{RADIUS}"/>"#)
    } else {
        let filled = steps as f32 / STEPS as f32;
        let (from_x, from_y) = on_circle(0.);
        let (to_x, to_y) = on_circle(filled);
        let is_long = u8::from(filled > 0.5);
        format!(r#"<path d="M{from_x} {from_y}A{RADIUS} {RADIUS} 0 {is_long} 1 {to_x} {to_y}"/>"#)
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}" viewBox="0 0 {SIZE} {SIZE}" fill="none" stroke="black" stroke-width="{STROKE}">{line}</svg>"#
    )
}

fn on_circle(fraction: f32) -> (f32, f32) {
    let angle = fraction * TAU - FRAC_PI_2;
    let middle = SIZE / 2.;
    (middle + RADIUS * angle.cos(), middle + RADIUS * angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fill_turns_amber_at_three_quarters_and_coral_at_nine_tenths() {
        assert_eq!(fill(0.74), theme::text_soft());
        assert_eq!(fill(0.75), theme::accent());
        assert_eq!(fill(0.89), theme::accent());
        assert_eq!(fill(0.9), theme::coral());
    }

    #[test]
    fn the_ring_fills_clockwise_from_the_top() {
        let middle = SIZE / 2.;
        for (fraction, x, y, place) in [
            (0., 0., -RADIUS, "starts at the top"),
            (0.25, RADIUS, 0., "a quarter is on the right"),
            (0.5, 0., RADIUS, "half is at the bottom"),
            (0.75, -RADIUS, 0., "three quarters is on the left"),
        ] {
            let at = on_circle(fraction);
            assert!((at.0 - middle - x).abs() < 1e-4, "{place}: {at:?}");
            assert!((at.1 - middle - y).abs() < 1e-4, "{place}: {at:?}");
        }
    }

    #[test]
    fn a_little_use_still_shows_and_only_a_full_window_closes_the_ring() {
        assert_eq!(steps_filled(0.0001), 1);
        assert_eq!(steps_filled(1.), STEPS);
        assert!(arc(STEPS).contains("<circle"));
        assert!(arc(STEPS - 1).contains("<path"));
    }
}
