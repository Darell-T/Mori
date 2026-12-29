use std::path::PathBuf;

use gpui::{Bounds, Pixels, Rgba};

const BRIGHT_SHARE: f32 = 0.1;
const SAMPLE: u32 = 64;

pub(crate) fn shade() -> Option<Rgba> {
    let picture = image::open(picture_path()?)
        .ok()?
        .thumbnail(SAMPLE, SAMPLE)
        .to_rgb8();
    bright_shade(picture.pixels().map(|pixel| pixel.0))
}

fn bright_shade(pixels: impl Iterator<Item = [u8; 3]>) -> Option<Rgba> {
    let mut colors: Vec<[u8; 3]> = pixels.collect();
    colors.sort_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    let at = ((colors.len() as f32 - 1.) * (1. - BRIGHT_SHARE)).round() as usize;
    let [r, g, b] = *colors.get(at)?;
    Some(Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    })
}

fn luminance([r, g, b]: [u8; 3]) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

#[cfg(windows)]
fn picture_path() -> Option<PathBuf> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SystemParametersInfoW,
    };
    let mut path = [0u16; 260];
    #[allow(unsafe_code, reason = "SystemParametersInfoW has no safe wrapper")]
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            path.as_mut_ptr().cast(),
            0,
        )
    };
    let length = path.iter().position(|&unit| unit == 0)?;
    (read != 0 && length > 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..length])))
}

#[cfg(not(windows))]
fn picture_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub(crate) fn keeps_still() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut animates = 1_i32;
    #[allow(unsafe_code, reason = "SystemParametersInfoW has no safe wrapper")]
    let read = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animates).cast(), 0)
    };
    read != 0 && animates == 0
}

#[cfg(not(windows))]
pub(crate) fn keeps_still() -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn is_quiet() -> bool {
    use windows::UI::Notifications::{ToastNotificationManager, ToastNotificationMode};
    use windows_sys::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, SHQueryUserNotificationState};
    let do_not_disturb = ToastNotificationManager::GetDefault()
        .and_then(|manager| manager.NotificationMode())
        .is_ok_and(|mode| mode != ToastNotificationMode::Unrestricted);
    let mut state = QUNS_ACCEPTS_NOTIFICATIONS;
    #[allow(
        unsafe_code,
        reason = "SHQueryUserNotificationState has no safe wrapper"
    )]
    let asked = unsafe { SHQueryUserNotificationState(&raw mut state) };
    do_not_disturb || (asked == 0 && state != QUNS_ACCEPTS_NOTIFICATIONS)
}

#[cfg(windows)]
pub(crate) fn play_notice_sound() {
    use windows_sys::Win32::{
        System::Diagnostics::Debug::MessageBeep, UI::WindowsAndMessaging::MB_ICONASTERISK,
    };
    #[allow(unsafe_code, reason = "MessageBeep has no safe wrapper")]
    unsafe {
        MessageBeep(MB_ICONASTERISK);
    }
}

#[cfg(not(windows))]
pub(crate) fn play_notice_sound() {}

#[cfg(not(windows))]
pub(crate) fn is_quiet() -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn show_without_focus(title: &str, place: Bounds<Pixels>, scale: f32) {
    use windows_sys::Win32::{
        Foundation::{POINT, RECT},
        Graphics::{
            Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_DONOTROUND, DwmSetWindowAttribute,
            },
            Gdi::ClientToScreen,
        },
        UI::WindowsAndMessaging::{
            FindWindowW, GetClientRect, GetWindowRect, HWND_TOPMOST, SWP_NOACTIVATE,
            SWP_SHOWWINDOW, SetWindowPos,
        },
    };
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let dots = |length: Pixels| (f32::from(length) * scale).round() as i32;
    let looks = [
        (DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE),
        (
            DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_DONOTROUND.cast_unsigned(),
        ),
    ];
    let (mut whole, mut inside) = (RECT::default(), RECT::default());
    let mut corner = POINT::default();
    #[allow(unsafe_code, reason = "none of these calls has a safe wrapper")]
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if window.is_null() {
            return;
        }
        for (look, value) in looks {
            DwmSetWindowAttribute(
                window,
                look.cast_unsigned(),
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            );
        }
        GetWindowRect(window, &raw mut whole);
        GetClientRect(window, &raw mut inside);
        ClientToScreen(window, &raw mut corner);
        SetWindowPos(
            window,
            HWND_TOPMOST,
            dots(place.origin.x) - (corner.x - whole.left),
            dots(place.origin.y) - (corner.y - whole.top),
            dots(place.size.width) + (whole.right - whole.left) - inside.right,
            dots(place.size.height) + (whole.bottom - whole.top) - inside.bottom,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn show_without_focus(_: &str, _: Bounds<Pixels>, _: f32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_is_mostly_dark_with_a_bright_patch_reads_as_bright() {
        let dark = std::iter::repeat_n([20, 20, 30], 80);
        let bright = std::iter::repeat_n([240, 240, 250], 20);
        let shade = bright_shade(dark.chain(bright)).expect("pixels");
        assert!(
            shade.r > 0.9,
            "a fifth of the picture is bright, so text crosses it"
        );
        let shade = bright_shade(std::iter::repeat_n([20, 20, 30], 100)).expect("pixels");
        assert!(shade.r < 0.1);
        assert_eq!(bright_shade(std::iter::empty()), None);
    }
}
