use std::{cell::RefCell, panic::Location, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window,
};

use super::{NearbyEntries, rows::Seen};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Spot {
    Entry(usize),
    Row(usize, usize),
}

#[derive(Clone, Default)]
pub(super) struct Laid(Rc<RefCell<Vec<(Spot, LayoutId)>>>);

impl Laid {
    pub(super) fn forget(&self) {
        self.0.borrow_mut().clear();
    }

    pub(super) fn take(&self, window: &mut Window) -> Seen {
        self.0
            .take()
            .into_iter()
            .map(|(spot, id)| (spot, window.layout_bounds(id).size.height.into()))
            .collect()
    }
}

pub(super) struct Tracked {
    content: AnyElement,
    spot: Spot,
    laid: Laid,
}

impl Tracked {
    pub(super) fn new(content: AnyElement, spot: Spot, laid: &Laid) -> Self {
        Self {
            content,
            spot,
            laid: laid.clone(),
        }
    }
}

pub(super) struct Settled {
    list: AnyElement,
    nearby: NearbyEntries,
}

impl Settled {
    pub(super) fn new(list: AnyElement, nearby: NearbyEntries) -> Self {
        Self { list, nearby }
    }
}

macro_rules! passes_through {
    ($element:ty, $content:ident, $on_layout:expr, $on_prepaint:expr) => {
        impl Element for $element {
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
                let id = self.$content.request_layout(window, cx);
                $on_layout(self, id);
                (id, ())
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
                $on_prepaint(self, window);
                self.$content.prepaint(window, cx);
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
                self.$content.paint(window, cx);
            }
        }

        impl IntoElement for $element {
            type Element = Self;

            fn into_element(self) -> Self::Element {
                self
            }
        }
    };
}

passes_through!(
    Tracked,
    content,
    |tracked: &Tracked, id| tracked.laid.0.borrow_mut().push((tracked.spot, id)),
    |_: &Tracked, _: &mut Window| {}
);

passes_through!(
    Settled,
    list,
    |_: &Settled, _| {},
    |settled: &Settled, window: &mut Window| settled.nearby.settle(window)
);
