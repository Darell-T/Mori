use std::{path::Path, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, ClipboardItem, Div, FocusHandle, Image, ImageFormat,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, Pixels, Rgba,
    SharedString, Size, Stateful, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    SvgRenderer, Task, Window, div, img, px, rgba, size,
};

use crate::{
    assets::Icon,
    attached, motion,
    picture::{self, Seen, opens_bigger},
    ui::hint,
};

const COVER: u32 = 0x060605e6;
const WORDS: u32 = 0xefece4ff;
const QUIET_WORDS: u32 = 0xefece4a6;
const EDGE: u32 = 0xefece41f;
const HOVERED: u32 = 0xefece41a;
const BAR: f32 = 52.;
const BESIDE: f32 = 55.;
const BELOW: f32 = 28.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pictures {
    files: Vec<SharedString>,
    at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewerAction {
    Next,
    Previous,
    Copy,
    Close,
}

impl Pictures {
    pub(crate) fn opened_at(clicked: usize, files: &[SharedString]) -> Self {
        let before = files.iter().take(clicked);
        Self {
            at: before.filter(|file| opens_bigger(file)).count(),
            files: files
                .iter()
                .filter(|file| opens_bigger(file))
                .cloned()
                .collect(),
        }
    }

    pub(crate) fn current(&self) -> SharedString {
        self.files.get(self.at).cloned().unwrap_or_default()
    }

    pub(crate) fn step(&self, action: ViewerAction) -> Option<Self> {
        let at = match action {
            ViewerAction::Next => self.at + 1,
            ViewerAction::Previous => self.at.checked_sub(1)?,
            ViewerAction::Copy | ViewerAction::Close => return None,
        };
        (at < self.files.len()).then(|| Self {
            files: self.files.clone(),
            at,
        })
    }

    fn count(&self) -> Option<String> {
        (self.files.len() > 1).then(|| format!("{} of {}", self.at + 1, self.files.len()))
    }
}

pub(crate) enum Shown {
    Loading { _reading: Task<()> },
    Picture(Seen),
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Copying {
    Offered,
    Copied,
    Failed,
}

impl Copying {
    fn words(self) -> &'static str {
        match self {
            Self::Offered => "Copy",
            Self::Copied => "Copied",
            Self::Failed => "Couldn't copy",
        }
    }
}

pub(crate) struct Viewer {
    pub(crate) pictures: Pictures,
    pub(crate) shown: Shown,
    pub(crate) copying: Copying,
    pub(crate) focus: FocusHandle,
}

type OnView = Rc<dyn Fn(ViewerAction, &mut Window, &mut App)>;

pub(crate) fn clipboard_picture(file: &Path, svgs: &SvgRenderer) -> Option<ClipboardItem> {
    let picture = if picture::is_svg(&file.to_string_lossy()) {
        let png = picture::whole(file, svgs)?.as_png()?;
        Image::from_bytes(ImageFormat::Png, png)
    } else {
        picture_file(file)?
    };
    Some(ClipboardItem::new_image(&picture))
}

fn picture_file(file: &Path) -> Option<Image> {
    let bytes = std::fs::read(file).ok()?;
    let format = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        _ => return None,
    };
    Some(Image::from_bytes(format, bytes))
}

fn fitted(picture: Size<f32>, window: Size<Pixels>) -> Size<Pixels> {
    let room = size(
        f32::from(window.width) - BESIDE * 2.,
        f32::from(window.height) - BAR - BELOW,
    );
    let scale = (room.width / picture.width)
        .min(room.height / picture.height)
        .clamp(0., 1.);
    size(px(picture.width * scale), px(picture.height * scale))
}

pub(crate) fn viewer(viewer: &Viewer, window: Size<Pixels>, act: &OnView) -> AnyElement {
    let close = act.clone();
    div()
        .id("picture-viewer")
        .debug_selector(|| "picture-viewer".into())
        .track_focus(&viewer.focus)
        .occlude()
        .absolute()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgba(COVER))
        .text_color(rgba(WORDS))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            close(ViewerAction::Close, window, cx);
        })
        .child(top_bar(viewer, act))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .pb(px(BELOW))
                .flex()
                .items_center()
                .justify_center()
                .child(picture(&viewer.shown, window)),
        )
        .children(steps(&viewer.pictures, act))
        .with_animation(
            "picture-viewer-in",
            motion::appear(motion::QUICK_DURATION),
            |cover, shown| cover.opacity(shown),
        )
        .into_any_element()
}

