use std::{cell::RefCell, sync::Arc};

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Corners, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Pixels, RenderImage, Styled, Window, point, px,
};

use crate::theme;

pub(crate) const BLUR_RADIUS: f32 = 16.;
pub(crate) const PICTURE_BLUR_RADIUS: f32 = 30.;
const THICK_GLASS_BLUR_RADIUS: f32 = 36.;

thread_local! {
    static PICTURE: RefCell<Option<FrostedPicture>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub(crate) struct FrostedPicture {
    pub(crate) picture: Arc<RenderImage>,
    pub(crate) bounds: Bounds<Pixels>,
}

impl FrostedPicture {
    fn paint_image(&self, bounds: Bounds<Pixels>, corners: Corners<Pixels>, window: &mut Window) {
        let picture = self.picture.clone();
        window
            .paint_image_fitted(bounds, self.bounds, corners, picture, 0, false)
            .ok();
    }
}

pub(crate) fn over_picture<T>(picture: Option<FrostedPicture>, draw: impl FnOnce() -> T) -> T {
    let around = PICTURE.replace(picture);
    let drawn = draw();
    PICTURE.set(around);
    drawn
}

enum Behind {
    Nothing,
    Screen(Pixels),
    Picture(FrostedPicture),
}

pub(crate) fn bubble(corner_radius: f32, content: Div) -> Frosted {
    match PICTURE.with_borrow(Clone::clone) {
        Some(picture) => Frosted {
            behind: Behind::Picture(picture),
            corners: Corners::all(px(corner_radius)),
            child: content.bg(theme::bubble_over_picture()).into_any_element(),
        },
        None => frosted(corner_radius, content.bg(theme::glass())),
    }
}

pub(crate) fn composer_glass(corner_radius: f32, content: impl Styled + IntoElement) -> Frosted {
    match PICTURE.with_borrow(Clone::clone) {
        Some(picture) => Frosted {
            behind: Behind::Picture(picture),
            corners: Corners::all(px(corner_radius)),
            child: content
                .bg(theme::composer_over_picture())
                .into_any_element(),
        },
        None => thick_glass(corner_radius, content.bg(theme::composer_surface())),
    }
}

pub(crate) fn capsule_glass(corner_radius: f32, content: impl Styled + IntoElement) -> Frosted {
    if PICTURE.with_borrow(Option::is_some) || theme::uses_backdrop_blur() {
        composer_glass(corner_radius, content)
    } else {
        frosted(corner_radius, content.bg(theme::floating()))
    }
}

pub(crate) fn frosted(corner_radius: f32, child: impl IntoElement) -> Frosted {
    frosted_by(BLUR_RADIUS, corner_radius, child)
}

pub(crate) fn thick_glass(corner_radius: f32, child: impl IntoElement) -> Frosted {
    frosted_by(THICK_GLASS_BLUR_RADIUS, corner_radius, child)
}

pub(crate) fn pane_glass(corners: Corners<Pixels>, child: impl IntoElement) -> Frosted {
    Frosted {
        corners,
        ..thick_glass(0., child)
    }
}

fn frosted_by(blur_radius: f32, corner_radius: f32, child: impl IntoElement) -> Frosted {
    Frosted {
        behind: if theme::uses_backdrop_blur() {
            Behind::Screen(px(blur_radius))
        } else {
            Behind::Nothing
        },
        corners: Corners::all(px(corner_radius)),
        child: child.into_any_element(),
    }
}

pub(crate) fn drop_shadow(offset_y: f32, blur_radius: f32, opacity: f32) -> BoxShadow {
    BoxShadow {
        color: Hsla::black().opacity(opacity),
        offset: point(px(0.), px(offset_y)),
        blur_radius: px(blur_radius),
        spread_radius: px(0.),
        inset: false,
    }
}

pub(crate) fn floating_shadow() -> BoxShadow {
    drop_shadow(16., 40., 0.35)
}

pub(crate) fn floating_card(corner_radius: f32, shadow: BoxShadow, content: Div) -> Frosted {
    frosted(
        corner_radius,
        content
            .rounded(px(corner_radius))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(theme::floating())
            .shadow(vec![shadow]),
    )
}

pub(crate) struct Frosted {
    behind: Behind,
    corners: Corners<Pixels>,
    child: AnyElement,
}

impl Element for Frosted {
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
        (self.child.request_layout(window, cx), ())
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
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        match &self.behind {
            Behind::Nothing => {
                window.paint_layer(bounds, |window| {
                    self.child.paint(window, cx);
                });
            }
            Behind::Screen(radius) => {
                window.paint_layer(bounds, |window| {
                    window.paint_backdrop_blur(bounds, self.corners, *radius);
                    self.child.paint(window, cx);
                });
            }
            Behind::Picture(picture) => {
                window.paint_layer(bounds, |window| {
                    picture.paint_image(bounds, self.corners, window);
                });
                window.paint_layer(bounds, |window| {
                    self.child.paint(window, cx);
                });
            }
        }
    }
}

impl IntoElement for Frosted {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use gpui::div;

    use super::*;
    use crate::theme::{Backing, Glass, Palette};

    #[test]
    fn only_a_card_you_can_see_through_blurs_what_is_behind_it() {
        let blurs = || {
            matches!(
                frosted(8., div().bg(theme::floating())).behind,
                Behind::Screen(_)
            )
        };
        for (glass, blurred) in [
            (Glass::SeeThrough, true),
            (Glass::Clear, false),
            (Glass::Solid, false),
        ] {
            theme::set(Palette::KRATOS_DARK, glass);
            assert_eq!(blurs(), blurred, "{}", glass.name());
        }
        theme::set(Palette::KRATOS_DARK, Glass::SeeThrough);
        assert!(!theme::drawn_over(Backing::Picture, blurs));
        assert!(theme::drawn_over(Backing::Glass, blurs));
    }

    #[test]
    fn a_bubble_over_a_wallpaper_samples_its_blurred_copy() {
        theme::set(Palette::KRATOS_DARK, Glass::SeeThrough);
        let picture = FrostedPicture {
            picture: Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(2, 2),
            )])),
            bounds: Bounds::default(),
        };
        let samples = || matches!(bubble(8., div()).behind, Behind::Picture(_));
        assert!(over_picture(Some(picture), samples));
        assert!(!samples(), "only while the picture is behind it");
        let blurs = matches!(bubble(8., div()).behind, Behind::Screen(_));
        assert!(blurs, "a bubble over glass still blurs the screen");
    }

    #[test]
    fn composer_glass_samples_picture_over_wallpaper_and_screen_over_glass() {
        theme::set(Palette::KRATOS_DARK, Glass::SeeThrough);
        let picture = FrostedPicture {
            picture: Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(2, 2),
            )])),
            bounds: Bounds::default(),
        };
        let samples = || matches!(composer_glass(24., div()).behind, Behind::Picture(_));
        assert!(over_picture(Some(picture.clone()), samples));
        let capsule_samples = || matches!(capsule_glass(12., div()).behind, Behind::Picture(_));
        assert!(over_picture(Some(picture), || theme::drawn_over(
            Backing::Picture,
            capsule_samples
        )));
        assert!(!samples());
        assert!(matches!(
            composer_glass(24., div()).behind,
            Behind::Screen(_)
        ));
    }
}
