use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, ImageSource, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    RenderImage, Rgba, Size, Styled, Task, Window, div, img, point, px, size,
};
use image::{Frame, ImageResult, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};

use crate::{
    frost::{self, FrostedPicture},
    home::wallpaper_focus,
    motion,
    slider::SliderRange,
    theme::{self, Appearance, Backing},
};

const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
const DITHER_CELL_SIZE: u32 = 2;
const DITHER_LEVELS: u8 = 8;
const BLUR_REFERENCE_HEIGHT: f32 = 650.;
const FOCUS_POINT: (f32, f32) = (0.5, 0.5);
const COPYING: &str = ".copying-";
const SIZE_SETTLES: Duration = Duration::from_millis(90);
const CROSSFADE_DURATION: Duration = Duration::from_millis(420);
const FROST_SHRINKS: u32 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum InChats {
    Hidden,
    #[default]
    Shown,
}

impl InChats {
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Hidden => Self::Shown,
            Self::Shown => Self::Hidden,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WallpaperSettings {
    pub(crate) in_chats: InChats,
    pub(crate) shows_in_chat: u8,
    pub(crate) dither: bool,
    pub(crate) brightness: u8,
    pub(crate) blur: u8,
    pub(crate) fade: u8,
    pub(crate) dim: u8,
}

impl Default for WallpaperSettings {
    fn default() -> Self {
        Self {
            in_chats: InChats::Shown,
            shows_in_chat: 55,
            dither: true,
            brightness: 100,
            blur: 0,
            fade: 0,
            dim: 0,
        }
    }
}

impl WallpaperSettings {
    fn strength_in_chats(self, appearance: Appearance) -> f32 {
        let chosen = f32::from(self.shows_in_chat) / 100.;
        match appearance {
            Appearance::Dark => chosen,
            Appearance::Light => chosen / 2.,
        }
    }

