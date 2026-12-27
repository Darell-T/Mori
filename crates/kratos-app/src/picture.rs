use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, Asset, ImageCacheError, ImageSource, Img, IntoElement, ObjectFit, ParentElement as _,
    RenderImage, Styled, StyledImage as _, img,
};
use image::Frame;

use crate::{assets::Icon, theme};

const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const PREVIEW_SIDE: u32 = 480;
const WHOLE_SIDE: u32 = 3840;

pub(crate) fn is_picture(file: &str) -> bool {
    Path::new(file)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| PICTURES.contains(&extension.to_ascii_lowercase().as_str()))
}

enum SmallPicture {}

impl Asset for SmallPicture {
    type Source = PathBuf;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        path: Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        in_background(path)
    }
}

async fn in_background(path: PathBuf) -> <SmallPicture as Asset>::Output {
    shrunk(&path, PREVIEW_SIDE).map_err(|error| ImageCacheError::Io(Arc::new(error)))
}

pub(crate) fn whole(path: &Path) -> Option<Arc<RenderImage>> {
    shrunk(path, WHOLE_SIDE).ok()
}

fn shrunk(path: &Path, largest_side: u32) -> io::Result<Arc<RenderImage>> {
    let whole = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
        .map_err(io::Error::other)?;
    let small = if whole.width().max(whole.height()) > largest_side {
        whole.thumbnail(largest_side, largest_side)
    } else {
        whole
    };
    let mut pixels = small.into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

pub(crate) fn preview(file: &str) -> Img {
    let path = PathBuf::from(file);
    img(ImageSource::Custom(Arc::new(move |window, cx| {
        window.use_asset::<SmallPicture>(&path, cx)
    })))
    .object_fit(ObjectFit::Cover)
    .with_fallback(|| {
        gpui::div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::X.render(12., theme::text_faint()))
            .into_any_element()
    })
}

pub(crate) fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    match bytes {
        0..KB => format!("{bytes} bytes"),
        KB..0x10_0000 => format!("{} KB", bytes / KB),
        _ => format!("{:.1} MB", bytes as f64 / (KB * KB) as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_picture_is_kept_small_with_its_colors() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("wide.png");
        image::RgbaImage::from_pixel(1920, 960, image::Rgba([200, 100, 50, 255]))
            .save(&path)
            .unwrap();
        let small = shrunk(&path, PREVIEW_SIDE).expect("a picture");
        assert_eq!(small.size(0).width.0, 480);
        assert_eq!(small.size(0).height.0, 240);
        assert_eq!(small.as_bytes(0).unwrap()[..4], [50, 100, 200, 255]);
    }

    #[test]
    fn a_file_that_is_no_picture_says_so_instead_of_loading() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("broken.png");
        std::fs::write(&path, "text").unwrap();
        assert!(shrunk(&path, PREVIEW_SIDE).is_err());
        assert!(is_picture("C:\\shots\\One.PNG"));
        assert!(!is_picture("src/png.rs"));
    }

    #[test]
    fn sizes_read_in_the_unit_that_fits() {
        assert_eq!(size(12), "12 bytes");
        assert_eq!(size(49_200), "48 KB");
        assert_eq!(size(3_500_000), "3.3 MB");
    }
}
