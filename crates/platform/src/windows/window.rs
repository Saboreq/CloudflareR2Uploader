//! The title bar and the light or dark setting of Windows.

use windows::Win32::{
    Foundation::{ERROR_SUCCESS, HWND, POINT},
    Graphics::{
        Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
    },
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
};
use windows::core::{BOOL, w};

pub fn set_dark_title_bar(window: isize, is_dark: bool) {
    let value = BOOL::from(is_dark);
    // SAFETY: the value outlives the call. Older versions of Windows return an error, which is fine.
    let _ = unsafe {
        DwmSetWindowAttribute(
            HWND(window as *mut _),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const value).cast(),
            size_of::<BOOL>() as u32,
        )
    };
}

/// Whether Windows shows apps in dark colours. Dark if it does not say.
pub fn system_is_dark() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the type filter guarantees that at most four bytes are written.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    result != ERROR_SUCCESS || value == 0
}

/// Whether a window whose corner is here can be reached with the mouse.
pub fn is_on_screen(x: i32, y: i32) -> bool {
    // Part of the title bar, because the corner itself is often just outside the screen.
    let point = POINT {
        x: x + 60,
        y: y + 12,
    };
    // SAFETY: only looks up a screen.
    !unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) }.is_invalid()
}