    pub(crate) fn clamped(self) -> Self {
        WallpaperSlider::ALL
            .into_iter()
            .fold(self, |settings, slider| {
                slider.apply(settings, slider.value(settings))
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WallpaperSlider {
    ShowsInChat,
    Brightness,
    Blur,
    Fade,
    Dim,
}

impl WallpaperSlider {
    pub(crate) const ALL: [Self; 5] = [
        Self::ShowsInChat,
        Self::Brightness,
        Self::Blur,
        Self::Fade,
        Self::Dim,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ShowsInChat => "Shows in chat",
            Self::Brightness => "Brightness",
            Self::Blur => "Blur",
            Self::Fade => "Fade at the bottom",
            Self::Dim => "Dim around the composer",
        }
    }

    pub(crate) fn range(self) -> SliderRange {
        match self {
            Self::ShowsInChat => SliderRange {
                min: 0,
                max: 100,
                step: 5,
            },
            Self::Brightness => SliderRange {
                min: 50,
                max: 150,
                step: 10,
            },
            Self::Blur => SliderRange {
                min: 0,
                max: 20,
                step: 2,
            },
            Self::Fade | Self::Dim => SliderRange {
                min: 0,
                max: 80,
                step: 8,
            },
        }
    }

    pub(crate) fn value(self, settings: WallpaperSettings) -> u8 {
        match self {
            Self::ShowsInChat => settings.shows_in_chat,
            Self::Brightness => settings.brightness,
            Self::Blur => settings.blur,
            Self::Fade => settings.fade,
            Self::Dim => settings.dim,
        }
    }

    pub(crate) fn apply(self, mut settings: WallpaperSettings, value: u8) -> WallpaperSettings {
        let range = self.range();
        let clamped = value.clamp(range.min, range.max);
        match self {
            Self::ShowsInChat => settings.shows_in_chat = clamped,
            Self::Brightness => settings.brightness = clamped,
            Self::Blur => settings.blur = clamped,
            Self::Fade => settings.fade = clamped,
            Self::Dim => settings.dim = clamped,
        }
        settings
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RenderKey {
    picture: u64,
    pixels: Size<u32>,
    dither: bool,
    brightness: u8,
    blur: u8,
}

pub(crate) struct Rendered {
    key: RenderKey,
    of: Size<f32>,
    image: Arc<RenderImage>,
    frosted: Arc<RenderImage>,
}

impl Rendered {
    fn pictures(self) -> Vec<Arc<RenderImage>> {
        vec![self.image, self.frosted]
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Wallpaper {
    number: u64,
    size: Size<f32>,
}

#[derive(Default)]
enum Work {
    #[default]
    Resting,
    Making {
        key: RenderKey,
        _wanted: Arc<()>,
        _task: Task<()>,
    },
    Failed(RenderKey),
}

impl Work {
    fn is_about(&self, wanted: RenderKey) -> bool {
        match self {
            Self::Resting => false,
            Self::Making { key, .. } | Self::Failed(key) => *key == wanted,
        }
    }
}

#[derive(Clone, Copy)]
struct Wanted {
    key: RenderKey,
    scale: f32,
}

pub(crate) struct Job {
    path: PathBuf,
    of: Size<f32>,
    asked: Wanted,
    wait: Duration,
}

#[derive(Default)]
enum Asked {
    #[default]
    Nothing,
    For(Wanted),
}

#[derive(Default)]
enum Shown {
    #[default]
    Nothing,
    Picture(Box<Rendered>),
}

impl Shown {
    fn key(&self) -> Option<RenderKey> {
        match self {
            Self::Nothing => None,
            Self::Picture(shown) => Some(shown.key),
        }
    }

    fn pictures(self) -> Vec<Arc<RenderImage>> {
        match self {
            Self::Nothing => Vec::new(),
            Self::Picture(shown) => shown.pictures(),
        }
    }
}

#[derive(Default)]
pub(crate) enum Chosen {
    #[default]
    None,
    Missing(PathBuf),
    Loaded {
        path: PathBuf,
        image: Wallpaper,
    },
}

impl Chosen {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::None => None,
            Self::Missing(path) | Self::Loaded { path, .. } => Some(path),
        }
    }

    #[cfg(test)]
    pub(crate) fn image(&self) -> Option<&Wallpaper> {
        match self {
            Self::Loaded { image, .. } => Some(image),
            Self::None | Self::Missing(_) => None,
        }
    }
}

#[derive(Default)]
enum NextPicture {
    #[default]
    None,
    Loading {
        _task: Task<()>,
    },
}

#[derive(Default)]
enum Crossfade {
    #[default]
    Idle,
    Fading {
        previous: Box<Rendered>,
        since: Instant,
    },
}

impl Crossfade {
    fn is_fading(&self) -> bool {
        matches!(self, Self::Fading { .. })
    }

    fn take_pictures(&mut self) -> Vec<Arc<RenderImage>> {
        match std::mem::take(self) {
            Self::Idle => Vec::new(),
            Self::Fading { previous, .. } => previous.pictures(),
        }
    }

    fn progress(&self) -> f32 {
        let Self::Fading { since, .. } = self else {
            return 1.;
        };
        let elapsed = motion::instant()
            .saturating_duration_since(*since)
            .as_secs_f32();
        (elapsed / CROSSFADE_DURATION.as_secs_f32()).clamp(0., 1.)
    }
}

pub(crate) struct WallpaperState {
    chosen: Chosen,
    next: NextPicture,
    shown: Shown,
    crossfade: Crossfade,
    wanted: Asked,
    work: Work,
    pub(crate) settings: WallpaperSettings,
}

impl WallpaperState {
    pub(crate) fn new(chosen: Chosen, settings: WallpaperSettings) -> Self {
        Self {
            chosen,
            next: NextPicture::None,
            shown: Shown::Nothing,
            crossfade: Crossfade::Idle,
            wanted: Asked::Nothing,
            work: Work::Resting,
            settings,
        }
    }

    pub(crate) fn set_image(&mut self, image: Wallpaper, path: PathBuf) {
        self.chosen = Chosen::Loaded { path, image };
        self.next = NextPicture::None;
    }

    pub(crate) fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.chosen = Chosen::None;
        self.next = NextPicture::None;
        self.work = Work::Resting;
        let mut drop = self.crossfade.take_pictures();
        drop.extend(std::mem::take(&mut self.shown).pictures());
        drop
    }

    pub(crate) fn next_job(&mut self) -> Option<Job> {
        let Asked::For(asked) = std::mem::take(&mut self.wanted) else {
            return None;
        };
        if self.shown.key() == Some(asked.key) {
            self.work = Work::Resting;
            return None;
        }
        let Chosen::Loaded { path, image } = &self.chosen else {
            return None;
        };
        if self.work.is_about(asked.key) {
            return None;
        }
        let is_same_picture = self
            .shown
            .key()
            .is_some_and(|shown| shown.picture == asked.key.picture);
        let wait = if is_same_picture {
            SIZE_SETTLES
        } else {
            Duration::ZERO
        };
        Some(Job {
            path: path.clone(),
            of: image.size,
            asked,
            wait,
        })
    }

    pub(crate) fn making(&mut self, key: RenderKey, wanted: Arc<()>, task: Task<()>) {
        self.work = Work::Making {
            key,
            _wanted: wanted,
            _task: task,
        };
    }

    pub(crate) fn made(&mut self, key: RenderKey, made: Option<Rendered>) -> Vec<Arc<RenderImage>> {
        let Some(made) = made else {
            self.work = Work::Failed(key);
            return Vec::new();
        };
        self.work = Work::Resting;
        let old = std::mem::replace(&mut self.shown, Shown::Picture(Box::new(made)));
        match old {
            Shown::Nothing => Vec::new(),
            Shown::Picture(previous) => {
                let mut drop = self.crossfade.take_pictures();
                if previous.key.pixels == key.pixels {
                    self.crossfade = Crossfade::Fading {
                        previous,
                        since: motion::instant(),
                    };
                } else {
                    drop.extend(previous.pictures());
                }
                drop
            }
        }
    }

    pub(crate) fn is_crossfading(&self) -> bool {
        self.crossfade.is_fading()
    }

    pub(crate) fn advance_crossfade(
        &mut self,
        window: &mut Window,
        cx: &App,
    ) -> Vec<Arc<RenderImage>> {
        if !self.crossfade.is_fading() {
            return Vec::new();
        }
        if cx.reduce_motion() || self.crossfade.progress() >= 1. {
            return self.crossfade.take_pictures();
        }
        window.request_animation_frame();
        Vec::new()
    }

    pub(crate) fn wait_for(&mut self, loading: Task<()>) {
        self.next = NextPicture::Loading { _task: loading };
    }

    pub(crate) fn stop_waiting(&mut self) {
        self.next = NextPicture::None;
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.chosen.path()
    }

    pub(crate) fn dim_fraction(&self) -> f32 {
        f32::from(self.settings.dim) / 100.
    }

    pub(crate) fn dim_in_chats(&self) -> f32 {
        match (&self.chosen, self.settings.in_chats) {
            (Chosen::Loaded { .. }, InChats::Shown) => self.dim_fraction(),
            _ => 0.,
        }
    }

    pub(crate) fn behind_chat(
        &mut self,
        window: &Window,
        panel: Size<Pixels>,
        panel_origin: Point<Pixels>,
    ) -> Option<ChatPicture> {
        if self.settings.in_chats == InChats::Hidden {
            return None;
        }
        Some(ChatPicture {
            layer: self.prepare_layer(window, panel, panel_origin)?,
            strength: self.settings.strength_in_chats(theme::current().appearance),
        })
    }

    pub(crate) fn prepare_layer(
        &mut self,
        window: &Window,
        panel: Size<Pixels>,
        panel_origin: Point<Pixels>,
    ) -> Option<WallpaperLayer> {
        let Chosen::Loaded { image, .. } = &self.chosen else {
            return None;
        };
        let focus = wallpaper_focus(panel) + panel_origin;
        let scale = window.scale_factor();
        let place = |of| snapped(placement(of, window.viewport_size(), focus), scale);
        let pixels = place(image.size)
            .size
            .map(|length| (f32::from(length) * scale).round() as u32);
        self.wanted = Asked::For(Wanted {
            key: RenderKey {
                picture: image.number,
                pixels,
                dither: self.settings.dither,
                brightness: self.settings.brightness,
                blur: self.settings.blur,
            },
            scale,
        });
        let Shown::Picture(shown) = &self.shown else {
            return None;
        };
        let previous = match &self.crossfade {
            Crossfade::Fading { previous, .. } => {
                let t = self.crossfade.progress();
                (t < 1.).then(|| PreviousSlide {
                    image: previous.image.clone(),
                    bounds: place(previous.of),
                    progress: t,
                })
            }
            Crossfade::Idle => None,
        };
        let strength = match self.settings.in_chats {
            InChats::Shown => self.settings.strength_in_chats(theme::current().appearance),
            InChats::Hidden => 1.,
        };
        Some(WallpaperLayer {
            image: shown.image.clone(),
            frosted: shown.frosted.clone(),
            bounds: place(shown.of),
            fade_fraction: f32::from(self.settings.fade) / 100.,
            strength,
            previous,
        })
    }
}

#[derive(Clone)]
struct PreviousSlide {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    progress: f32,
}

#[derive(Clone)]
pub(crate) struct ChatPicture {
    layer: WallpaperLayer,
    strength: f32,
}

impl ChatPicture {
    pub(crate) fn frosted(&self) -> FrostedPicture {
        self.layer.frosted()
    }

    pub(crate) fn render(self) -> impl IntoElement {
        render_picture(&self.layer, self.strength, theme::current().panel, true)
    }
}

#[cfg(test)]
impl ChatPicture {
    pub(crate) fn look(&self) -> (gpui::ImageId, Bounds<Pixels>, f32, f32) {
        let layer = &self.layer;
        (
            layer.image.id,
            layer.bounds,
            layer.fade_fraction,
            self.strength,
        )
    }
}

#[derive(Clone)]
pub(crate) enum Backdrop {
    Glass,
    Home(WallpaperLayer),
    Chat(ChatPicture),
}

impl Backdrop {
    pub(crate) fn behind_chat(&self) -> Backing {
        match self {
            Self::Chat(_) => Backing::Picture,
            Self::Glass | Self::Home(_) => Backing::Glass,
        }
    }

    pub(crate) fn behind_panel(&self) -> Backing {
        match self {
            Self::Glass => Backing::Glass,
            Self::Home(_) | Self::Chat(_) => Backing::Picture,
        }
    }
}

#[derive(Clone)]
pub(crate) struct WallpaperLayer {
    image: Arc<RenderImage>,
    frosted: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    fade_fraction: f32,
    strength: f32,
    previous: Option<PreviousSlide>,
}

impl WallpaperLayer {
    pub(crate) fn frosted(&self) -> FrostedPicture {
        FrostedPicture {
            picture: self.frosted.clone(),
            bounds: self.bounds,
        }
    }

    pub(crate) fn render(self) -> impl IntoElement {
        let backing = if self.strength < 1. {
            theme::current().panel
        } else {
            theme::wallpaper_backing()
        };
        render_picture(&self, self.strength, backing, false)
    }
}

fn crossfade_alphas(strength: f32, t: f32) -> (f32, f32) {
    let t = t.clamp(0., 1.);
    let smooth = t * t * (3. - 2. * t);
    let incoming = strength * smooth;
    let previous = if incoming < strength && incoming < 1. {
        (strength - incoming) / (1. - incoming)
    } else {
        0.
    };
    (previous, incoming)
}

fn placed_picture(image: Arc<RenderImage>, bounds: Bounds<Pixels>) -> impl IntoElement + use<> {
    img(ImageSource::Render(image))
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
}

fn render_picture(
    layer: &WallpaperLayer,
    strength: f32,
    backing: Rgba,
    is_chat: bool,
) -> impl IntoElement + use<> {
    let (prev_layer, incoming_alpha) = match &layer.previous {
        Some(prev) => {
            let (prev_alpha, incoming) = crossfade_alphas(strength, prev.progress);
            let drawn = (prev_alpha > 0.).then(|| {
                div()
                    .absolute()
                    .size_full()
                    .opacity(prev_alpha)
                    .child(placed_picture(prev.image.clone(), prev.bounds))
            });
            (drawn, incoming)
        }
        None => (None, strength),
    };
    div()
        .when(is_chat, |d| d.debug_selector(|| "chat-picture".to_owned()))
        .absolute()
        .size_full()
        .bg(backing)
        .children(prev_layer)
        .child(
            div()
                .absolute()
                .size_full()
                .opacity(incoming_alpha)
                .child(placed_picture(layer.image.clone(), layer.bounds)),
        )
        .when(layer.fade_fraction > 0., |d| {
            d.child(bottom_fade_overlay(layer.fade_fraction, backing))
        })
}

fn bottom_fade_overlay(height_fraction: f32, into: Rgba) -> impl IntoElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(gpui::relative(height_fraction))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(theme::with_alpha(into, 0.), 0.),
            gpui::linear_color_stop(theme::with_alpha(into, 0.55), 1.),
        ))
}

fn same_file(first: &Path, second: &Path) -> bool {
    first == second
        || matches!(
            (fs::canonicalize(first), fs::canonicalize(second)),
            (Ok(first), Ok(second)) if first == second
        )
}

fn is_being_copied(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(COPYING))
}

fn remove_stale(folder: &Path, kept: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir && !is_being_copied(&old) && !same_file(&old, kept) {
            let _ = fs::remove_file(old);
        }
    }
}

