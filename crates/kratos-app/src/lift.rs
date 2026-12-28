use std::{cell::RefCell, panic::Location, rc::Rc};

use gpui::{
    AnyElement, AnyView, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, Entity,
    EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Length, Pixels, Point,
    Position, Render, Size, Style, StyleRefinement, Styled as _, Subscription, TextStyleRefinement,
    Window, relative, size,
};

use crate::motion::Held;

type Draw = Rc<dyn Fn(Motion, &mut Window, &mut App) -> AnyElement>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Motion {
    Moving,
    #[default]
    AtRest,
}

impl Motion {
    pub(crate) fn at(progress: f32) -> Self {
        if progress > 0. && progress < 1. {
            Self::Moving
        } else {
            Self::AtRest
        }
    }

    pub(crate) fn fill<V: Render>(self, view: &Entity<V>, window: &Window) -> AnyElement {
        match self {
            Self::AtRest if keeps_pictures(window) => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Self::AtRest | Self::Moving => view.clone().into_any_element(),
        }
    }
}

#[cfg(not(test))]
fn keeps_pictures(window: &Window) -> bool {
    !window.is_a11y_active()
}

#[cfg(test)]
fn keeps_pictures(_: &Window) -> bool {
    in_tests::KEEPS.get()
}

#[cfg(test)]
pub(crate) mod in_tests {
    use std::cell::Cell;

    thread_local! {
        pub(super) static KEEPS: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) struct KeepingPictures(());

    pub(crate) fn keep_pictures() -> KeepingPictures {
        KEEPS.set(true);
        KeepingPictures(())
    }

    impl Drop for KeepingPictures {
        fn drop(&mut self) {
            KEEPS.set(false);
        }
    }
}

#[derive(Clone)]
struct Lifted {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    text: TextStyleRefinement,
    held: Held,
    draw: Draw,
}

impl Lifted {
    fn place(&self, motion: Motion, window: &mut Window, cx: &mut App) -> AnyElement {
        self.held.around(|| {
            window.with_text_style(Some(self.text.clone()), |window| {
                window.with_content_mask(Some(self.mask), |window| {
                    let mut element = (self.draw)(motion, window, cx);
                    element.layout_as_root(self.bounds.size.into(), window, cx);
                    element.prepaint_at(self.bounds.origin, window, cx);
                    element
                })
            })
        })
    }
}

fn text_here(window: &Window) -> TextStyleRefinement {
    let style = window.text_style();
    TextStyleRefinement {
        color: Some(style.color),
        font_family: Some(style.font_family),
        font_size: Some(style.font_size),
        font_weight: Some(style.font_weight),
        line_height: Some(style.line_height),
        ..TextStyleRefinement::default()
    }
}

#[derive(Clone, Default)]
pub(crate) struct Layer {
    lifted: Rc<RefCell<Vec<Lifted>>>,
    typed_in: Rc<RefCell<Vec<TypedIn>>>,
}

struct TypedIn {
    text: EntityId,
    _changes: Subscription,
}

struct StandIn(EntityId);

pub(crate) fn redraw_only_on_changes<T: 'static>(text: &Entity<T>, window: &Window, cx: &mut App) {
    let Some(layer) = LAYER.with_borrow(Clone::clone) else {
        return;
    };
    let view = window.current_view();
    layer.typed_in.borrow_mut().push(TypedIn {
        text: text.entity_id(),
        _changes: cx.observe(text, move |_, cx| cx.notify(view)),
    });
}

thread_local! {
    static LAYER: RefCell<Option<Layer>> = const { RefCell::new(None) };
}

impl Layer {
    pub(crate) fn under(&self, content: AnyElement) -> impl IntoElement + use<> {
        Under {
            layer: self.clone(),
            content,
        }
    }

    pub(crate) fn show(&self, motion: Motion) -> impl IntoElement + use<> {
        Shown {
            layer: self.clone(),
            motion,
        }
    }
}

impl Element for StandIn {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) {
        window.set_view_id(self.0);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

impl IntoElement for StandIn {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct Under {
    layer: Layer,
    content: AnyElement,
}

impl Element for Under {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.content.request_layout(window, cx), ())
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
        self.layer.lifted.borrow_mut().clear();
        self.layer.typed_in.borrow_mut().clear();
        let around = LAYER.replace(Some(self.layer.clone()));
        self.content.prepaint(window, cx);
        LAYER.set(around);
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
        self.content.paint(window, cx);
    }
}

impl IntoElement for Under {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct Shown {
    layer: Layer,
    motion: Motion,
}

impl Element for Shown {
    type RequestLayoutState = ();
    type PrepaintState = Vec<(ContentMask<Pixels>, AnyElement)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        for typed_in in self.layer.typed_in.borrow().iter() {
            let mut stand_in = StandIn(typed_in.text).into_any_element();
            stand_in.prepaint_as_root(Point::default(), AvailableSpace::min_size(), window, cx);
        }
        let lifted = self.layer.lifted.borrow().clone();
        lifted
            .iter()
            .map(|lifted| (lifted.mask, lifted.place(self.motion, window, cx)))
            .collect()
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        placed: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (mask, element) in placed {
            window.with_content_mask(Some(*mask), |window| element.paint(window, cx));
        }
    }
}

impl IntoElement for Shown {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

pub(crate) enum Tall {
    Exactly(Pixels),
    AsDrawn,
    Filling,
}

enum Room {
    Known(Size<Length>),
    AsDrawn(AnyView),
}

pub(crate) struct Lift {
    room: Room,
    draw: Draw,
}

pub(crate) fn lift(
    room: Size<Pixels>,
    draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> Lift {
    Lift {
        room: Room::Known(size(room.width.into(), room.height.into())),
        draw: Rc::new(move |_, window, cx| draw(window, cx)),
    }
}

pub(crate) fn lift_across(
    height: Pixels,
    draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> Lift {
    Lift {
        room: Room::Known(size(relative(1.).into(), height.into())),
        draw: Rc::new(move |_, window, cx| draw(window, cx)),
    }
}

pub(crate) fn lift_view<V: Render>(view: &Entity<V>, tall: Tall) -> Lift {
    let across = |height: Length| Room::Known(size(relative(1.).into(), height));
    let room = match tall {
        Tall::Exactly(height) => across(height.into()),
        Tall::Filling => across(relative(1.).into()),
        Tall::AsDrawn => Room::AsDrawn(view.clone().into()),
    };
    let view = view.clone();
    Lift {
        room,
        draw: Rc::new(move |motion, window, _| motion.fill(&view, window)),
    }
}

impl Room {
    fn size(&self, window: &mut Window, cx: &mut App) -> Size<Length> {
        match self {
            Self::Known(size) => *size,
            Self::AsDrawn(view) => {
                let mut drawn = view.clone().into_any_element();
                let natural = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                let height = drawn.layout_as_root(natural, window, cx).height;
                size(relative(1.).into(), height.into())
            }
        }
    }
}

impl Element for Lift {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: self.room.size(window, cx),
            flex_shrink: 0.,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let lifted = Lifted {
            bounds,
            mask: window.content_mask(),
            text: text_here(window),
            held: Held::now(),
            draw: self.draw.clone(),
        };
        let Some(layer) = LAYER.with_borrow(Clone::clone) else {
            return Some(lifted.place(Motion::Moving, window, cx));
        };
        layer.lifted.borrow_mut().push(lifted);
        None
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        here: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(element) = here {
            element.paint(window, cx);
        }
    }
}

impl IntoElement for Lift {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
