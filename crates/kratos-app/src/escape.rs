use std::rc::Rc;

use gpui::{
    Action as _, AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, MouseDownEvent, Pixels, Subscription, Window,
};

use crate::keys::BackToTyping;

pub(crate) type Dismiss = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

pub(crate) fn closes_on_escape(
    id: impl Into<ElementId>,
    dismiss: Dismiss,
    popup: impl IntoElement,
) -> ClosesOnEscape {
    ClosesOnEscape {
        id: id.into(),
        dismiss,
        popup: popup.into_any_element(),
    }
}

pub(crate) struct ClosesOnEscape {
    id: ElementId,
    dismiss: Dismiss,
    popup: AnyElement,
}

pub(crate) fn back_to_typing(window: &mut Window, cx: &mut App) {
    window.dispatch_action(BackToTyping.boxed_clone(), cx);
}

fn listen(dismiss: Dismiss, window: &Window, cx: &mut App) -> Subscription {
    let shown_in = window.window_handle();
    cx.intercept_keystrokes(move |event, window, cx| {
        let is_escape = event.keystroke.key == "escape" && !event.keystroke.modifiers.modified();
        if is_escape && window.window_handle() == shown_in {
            dismiss(&MouseDownEvent::default(), window, cx);
            back_to_typing(window, cx);
            cx.stop_propagation();
        }
    })
}

impl Element for ClosesOnEscape {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        (self.popup.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let dismiss = self.dismiss.clone();
        window.with_optional_element_state(id, |before: Option<Option<Subscription>>, window| {
            let listening = before
                .flatten()
                .unwrap_or_else(|| listen(dismiss, window, cx));
            ((), Some(listening))
        });
        self.popup.prepaint(window, cx);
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
        self.popup.paint(window, cx);
    }
}

impl IntoElement for ClosesOnEscape {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