pub(crate) enum OwnCopy {
    AlreadyKept(PathBuf),
    New(NewCopy),
}

pub(crate) struct NewCopy {
    copying: PathBuf,
    folder: PathBuf,
    name: OsString,
}

impl Drop for NewCopy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.copying);
    }
}

pub(crate) fn copy_in(picked: &Path, folder: &Path) -> io::Result<OwnCopy> {
    static COPIES: AtomicU64 = AtomicU64::new(0);
    let name = picked
        .file_name()
        .ok_or_else(|| io::Error::other("the picture has no file name"))?;
    let kept = folder.join(name);
    if same_file(picked, &kept) {
        return Ok(OwnCopy::AlreadyKept(kept));
    }
    fs::create_dir_all(folder)?;
    let number = COPIES.fetch_add(1, Ordering::Relaxed);
    let copy = NewCopy {
        copying: folder.join(format!("{COPYING}{number}")),
        folder: folder.to_owned(),
        name: name.to_owned(),
    };
    fs::copy(picked, &copy.copying)?;
    Ok(OwnCopy::New(copy))
}

impl OwnCopy {
    pub(crate) fn keep(self) -> io::Result<PathBuf> {
        let copy = match self {
            Self::AlreadyKept(kept) => return Ok(kept),
            Self::New(copy) => copy,
        };
        let kept = copy.folder.join(&copy.name);
        fs::rename(&copy.copying, &kept)?;
        remove_stale(&copy.folder, &kept);
        Ok(kept)
    }
}

