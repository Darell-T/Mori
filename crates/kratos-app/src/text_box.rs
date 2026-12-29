use std::ops::Range;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, Entity, Focusable,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Window, fill, point, px,
};
use gpui_base::{
    Textarea,
    input::{InputEditorStyle, TextareaState},
};

use crate::{composer::editor_style, file_icon::FileIcon, lift, theme};

#[derive(Clone, Copy, Debug, PartialEq)]
enum LastLayout {
    Painted(Option<Caret>),
    NeverPainted,
}

impl Default for LastLayout {
    fn default() -> Self {
        Self::Painted(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Caret {
    offset: usize,
    top: Pixels,
    bottom: Pixels,
    box_height: Pixels,
}

impl Caret {
    fn painted(state: &TextareaState) -> Option<Self> {
        let (caret, line_height) = state.cursor_layout()?;
        let text = state.text_bounds()?;
        let unscrolled_top = text.top() - state.scroll_offset().y;
        let top = caret.center().y - line_height / 2. - unscrolled_top;
        Some(Self {
            offset: state.cursor(),
            top,
            bottom: top + line_height,
            box_height: text.size.height,
        })
    }

    fn scroll_that_shows_it(self, scroll: Pixels) -> Pixels {
        scroll.min(self.box_height - self.bottom).max(-self.top)
    }
}

const TAG_MARGIN: Pixels = px(3.);
const TAG_CORNER: Pixels = px(6.);
const TAG_ICON: f32 = 13.;

pub(crate) struct Tag {
    pub(crate) range: Range<usize>,
    pub(crate) icon: Option<FileIcon>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TagPlace {
    whole: Bounds<Pixels>,
    sign: Bounds<Pixels>,
}

impl Tag {
    fn place(&self, state: &TextareaState) -> Option<TagPlace> {
        let sign = state.range_to_bounds(&(self.range.start..self.range.start + 1))?;
        let whole = state.range_to_bounds(&self.range)?;
        let on_one_line = whole.size.height <= sign.size.height;
        on_one_line.then_some(TagPlace { whole, sign })
    }
}

struct PlacedIcon {
    cover: Bounds<Pixels>,
    icon: AnyElement,
}

pub(crate) struct Placed {
    caret: Option<Caret>,
    tags: Vec<Option<TagPlace>>,
    icons: Vec<PlacedIcon>,
}

pub(crate) struct TextBox {
    state: Entity<TextareaState>,
    style: InputEditorStyle,
    tags: Vec<Tag>,
    text: AnyElement,
}

impl TextBox {
    pub(crate) fn new(state: &Entity<TextareaState>) -> Self {
        Self {
            state: state.clone(),
            style: editor_style(),
            tags: Vec::new(),
            text: Textarea::new(state).into_any_element(),
        }
    }

    pub(crate) fn style(mut self, style: InputEditorStyle) -> Self {
        self.style = style;
        self
    }

    pub(crate) fn tags(mut self, tags: Vec<Tag>) -> Self {
        self.tags = tags;
        self
    }

    fn places(&self, cx: &App) -> Vec<Option<TagPlace>> {
        let state = self.state.read(cx);
        self.tags.iter().map(|tag| tag.place(state)).collect()
    }

    fn place_icons(
        &self,
        places: &[Option<TagPlace>],
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<PlacedIcon> {
        self.tags
            .iter()
            .zip(places)
            .filter_map(|(tag, place)| Some((tag.icon?, (*place)?.sign)))
            .map(|(icon, cover)| {
                let mut icon = icon.render(TAG_ICON).into_any_element();
                let inset = (cover.size.height - px(TAG_ICON)) / 2.;
                let at = cover.origin + point(-px(1.), inset);
                icon.prepaint_as_root(at, AvailableSpace::min_size(), window, cx);
                PlacedIcon { cover, icon }
            })
            .collect()
    }

    fn wrap_to_painted_width(&self, window: &mut Window, cx: &mut App) {
        self.state
            .update(cx, |state, cx| state.set_soft_wrap(true, window, cx));
    }
}

pub(crate) fn type_in(text: &impl Focusable, window: &mut Window, cx: &mut App) {
    text.focus_handle(cx).focus(window, cx);
}

fn follow_caret(
    state: &Entity<TextareaState>,
    before: Option<Caret>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Caret> {
    let input = state.read(cx);
    let caret = Caret::painted(input)?;
    let scroll = input.scroll_offset();
    let shows_it = caret.scroll_that_shows_it(scroll.y);
    if before != Some(caret) && (shows_it - scroll.y).abs() > px(1.) {
        let state = state.clone();
        window.on_next_frame(move |_, cx| {
            state.update(cx, |state, cx| {
                state.set_scroll_offset(point(scroll.x, shows_it), cx);
            });
        });
    }
    Some(caret)
}

fn remember(last: LastLayout, id: Option<&GlobalElementId>, window: &mut Window) -> LastLayout {
    window.with_optional_element_state(id, |before: Option<Option<LastLayout>>, _| {
        (before.flatten().unwrap_or_default(), Some(last))
    })
}

impl Element for TextBox {
    type RequestLayoutState = ();
    type PrepaintState = Placed;

    fn id(&self) -> Option<ElementId> {
        Some(("text-box", self.state.entity_id()).into())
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
        let style = self.style.clone();
        self.state
            .update(cx, |state, _| state.set_editor_style(style));
        (self.text.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Placed {
        let caret = match remember(LastLayout::NeverPainted, id, window) {
            LastLayout::Painted(caret) => caret,
            LastLayout::NeverPainted => {
                self.wrap_to_painted_width(window, cx);
                None
            }
        };
        self.text.prepaint(window, cx);
        lift::redraw_only_on_changes(&self.state, window, cx);
        let tags = self.places(cx);
        let icons = self.place_icons(&tags, window, cx);
        Placed { caret, tags, icons }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        placed: &mut Placed,
        window: &mut Window,
        cx: &mut App,
    ) {
        let color = theme::tag();
        let mask = ContentMask {
            bounds: bounds.dilate(TAG_MARGIN),
        };
        window.with_content_mask(Some(mask), |window| {
            for place in placed.tags.iter().flatten() {
                let mut around = place.whole;
                around.origin.x -= TAG_MARGIN;
                around.size.width += TAG_MARGIN * 2.;
                window.paint_quad(fill(around, color).corner_radii(TAG_CORNER));
            }
        });
        self.text.paint(window, cx);
        window.with_content_mask(Some(mask), |window| {
            for placed in &mut placed.icons {
                window.paint_layer(placed.cover, |window| {
                    window.paint_quad(fill(placed.cover, color).corner_radii(TAG_CORNER));
                });
                window.paint_layer(placed.cover, |window| placed.icon.paint(window, cx));
            }
        });
        if self.places(cx) != placed.tags {
            let view = window.current_view();
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        let caret = follow_caret(&self.state, placed.caret, window, cx);
        remember(LastLayout::Painted(caret), id, window);
    }
}

impl IntoElement for TextBox {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::theme::{Glass, Palette};

    #[gpui::test]
    fn a_text_box_drawn_after_a_theme_change_takes_the_new_colors(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        theme::set(Palette::KRATOS_DARK, Glass::Solid);
        let (state, cx) = cx.add_window_view(TextareaState::new);
        let drawn = |cx: &mut gpui::VisualTestContext| cx.update(|_, _| TextBox::new(&state).style);
        let dark = drawn(cx);
        theme::set(Palette::KRATOS_LIGHT, Glass::Solid);
        let light = drawn(cx);
        theme::set(Palette::KRATOS_DARK, Glass::Solid);
        assert_ne!(dark.caret, light.caret);
        assert_ne!(dark.muted_foreground, light.muted_foreground);
    }
}
