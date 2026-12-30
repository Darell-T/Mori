use gpui::{
    Bounds, CursorStyle, Entity, Hitbox, HitboxBehavior, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Styled,
    Window, canvas, div, fill, point, px, size,
};

use crate::{motion::Glide, theme};

const EDGE: f32 = 4.;
const WIDTH: f32 = 10.;
const VERTICAL_MARGIN: f32 = 6.;
const THUMB_WIDTH: f32 = 5.;
const ACTIVE_WIDTH: f32 = 6.;
const SHORTEST_THUMB: f32 = 28.;

type Held = Entity<Option<f32>>;

#[derive(Clone, Copy)]
struct Track {
    bounds: Bounds<Pixels>,
    max_y: f32,
    thumb_top: f32,
    thumb_height: f32,
}

impl Track {
    fn of(glide: &Glide, bounds: Bounds<Pixels>) -> Option<Self> {
        let max_y = f32::from(glide.handle.max_offset().y);
        let view_height = f32::from(glide.handle.bounds().size.height);
        let height = f32::from(bounds.size.height);
        if max_y <= 1. || view_height <= 0. || height <= 0. {
            return None;
        }
        let thumb_height = (height * view_height / (view_height + max_y))
            .max(SHORTEST_THUMB)
            .min(height);
        let ratio = (-f32::from(glide.handle.offset().y) / max_y).clamp(0., 1.);
        Some(Self {
            bounds,
            max_y,
            thumb_top: (height - thumb_height) * ratio,
            thumb_height,
        })
    }

    fn grab_at(&self, y: Pixels) -> f32 {
        let along = f32::from(y - self.bounds.top());
        let into_thumb = along - self.thumb_top;
        if (0. ..=self.thumb_height).contains(&into_thumb) {
            into_thumb
        } else {
            along / f32::from(self.bounds.size.height) * self.thumb_height
        }
    }

    fn scrolled_to(&self, y: Pixels, grab: f32) -> f32 {
        let room = (f32::from(self.bounds.size.height) - self.thumb_height).max(1.);
        let thumb_top = f32::from(y - self.bounds.top()) - grab;
        (thumb_top / room).clamp(0., 1.) * self.max_y
    }

    fn paint(&self, is_active: bool, window: &mut Window) {
        let (width, ink) = if is_active {
            (ACTIVE_WIDTH, 0.5)
        } else {
            (THUMB_WIDTH, 0.3)
        };
        let mut pill = |top: f32, height: Pixels, ink: f32| {
            let origin = point(self.bounds.right() - px(width), self.bounds.top() + px(top));
            let pill = Bounds::new(origin, size(px(width), height));
            window.paint_quad(fill(pill, theme::ink(ink)).corner_radii(px(width / 2.)));
        };
        if is_active {
            pill(0., self.bounds.size.height, 0.08);
        }
        pill(self.thumb_top, px(self.thumb_height), ink);
    }

    fn on_press(self, glide: Glide, hitbox: Hitbox, held: Held, window: &mut Window) {
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if !phase.bubble() || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                return;
            }
            let grab = self.grab_at(event.position.y);
            glide.drag_to(self.scrolled_to(event.position.y, grab));
            held.write(cx, Some(grab));
            cx.stop_propagation();
        });
    }

    fn on_move(self, glide: Glide, hitbox: Hitbox, held: Held, window: &mut Window) {
        let view = window.current_view();
        let was_hovered = hitbox.is_hovered(window);
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if !phase.capture() {
                return;
            }
            match *held.read(cx) {
                Some(grab) if event.pressed_button == Some(MouseButton::Left) => {
                    glide.drag_to(self.scrolled_to(event.position.y, grab));
                    cx.notify(view);
                }
                Some(_) => held.write(cx, None),
                None if hitbox.is_hovered(window) != was_hovered => cx.notify(view),
                None => {}
            }
        });
    }
}

fn on_release(held: Held, window: &mut Window) {
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase.capture() && event.button == MouseButton::Left && held.read(cx).is_some() {
            held.write(cx, None);
        }
    });
}

pub(crate) fn chat_scrollbar(glide: &Glide) -> impl IntoElement + use<> {
    let glide = glide.clone();
    div()
        .absolute()
        .top(px(VERTICAL_MARGIN))
        .bottom(px(VERTICAL_MARGIN))
        .right(px(EDGE))
        .w(px(WIDTH))
        .debug_selector(|| "chat-scrollbar".to_owned())
        .child(
            canvas(
                |bounds, window, cx| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    let held: Held = window.use_keyed_state("chat-scrollbar", cx, |_, _| None);
                    (hitbox, held)
                },
                move |bounds, (hitbox, held), window, cx| {
                    let Some(track) = Track::of(&glide, bounds) else {
                        return;
                    };
                    let is_active = held.read(cx).is_some() || hitbox.is_hovered(window);
                    track.paint(is_active, window);
                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                    track.on_press(glide.clone(), hitbox.clone(), held.clone(), window);
                    track.on_move(glide, hitbox, held.clone(), window);
                    on_release(held, window);
                },
            )
            .size_full(),
        )
}