pub(crate) fn load(path: &Path) -> ImageResult<Wallpaper> {
    let picture = image::open(path)?;
    Ok(Wallpaper::sized(picture.width(), picture.height()))
}

pub(crate) fn measure(path: &Path) -> ImageResult<Wallpaper> {
    let (width, height) = image::image_dimensions(path)?;
    Ok(Wallpaper::sized(width, height))
}

impl Wallpaper {
    fn sized(width: u32, height: u32) -> Self {
        static PICTURES: AtomicU64 = AtomicU64::new(0);
        Self {
            number: PICTURES.fetch_add(1, Ordering::Relaxed),
            size: size(width as f32, height as f32),
        }
    }
}

impl Job {
    pub(crate) fn key(&self) -> RenderKey {
        self.asked.key
    }

    pub(crate) fn wait(&self) -> Duration {
        self.wait
    }

    pub(crate) fn run(self, wanted: &Weak<()>) -> Option<Rendered> {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::WallpaperProcessed);
        let is_wanted = || (wanted.strong_count() > 0).then_some(());
        let Wanted { key, scale } = self.asked;
        is_wanted()?;
        let source = image::open(&self.path)
            .inspect_err(|error| eprintln!("kratos: the wallpaper was not read: {error}"))
            .ok()?
            .into_rgba8();
        is_wanted()?;
        let mut picture = image::imageops::resize(
            &source,
            key.pixels.width.max(1),
            key.pixels.height.max(1),
            FilterType::CatmullRom,
        );
        drop(source);
        is_wanted()?;
        if key.brightness != 100 {
            picture = adjust_brightness(picture, f32::from(key.brightness) / 100.);
        }
        if key.blur > 0 {
            let sigma = f32::from(key.blur) * key.pixels.height as f32 / BLUR_REFERENCE_HEIGHT;
            picture = image::imageops::fast_blur(&picture, sigma);
        }
        is_wanted()?;
        let frosted = drawable(frosted_copy(&picture, scale));
        if key.dither {
            picture = apply_dither(&picture);
        }
        Some(Rendered {
            key,
            of: self.of,
            image: drawable(picture),
            frosted,
        })
    }
}

