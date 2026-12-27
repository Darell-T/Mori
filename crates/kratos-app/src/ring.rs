use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    Bounds, IntoElement, PathBuilder, Pixels, Point, Rgba, Styled, Window, canvas, point, px,
};

use crate::theme;

const SIZE: f32 = 12.;
const STROKE: f32 = 1.75;

fn track() -> Rgba {
    theme::ink(0.16)
}

pub(crate) fn context_ring(used: f32) -> impl IntoElement {
    let used = used.clamp(0., 1.);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(bounds, used, window),
    )
    .size(px(SIZE))
    .flex_none()
}

fn fill(used: f32) -> Rgba {
    if used >= 0.9 {
        theme::coral()
    } else if used >= 0.75 {
        theme::accent()
    } else {
        theme::text_soft()
    }
}

fn paint(bounds: Bounds<Pixels>, used: f32, window: &mut Window) {
    let center = bounds.center();
    let radius = (SIZE - STROKE) / 2.;
    stroke_arc(center, radius, STROKE, 0., 1., track(), window);
    if used > 0. {
        stroke_arc(center, radius, STROKE, 0., used, fill(used), window);
    }
}

fn stroke_arc(
    center: Point<Pixels>,
    radius: f32,
    stroke: f32,
    start: f32,
    end: f32,
    color: Rgba,
    window: &mut Window,
) {
    let mut path = PathBuilder::stroke(px(stroke));
    let radii = point(px(radius), px(radius));
    let sweep = end - start;
    path.move_to(on_circle(center, radius, start));
    if sweep >= 1. {
        path.arc_to(
            radii,
            px(0.),
            false,
            true,
            on_circle(center, radius, start + 0.5),
        );
        path.arc_to(radii, px(0.), false, true, on_circle(center, radius, start));
    } else {
        path.arc_to(
            radii,
            px(0.),
            sweep > 0.5,
            true,
            on_circle(center, radius, end),
        );
    }
    if let Ok(path) = path.build() {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::PaintedPath);
        window.paint_path(path, color);
    }
}

fn on_circle(center: Point<Pixels>, radius: f32, fraction: f32) -> Point<Pixels> {
    let angle = fraction * TAU - FRAC_PI_2;
    point(
        center.x + px(radius * angle.cos()),
        center.y + px(radius * angle.sin()),
    )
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

    fn close(a: Point<Pixels>, b: (f32, f32)) -> bool {
        (f32::from(a.x) - b.0).abs() < 1e-4 && (f32::from(a.y) - b.1).abs() < 1e-4
    }

    #[test]
    fn the_ring_fills_clockwise_from_the_top() {
        let center = point(px(0.), px(0.));
        assert!(
            close(on_circle(center, 5., 0.), (0., -5.)),
            "starts at the top"
        );
        assert!(
            close(on_circle(center, 5., 0.25), (5., 0.)),
            "a quarter is on the right"
        );
        assert!(
            close(on_circle(center, 5., 0.5), (0., 5.)),
            "half is at the bottom"
        );
        assert!(
            close(on_circle(center, 5., 0.75), (-5., 0.)),
            "three quarters is on the left"
        );
    }
}