fn picture(shown: &Shown, window: Size<Pixels>) -> AnyElement {
    match shown {
        Shown::Loading { .. } => div().into_any_element(),
        Shown::Unreadable => div()
            .text_size(px(14.))
            .text_color(rgba(QUIET_WORDS))
            .child("This picture can't be shown. The file may have been moved or deleted.")
            .into_any_element(),
        Shown::Picture(seen) => {
            let whole = seen.image.size(0);
            let fitted = fitted(size(whole.width.0 as f32, whole.height.0 as f32), window);
            div()
                .debug_selector(|| "bigger-picture".into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    img(seen.image.clone())
                        .when_some(seen.paper.color(), gpui::Styled::bg)
                        .w(fitted.width)
                        .h(fitted.height)
                        .object_fit(ObjectFit::Fill)
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgba(EDGE)),
                )
                .into_any_element()
        }
    }
}

fn top_bar(viewer: &Viewer, act: &OnView) -> impl IntoElement {
    let copy = act.clone();
    let close = act.clone();
    let hovered: Rgba = rgba(HOVERED);
    div()
        .h(px(BAR))
        .flex_none()
        .px(px(16.))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(13.5))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(attached::label(&viewer.pictures.current())),
        )
        .children(
            viewer
                .pictures
                .count()
                .map(|count| div().flex_none().text_color(rgba(QUIET_WORDS)).child(count)),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(matches!(viewer.shown, Shown::Picture(_)), |bar| {
                    bar.child(
                        div()
                            .id("copy-picture")
                            .debug_selector(|| "copy-picture".into())
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hovered))
                            .on_click(move |_, window, cx| copy(ViewerAction::Copy, window, cx))
                            .child(viewer.copying.words()),
                    )
                })
                .child(
                    round_button("close-picture", 28., 7.)
                        .hover(move |style| style.bg(hovered))
                        .tooltip(hint("Close"))
                        .on_click(move |_, window, cx| close(ViewerAction::Close, window, cx))
                        .child(Icon::X.render(14., rgba(WORDS))),
                ),
        )
}

fn round_button(id: &'static str, size: f32, radius: f32) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .cursor_pointer()
}

fn steps(pictures: &Pictures, act: &OnView) -> Vec<AnyElement> {
    if pictures.files.len() < 2 {
        return Vec::new();
    }
    [
        (
            "previous-picture",
            Icon::CHEVRON_LEFT,
            "Previous picture",
            ViewerAction::Previous,
        ),
        (
            "next-picture",
            Icon::CHEVRON_RIGHT,
            "Next picture",
            ViewerAction::Next,
        ),
    ]
    .into_iter()
    .map(|(id, icon, name, action)| {
        let act = act.clone();
        let side = div()
            .absolute()
            .top(px(BAR))
            .bottom(px(BELOW))
            .flex()
            .items_center();
        let side = if action == ViewerAction::Next {
            side.right(px(9.))
        } else {
            side.left(px(9.))
        };
        let button = round_button(id, 38., 19.)
            .border_1()
            .border_color(rgba(EDGE))
            .bg(rgba(HOVERED))
            .child(icon.render(16., rgba(WORDS)));
        let button = if pictures.step(action).is_some() {
            button
                .hover(|style| style.bg(rgba(EDGE)))
                .tooltip(hint(name))
                .on_click(move |_, window, cx| act(action, window, cx))
        } else {
            button.opacity(0.3).cursor_default()
        };
        side.child(
            div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(button),
        )
        .into_any_element()
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_are_stepped_through_and_the_ends_stop() {
        let files = ["a.png", "notes.md", "b.jpg"].map(SharedString::from);
        let pictures = Pictures::opened_at(2, &files);
        assert_eq!(pictures.current(), "b.jpg");
        assert_eq!(pictures.count().as_deref(), Some("2 of 2"));
        assert_eq!(pictures.step(ViewerAction::Next), None);
        let first = pictures.step(ViewerAction::Previous).expect("one before");
        assert_eq!(first.current(), "a.png");
        assert_eq!(first.step(ViewerAction::Previous), None);
        assert_eq!(Pictures::opened_at(0, &files[..1]).count(), None);
    }

    #[test]
    fn a_picture_fits_the_window_and_a_small_one_keeps_its_size() {
        let window = size(px(1110.), px(880.));
        assert_eq!(
            fitted(size(2000., 1000.), window),
            size(px(1000.), px(500.))
        );
        assert_eq!(fitted(size(100., 1600.), window), size(px(50.), px(800.)));
        assert_eq!(fitted(size(40., 30.), window), size(px(40.), px(30.)));
    }

    #[test]
    fn a_picture_is_copied_as_what_it_is_not_as_what_it_is_called() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("really-a-png.jpg");
        image::RgbaImage::new(2, 2)
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let svgs = SvgRenderer::new(std::sync::Arc::new(()));
        let item = clipboard_picture(&path, &svgs).expect("a picture to copy");
        assert!(matches!(
            item.entries(),
            [gpui::ClipboardEntry::Image(image)] if image.format == ImageFormat::Png
        ));
        std::fs::write(&path, "words").unwrap();
        assert!(clipboard_picture(&path, &svgs).is_none());
    }
}
