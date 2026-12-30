use std::{cell::Cell, panic::Location, rc::Rc};

use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Context, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement as _, Pixels, Render,
    Size, Style, Styled as _, Window, div, point, px, relative, size,
};

use super::Shell;
use crate::lift::{Layer, Motion};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Region {
    TitleBar,
    Sidebar,
    Backdrop,
    Screen,
    Composer,
    SessionCard,
    Column,
    Overlay,
}

impl Region {
    pub(super) const ALL: [Self; 8] = [
        Self::TitleBar,
        Self::Sidebar,
        Self::Backdrop,
        Self::Screen,
        Self::Composer,
        Self::SessionCard,
        Self::Column,
        Self::Overlay,
    ];

    #[cfg(test)]
    fn counted(self) -> crate::perf::Counted {
        use crate::perf::Counted;
        match self {
            Self::TitleBar => Counted::TitleBarRender,
            Self::Sidebar => Counted::SidebarRender,
            Self::Backdrop => Counted::BackdropRender,
            Self::Screen => Counted::ScreenRender,
            Self::Composer => Counted::ComposerRender,
            Self::SessionCard => Counted::SessionCardRender,
            Self::Column => Counted::ColumnRender,
            Self::Overlay => Counted::OverlayRender,
        }
    }
}

#[derive(Default)]
struct Fit {
    offered: Cell<Size<Pixels>>,
    wanted: Cell<Pixels>,
    tries_left: Cell<usize>,
}

impl Fit {
    fn offer(&self, width: Pixels, tries_left: usize) -> Size<Pixels> {
        let offered = size(width, self.wanted.get());
        self.offered.set(offered);
        self.tries_left.set(tries_left);
        offered
    }

    fn is_right(&self) -> bool {
        self.offered.get().height == self.wanted.get() || self.tries_left.get() == 0
    }

    fn laid_out(
        &self,
        mut content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<LaidOut> {
        let width = AvailableSpace::Definite(self.offered.get().width);
        let size = content.layout_as_root(size(width, AvailableSpace::MaxContent), window, cx);
        self.wanted.set(size.height);
        self.is_right().then_some(LaidOut { content, size })
    }
}

struct LaidOut {
    content: AnyElement,
    size: Size<Pixels>,
}

pub(super) struct RegionView {
    shell: Entity<Shell>,
    region: Region,
    layer: Layer,
    fit: Rc<Fit>,
}

impl Render for RegionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::perf::count(self.region.counted());
        let region = self.region;
        let content = self
            .shell
            .update(cx, |shell, cx| shell.draw_region(region, window, cx));
        let content = match region {
            Region::Composer => {
                let fitting = self.fit.laid_out(content, window, cx);
                div().children(fitting).into_any_element()
            }
            _ => content,
        };
        self.layer.under(content)
    }
}

#[derive(Clone)]
pub(super) struct Mount {
    view: Entity<RegionView>,
    layer: Layer,
    fit: Rc<Fit>,
}

impl Mount {
    fn new(shell: &Entity<Shell>, region: Region, cx: &mut App) -> Self {
        let (layer, fit) = (Layer::default(), Rc::<Fit>::default());
        let view = cx.new(|_| RegionView {
            shell: shell.clone(),
            region,
            layer: layer.clone(),
            fit: fit.clone(),
        });
        Self { view, layer, fit }
    }

    pub(super) fn changed(&self, cx: &mut App) {
        cx.notify(self.view.entity_id());
    }

    pub(super) fn draw(&self, motion: Motion, window: &Window) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(motion.fill(&self.view, window))
            .child(self.layer.show(motion))
            .into_any_element()
    }

    fn place_view(
        &self,
        bounds: Bounds<Pixels>,
        motion: Motion,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let view = div().w_full().child(motion.fill(&self.view, window));
        place(view.h_full().into_any_element(), bounds, window, cx)
    }
}

fn place(
    mut element: AnyElement,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    element.layout_as_root(bounds.size.into(), window, cx);
    element.prepaint_at(bounds.origin, window, cx);
    element
}

pub(super) struct Regions([Mount; Region::ALL.len()]);

impl Regions {
    pub(super) fn new(shell: &Entity<Shell>, cx: &mut App) -> Self {
        Self(Region::ALL.map(|region| Mount::new(shell, region, cx)))
    }

    pub(super) fn of(&self, region: Region) -> &Mount {
        &self.0[region as usize]
    }

    pub(super) fn all_changed(&self, cx: &mut App) {
        for mount in &self.0 {
            mount.changed(cx);
        }
    }
}

const TRIES: usize = 3;

pub(super) struct ChatOverComposer {
    pub(super) chat: Option<Mount>,
    pub(super) composer: Mount,
    pub(super) composer_insets: (f32, f32),
    pub(super) motion: Motion,
}

impl ChatOverComposer {
    fn place_composer(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> (AnyElement, Pixels) {
        let (left, right) = self.composer_insets;
        let width = bounds.size.width - px(left + right);
        let mut tries_left = TRIES;
        loop {
            tries_left -= 1;
            let offered = self.composer.fit.offer(width, tries_left);
            let below = point(bounds.left() + px(left), bounds.bottom() - offered.height);
            let drawn = window.transact(|window| {
                let place = Bounds::new(below, offered);
                let composer = self.composer.place_view(place, self.motion, window, cx);
                self.composer.fit.is_right().then_some(composer).ok_or(())
            });
            if let Ok(composer) = drawn {
                return (composer, offered.height);
            }
        }
    }

    fn place_layer(
        &self,
        mount: &Mount,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let layer = mount.layer.show(self.motion).into_any_element();
        place(layer, bounds, window, cx)
    }
}

impl Element for ChatOverComposer {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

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
            size: size(relative(1.).into(), relative(1.).into()),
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
    ) -> Vec<AnyElement> {
        let (composer, height) = self.place_composer(bounds, window, cx);
        let left_over = (bounds.size.height - height).max(px(0.));
        let above = Bounds::new(bounds.origin, size(bounds.size.width, left_over));
        let mut drawn = Vec::new();
        if let Some(chat) = &self.chat {
            drawn.push(chat.place_view(above, self.motion, window, cx));
            drawn.push(self.place_layer(chat, bounds, window, cx));
        }
        drawn.push(composer);
        drawn.push(self.place_layer(&self.composer, bounds, window, cx));
        drawn
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        drawn: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in drawn {
            element.paint(window, cx);
        }
    }
}

impl IntoElement for ChatOverComposer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for LaidOut {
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
        let style = Style {
            size: size(self.size.width.into(), self.size.height.into()),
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
    ) {
        self.content.prepaint_at(bounds.origin, window, cx);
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

impl IntoElement for LaidOut {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