fn frosted_copy(picture: &RgbaImage, scale: f32) -> RgbaImage {
    let small = image::imageops::thumbnail(
        picture,
        (picture.width() / FROST_SHRINKS).max(1),
        (picture.height() / FROST_SHRINKS).max(1),
    );
    image::imageops::fast_blur(
        &small,
        frost::PICTURE_BLUR_RADIUS * scale / FROST_SHRINKS as f32,
    )
}

fn snapped(placed: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let snap = |length: Pixels| px((f32::from(length) * scale).round() / scale);
    Bounds::new(placed.origin.map(snap), placed.size.map(snap))
}

fn placement(of: Size<f32>, panel: Size<Pixels>, focus_at: Point<Pixels>) -> Bounds<Pixels> {
    let (panel_w, panel_h) = (f32::from(panel.width), f32::from(panel.height));
    let (target_x, target_y) = (f32::from(focus_at.x), f32::from(focus_at.y));
    let (focus_x, focus_y) = (FOCUS_POINT.0 * of.width, FOCUS_POINT.1 * of.height);
    let (rem_x, rem_y) = (of.width - focus_x, of.height - focus_y);
    let scale = [
        target_x / focus_x,
        (panel_w - target_x) / rem_x,
        target_y / focus_y,
        (panel_h - target_y) / rem_y,
    ]
    .into_iter()
    .fold(0., f32::max);
    Bounds::new(
        point(
            px(target_x - focus_x * scale),
            px(target_y - focus_y * scale),
        ),
        size(px(of.width * scale), px(of.height * scale)),
    )
}

