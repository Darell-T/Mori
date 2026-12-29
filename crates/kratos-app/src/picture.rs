use std::{
    fs,
    future::Future,
    io::{self, BufRead, Cursor, Seek},
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    App, Asset, ImageCacheError, ImageSource, Img, IntoElement, ObjectFit, ParentElement as _,
    RenderImage, Rgba, Size, Styled, StyledImage as _, SvgRenderer, img, rgb,
};
use image::{Frame, ImageReader};

use crate::{assets::Icon, theme};

mod in_reply;
mod svg;
pub(crate) use in_reply::{InReply, Source, Written};
pub(crate) use svg::is_whole as is_whole_svg;

const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const PREVIEW_SIDE: u32 = 480;
const WHOLE_SIDE: u32 = 3840;
const MOST_FILE_BYTES: u64 = 64 * 1024 * 1024;
const SOLID: u8 = 128;
const FEW: usize = 5;

pub(crate) fn is_picture(file: &str) -> bool {
    has_extension(file, &PICTURES)
}

pub(crate) fn is_svg(file: &str) -> bool {
    has_extension(file, &["svg"])
}

pub(crate) fn opens_bigger(file: &str) -> bool {
    is_picture(file) || is_svg(file)
}

fn has_extension(file: &str, wanted: &[&str]) -> bool {
    Path::new(file)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| wanted.contains(&extension.to_ascii_lowercase().as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Paper {
    Own,
    Light,
    Dark,
    Middle,
}

impl Paper {
    pub(crate) fn color(self) -> Option<Rgba> {
        match self {
            Self::Own => None,
            Self::Light => Some(rgb(0xF4F1EA)),
            Self::Dark => Some(rgb(0x1B1A18)),
            Self::Middle => Some(rgb(0x9A958B)),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Seen {
    pub(crate) image: Arc<RenderImage>,
    pub(crate) size: Size<f32>,
    pub(crate) paper: Paper,
}

impl Seen {
    pub(crate) fn as_png(&self) -> Option<Vec<u8>> {
        let size = self.image.size(0);
        let mut pixels = self.image.as_bytes(0)?.to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let picture =
            image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels)?;
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(png.into_inner())
    }
}

fn is_mostly_solid(pixels: &[[u8; 4]]) -> bool {
    let clear = pixels.iter().filter(|pixel| pixel[3] < SOLID).count();
    clear * 10 < pixels.len()
}

fn paper_behind(image: &RenderImage) -> Paper {
    let width = image.size(0).width.0 as usize;
    let pixels = image.as_bytes(0).unwrap_or_default().as_chunks::<4>().0;
    if is_mostly_solid(pixels) {
        return Paper::Own;
    }
    let beside = pixels
        .chunks_exact(width.max(1))
        .flat_map(|row| row.iter().zip(row.iter().skip(1)));
    let below = pixels.iter().zip(pixels.iter().skip(width));
    let (mut dark, mut light) = (0, 0);
    for (one, other) in beside.chain(below) {
        let edge = match (one[3] >= SOLID, other[3] >= SOLID) {
            (true, false) => one,
            (false, true) => other,
            _ => continue,
        };
        let [blue, green, red, _] = edge.map(u32::from);
        if red * 299 + green * 587 + blue * 114 < 128_000 {
            dark += 1;
        } else {
            light += 1;
        }
    }
    paper_for(dark, light)
}

fn paper_for(dark: usize, light: usize) -> Paper {
    match (dark, light) {
        (0, 0) => Paper::Own,
        _ if light * FEW < dark => Paper::Light,
        _ if dark * FEW < light => Paper::Dark,
        _ => Paper::Middle,
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = fs::metadata(path)?;
    if !file.is_file() || file.len() > MOST_FILE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::read(path)
}

fn seen(bytes: &[u8], largest_side: u32, svgs: &SvgRenderer) -> io::Result<Seen> {
    if image::guess_format(bytes).is_err() {
        return svg::seen(bytes, largest_side, svgs);
    }
    let image = smaller(ImageReader::new(Cursor::new(bytes)), largest_side)?;
    Ok(Seen {
        size: image.size(0).map(|side| side.0 as f32),
        paper: paper_behind(&image),
        image,
    })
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

pub(crate) fn whole(path: &Path, svgs: &SvgRenderer) -> Option<Seen> {
    seen(&read(path).ok()?, WHOLE_SIDE, svgs).ok()
}

fn shrunk(path: &Path, largest_side: u32) -> io::Result<Arc<RenderImage>> {
    smaller(ImageReader::open(path)?, largest_side)
}

fn smaller<R: BufRead + Seek>(
    picture: ImageReader<R>,
    largest_side: u32,
) -> io::Result<Arc<RenderImage>> {
    let whole = picture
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

    fn drawn(svg: &str) -> io::Result<Seen> {
        let svgs = SvgRenderer::new(Arc::new(()));
        seen(svg.as_bytes(), 400, &svgs)
    }

    #[test]
    fn an_svg_is_drawn_sharp_and_a_huge_one_is_kept_small() {
        let small = drawn(r#"<svg width="60" height="40"><rect width="60" height="40"/></svg>"#)
            .expect("a drawing");
        assert_eq!(small.size, gpui::size(60., 40.));
        assert_eq!(small.image.size(0).width.0, 120);
        assert_eq!(small.paper, Paper::Own);
        let huge = drawn(r#"<svg width="2000" height="1000"><rect width="9" height="9"/></svg>"#)
            .expect("a drawing");
        assert_eq!(huge.size, gpui::size(2000., 1000.));
        assert_eq!(huge.image.size(0).width.0, 400);
        assert!(drawn("<svg><path</svg>").is_err());
    }

    #[test]
    fn the_paper_stands_out_from_the_lines_drawn_on_it() {
        let paper = |colors: &[&str]| {
            let lines: String = colors
                .iter()
                .enumerate()
                .map(|(at, color)| {
                    let y = 10 + at * 20;
                    format!(r#"<path d="M10 {y}H90" stroke="{color}" stroke-width="4"/>"#)
                })
                .collect();
            drawn(&format!(r#"<svg width="100" height="100">{lines}</svg>"#))
                .expect("a drawing")
                .paper
        };
        assert_eq!(paper(&["black"]), Paper::Light);
        assert_eq!(paper(&["white"]), Paper::Dark);
        assert_eq!(paper(&["black", "white"]), Paper::Middle);
    }

    #[test]
    fn sizes_read_in_the_unit_that_fits() {
        assert_eq!(size(12), "12 bytes");
        assert_eq!(size(49_200), "48 KB");
        assert_eq!(size(3_500_000), "3.3 MB");
    }
}
