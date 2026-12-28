use std::{
    cell::RefCell,
    iter::once,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, EntityId, GlobalElementId,
    Hitbox, HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, RenderOnce,
    ScrollWheelEvent, Stateful, StatefulInteractiveElement as _, Window,
};

use super::{Glide, Turned, instant};

const GESTURE: Duration = Duration::from_millis(150);
const LEAST_LEFT_OVER: f32 = 0.01;

thread_local! {
    static HOLDING: RefCell<Vec<Glide>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone)]
pub(crate) struct Held(Vec<Glide>);

impl Held {
    pub(crate) fn now() -> Self {
        Self(HOLDING.with_borrow(Clone::clone))
    }

    pub(crate) fn around<R>(&self, act: impl FnOnce() -> R) -> R {
        let outside = HOLDING.replace(self.0.clone());
        let done = act();
        HOLDING.set(outside);
        done
    }
}

#[derive(Default)]
pub(super) struct Nested {
    boxes: Vec<InnerBox>,
    gesture: Gesture,
}

struct InnerBox {
    hitbox: Hitbox,
    link: Link,
}

#[derive(Clone)]
struct Link {
    scroller: Scroller,
    glide: Glide,
    view: EntityId,
}

#[derive(Clone, PartialEq, Eq)]
enum Scroller {
    Outer,
    Inner(GlobalElementId),
}

#[derive(Default)]
enum Gesture {
    #[default]
    Over,
    Moved {
        scroller: Scroller,
        at: Instant,
    },
}

impl Gesture {
    fn first_asked(&self, links: &[Link]) -> usize {
        match self {
            Self::Moved { scroller, at } if instant().saturating_duration_since(*at) < GESTURE => {
                links
                    .iter()
                    .position(|link| link.scroller == *scroller)
                    .unwrap_or(0)
            }
            Self::Over | Self::Moved { .. } => 0,
        }
    }
}

impl Glide {
    pub(crate) fn holding(&self, inside: impl IntoElement) -> Holding {
        Holding {
            glide: self.clone(),
            inside: inside.into_any_element(),
        }
    }

    pub(crate) fn forget_boxes_in(&self, view: EntityId) {
        let boxes = &mut self.nested.borrow_mut().boxes;
        boxes.retain(|known| known.link.view != view);
    }

    fn remember_box(&self, inner: InnerBox) {
        let boxes = &mut self.nested.borrow_mut().boxes;
        boxes.retain(|known| known.link.scroller != inner.link.scroller);
        boxes.push(inner);
    }

    pub(super) fn takes_wheel(
        &self,
        turned: Turned,
        (own, view): (&Hitbox, EntityId),
        window: &Window,
        cx: &mut App,
    ) -> bool {
        let inner = self.boxes_under_pointer(window);
        if inner.is_empty() && !own.should_handle_scroll(window) {
            return false;
        }
        let outer = Link {
            scroller: Scroller::Outer,
            glide: self.clone(),
            view,
        };
        let links: Vec<Link> = inner.into_iter().chain(once(outer)).collect();
        let first = self.nested.borrow().gesture.first_asked(&links);
        if let Some(scroller) = share(turned, &links[first..], cx) {
            self.nested.borrow_mut().gesture = Gesture::Moved {
                scroller,
                at: instant(),
            };
        }
        true
    }

    fn boxes_under_pointer(&self, window: &Window) -> Vec<Link> {
        let nested = self.nested.borrow();
        let innermost_first = nested.boxes.iter().rev();
        innermost_first
            .filter(|inner| inner.hitbox.should_handle_scroll(window))
            .map(|inner| inner.link.clone())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn box_inside(&self, name: &str) -> Option<(Bounds<Pixels>, f32)> {
        let nested = self.nested.borrow();
        nested.boxes.iter().find_map(|inner| {
            let Scroller::Inner(id) = &inner.link.scroller else {
                return None;
            };
            let scrolled = -f32::from(inner.link.glide.handle.offset().y);
            id.to_string()
                .contains(name)
                .then_some((inner.hitbox.bounds, scrolled))
        })
    }
}

fn share(turned: Turned, links: &[Link], cx: &mut App) -> Option<Scroller> {
    let mut left = turned.by;
    let mut last_moved = None;
    for link in links {
        let left_over = link.glide.take(Turned { by: left, ..turned });
        cx.notify(link.view);
        if left_over != left {
            last_moved = Some(link.scroller.clone());
        }
        left = left_over;
        if left.abs() < LEAST_LEFT_OVER {
            break;
        }
    }
    last_moved
}

pub(crate) struct Holding {
    glide: Glide,
    inside: AnyElement,
}

impl Element for Holding {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.inside.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        HOLDING.with_borrow_mut(|holding| holding.push(self.glide.clone()));
        self.inside.prepaint(window, cx);
        HOLDING.with_borrow_mut(Vec::pop);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inside.paint(window, cx);
    }
}

impl IntoElement for Holding {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    Scrolls,
    Nothing,
}

#[derive(IntoElement)]
pub(crate) struct Inner {
    body: Stateful<Div>,
    room: Room,
}

pub(crate) fn scrolls_inside(body: Stateful<Div>) -> Inner {
    Inner {
        body,
        room: Room::Scrolls,
    }
}

pub(crate) fn passes_scroll_on(body: Stateful<Div>) -> Inner {
    Inner {
        body,
        room: Room::Nothing,
    }
}

impl RenderOnce for Inner {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let id = self.body.id().unwrap_or_else(|| "inner-scroll".into());
        let (id, glide) = window.with_global_id(id, |id, window| {
            window.with_element_state(id, |known: Option<Glide>, _| {
                let glide = known.unwrap_or_else(Glide::new);
                ((id.clone(), glide.clone()), glide)
            })
        });
        let body = match self.room {
            Room::Scrolls => self.body.track_scroll(&glide.handle),
            Room::Nothing => self.body,
        };
        InnerPart {
            id,
            glide,
            room: self.room,
            body: body.into_any_element(),
        }
    }
}

struct InnerPart {
    id: GlobalElementId,
    glide: Glide,
    room: Room,
    body: AnyElement,
}

impl InnerPart {
    fn keep_sideways_scroll(&self, hitbox: &Hitbox, window: &mut Window) {
        let (glide, hitbox) = (self.glide.clone(), hitbox.clone());
        let line_height = window.line_height();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            let delta = event.delta.pixel_delta(line_height);
            let scrolls_sideways =
                delta.x.abs() > delta.y.abs() && glide.handle.max_offset().x > Pixels::ZERO;
            if phase == DispatchPhase::Bubble
                && scrolls_sideways
                && hitbox.should_handle_scroll(window)
            {
                cx.stop_propagation();
            }
        });
    }
}

impl Element for InnerPart {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.body.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let behavior = match self.room {
            Room::Scrolls => HitboxBehavior::Normal,
            Room::Nothing => HitboxBehavior::BlockMouse,
        };
        let hitbox = window.insert_hitbox(bounds, behavior);
        if let Some(outer) = HOLDING.with_borrow(|holding| holding.last().cloned()) {
            outer.remember_box(InnerBox {
                hitbox: hitbox.clone(),
                link: Link {
                    scroller: Scroller::Inner(self.id.clone()),
                    glide: self.glide.clone(),
                    view: window.current_view(),
                },
            });
        }
        self.glide.step(window);
        self.body.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.keep_sideways_scroll(hitbox, window);
        self.body.paint(window, cx);
    }
}

impl IntoElement for InnerPart {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