fn drawable(mut picture: RgbaImage) -> Arc<RenderImage> {
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(picture)]))
}

fn adjust_brightness(mut image: RgbaImage, factor: f32) -> RgbaImage {
    for pixel in image.pixels_mut() {
        for channel in &mut pixel.0[..3] {
            *channel = (f32::from(*channel) * factor).round().clamp(0., 255.) as u8;
        }
    }
    image
}

fn apply_dither(source: &RgbaImage) -> RgbaImage {
    let (width, height) = (
        source.width() / DITHER_CELL_SIZE,
        source.height() / DITHER_CELL_SIZE,
    );
    let mut cells =
        image::imageops::resize(source, width.max(1), height.max(1), FilterType::Triangle);
    let step = 255. / f32::from(DITHER_LEVELS - 1);
    for (x, y, pixel) in cells.enumerate_pixels_mut() {
        let threshold = f32::from(BAYER[(y % 4) as usize][(x % 4) as usize]) / 16. - 0.5;
        for channel in &mut pixel.0[..3] {
            let level = (f32::from(*channel) / step + threshold).round();
            *channel = (level.clamp(0., f32::from(DITHER_LEVELS - 1)) * step).round() as u8;
        }
    }
    image::imageops::resize(&cells, source.width(), source.height(), FilterType::Nearest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(picked: &Path, folder: &Path) -> io::Result<PathBuf> {
        copy_in(picked, folder)?.keep()
    }

    #[test]
    fn a_copy_nobody_keeps_is_removed() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let picked = home.path().join("dunes.png");
        fs::write(&picked, b"pixels").expect("write the picture");
        drop(copy_in(&picked, &folder).expect("copy the picture"));
        assert_eq!(fs::read_dir(&folder).expect("list the folder").count(), 0);
    }

    #[test]
    fn a_chosen_picture_is_copied_in_and_replaces_the_last_one() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let first = home.path().join("dunes.png");
        let second = home.path().join("harbor.jpg");
        fs::write(&first, b"first").expect("write the first picture");
        fs::write(&second, b"second").expect("write the second picture");
        let kept = keep(&first, &folder).expect("keep the first picture");
        fs::remove_file(&first).expect("move the original away");
        assert_eq!(fs::read(&kept).expect("the copy reads"), b"first");
        let kept = keep(&second, &folder).expect("keep the second picture");
        assert_eq!(keep(&kept, &folder).expect("re-pick the copy"), kept);
        let left: Vec<_> = fs::read_dir(&folder)
            .expect("list the folder")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(left, ["harbor.jpg"]);
    }

    #[test]
    fn keeping_an_aliased_path_inside_the_folder_does_not_truncate_it() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let source = home.path().join("dunes.png");
        fs::write(&source, b"pixels").expect("write source");
        let kept = keep(&source, &folder).expect("keep picture");
        let alias = folder.join("..").join("wallpaper").join("dunes.png");
        assert_ne!(alias, kept);
        assert_eq!(keep(&alias, &folder).expect("re-keep alias"), kept);
        assert_eq!(fs::read(&kept).expect("bytes preserved"), b"pixels");
    }

    #[test]
    fn keeping_a_picture_skips_subdirectories_without_failing() {
        let home = tempfile::tempdir().expect("a temp folder");
        let folder = home.path().join("wallpaper");
        let nested = folder.join("archive");
        fs::create_dir_all(&nested).expect("create subdir");
        let old = folder.join("old.png");
        let next = home.path().join("new.png");
        fs::write(&old, b"old").expect("write old");
        fs::write(&next, b"new").expect("write next");
        let kept = keep(&next, &folder).expect("keep succeeds despite subdir");
        assert_eq!(fs::read(&kept).expect("new bytes"), b"new");
        assert!(!old.exists(), "old file removed");
        assert!(nested.is_dir(), "subdirectory preserved");
    }
    use image::Rgba;

    fn sample_gradient() -> RgbaImage {
        RgbaImage::from_fn(96, 48, |x, y| {
            Rgba([(x * 2) as u8, (y * 5) as u8, 128, 255])
        })
    }

    #[test]
    fn dither_quantizes_every_channel_to_palette_levels() {
        let step = 255. / f32::from(DITHER_LEVELS - 1);
        let allowed: Vec<u8> = (0..DITHER_LEVELS)
            .map(|level| (f32::from(level) * step).round() as u8)
            .collect();
        for pixel in apply_dither(&sample_gradient()).pixels() {
            for channel in &pixel.0[..3] {
                assert!(
                    allowed.contains(channel),
                    "{channel} is not one of {allowed:?}"
                );
            }
        }
    }

    #[test]
    fn dither_cells_have_uniform_color() {
        let dithered = apply_dither(&sample_gradient());
        for (x, y, pixel) in dithered.enumerate_pixels() {
            let corner = dithered.get_pixel(x - x % DITHER_CELL_SIZE, y - y % DITHER_CELL_SIZE);
            assert_eq!(pixel, corner, "pixel ({x}, {y}) differs from its cell");
        }
    }

    #[test]
    fn dither_splits_midtone_across_adjacent_levels() {
        let flat = RgbaImage::from_pixel(48, 48, Rgba([140, 140, 140, 255]));
        let mut shades: Vec<u8> = apply_dither(&flat)
            .pixels()
            .map(|pixel| pixel.0[0])
            .collect();
        shades.sort_unstable();
        shades.dedup();
        let step = 255. / f32::from(DITHER_LEVELS - 1);
        let lower = (140. / step).floor();
        let expected = [lower, lower + 1.].map(|level| (level * step).round() as u8);
        assert_eq!(shades, expected);
    }

    #[test]
    fn brightness_scales_channels_and_clamps_to_white() {
        let gray = RgbaImage::from_pixel(2, 2, Rgba([100, 100, 100, 255]));
        assert_eq!(
            adjust_brightness(gray.clone(), 0.5).get_pixel(0, 0).0,
            [50, 50, 50, 255]
        );
        assert_eq!(
            adjust_brightness(gray.clone(), 1.5).get_pixel(0, 0).0,
            [150, 150, 150, 255]
        );
        assert_eq!(
            adjust_brightness(gray, 3.).get_pixel(0, 0).0,
            [255, 255, 255, 255]
        );
    }

    #[test]
    fn clamped_settings_enforce_slider_bounds() {
        let above_max = WallpaperSettings {
            in_chats: InChats::Hidden,
            shows_in_chat: 130,
            dither: false,
            brightness: 255,
            blur: 90,
            fade: 100,
            dim: 0,
        };
        assert_eq!(
            above_max.clamped(),
            WallpaperSettings {
                in_chats: InChats::Hidden,
                shows_in_chat: 100,
                dither: false,
                brightness: 150,
                blur: 20,
                fade: 80,
                dim: 0,
            }
        );
        let below_min = WallpaperSettings {
            in_chats: InChats::Hidden,
            shows_in_chat: 0,
            dither: true,
            brightness: 0,
            blur: 0,
            fade: 0,
            dim: 0,
        };
        assert_eq!(below_min.clamped().brightness, 50);
        for slider in WallpaperSlider::ALL {
            let range = slider.range();
            assert!(range.min < range.max && range.step > 0);
            assert_eq!(
                slider.value(slider.apply(WallpaperSettings::default(), range.min)),
                range.min
            );
            assert_eq!(
                slider.value(slider.apply(WallpaperSettings::default(), range.max)),
                range.max
            );
        }
    }

    #[test]
    fn brightness_preserves_channel_ratios() {
        let adjusted =
            adjust_brightness(RgbaImage::from_pixel(1, 1, Rgba([200, 100, 50, 255])), 0.6);
        let [r, g, b, _] = adjusted.get_pixel(0, 0).0.map(f32::from);
        assert!((g / r - 0.5).abs() < 0.01 && (b / r - 0.25).abs() < 0.01);
    }

    #[test]
    fn a_dark_chat_shows_what_the_slider_says_and_a_light_one_half_of_it() {
        let settings = WallpaperSettings::default();
        let strength =
            [Appearance::Dark, Appearance::Light].map(|theme| settings.strength_in_chats(theme));
        assert_eq!(strength, [0.55, 0.275]);
    }

    #[test]
    fn smoothstep_crossfade_preserves_combined_opacity() {
        let strength = 0.55_f32;
        for step in 0..=10 {
            let t = step as f32 / 10.;
            let (prev, incoming) = crossfade_alphas(strength, t);
            let combined = incoming + prev * (1. - incoming);
            assert!(
                (combined - strength).abs() < 1e-5,
                "at t={t}: combined={combined} expected={strength}"
            );
        }
        assert_eq!(crossfade_alphas(strength, 0.), (strength, 0.));
        assert_eq!(crossfade_alphas(strength, 1.), (0., strength));
    }

    #[test]
    fn frosted_copy_stays_smooth_when_dither_is_on() {
        let flat = RgbaImage::from_pixel(64, 64, Rgba([140, 140, 140, 255]));
        let blurred = frosted_copy(&flat, 1.);
        let dithered = apply_dither(&flat);
        assert_eq!(blurred.get_pixel(4, 4).0[0], 140);
        assert_ne!(dithered.get_pixel(0, 0).0[0], dithered.get_pixel(2, 0).0[0]);
    }

    #[test]
    fn placement_aligns_focus_and_covers_panel() {
        let panel = size(px(1166.), px(846.));
        let target = point(px(583.), px(280.));
        let placed = placement(size(1920., 1080.), panel, target);
        let focus = placed.origin
            + point(
                placed.size.width * FOCUS_POINT.0,
                placed.size.height * FOCUS_POINT.1,
            );
        assert!((focus.x - target.x).abs() < px(0.01) && (focus.y - target.y).abs() < px(0.01));
        assert!(placed.origin.x <= px(0.) && placed.origin.y <= px(0.));
        assert!(placed.right() >= panel.width && placed.bottom() >= panel.height);
    }

    #[test]
    fn default_settings_align_to_every_slider_stop() {
        let defaults = WallpaperSettings::default();
        for slider in WallpaperSlider::ALL {
            let value = slider.value(defaults);
            assert!(
                slider.range().contains_stop(value),
                "{} default {value} is off-grid for {:?}",
                slider.label(),
                slider.range()
            );
        }
    }
}
