//! Notifications, and what Windows tells the hidden window behind the tray icon.
//!
//! The notifications belong to the tray icon, as in 1.x. Windows 10 and 11 show them like any others, and
//! unlike the newer kind they need neither a Start menu shortcut nor an entry in the registry. The icon and
//! its window belong to Slint, which has no notifications. The constants below are those of Slint 1.19.

use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Shell::{
                DefSubclassProc, NIF_INFO, NIIF_INFO, NIIF_WARNING, NIM_MODIFY,
                NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                EnumThreadWindows, GetClassNameW, WM_APP, WM_ENDSESSION, WM_ENTERMENULOOP,
                WM_EXITMENULOOP, WM_NCDESTROY, WM_RBUTTONDOWN, WM_SETTINGCHANGE,
            },
        },
    },
    core::BOOL,
};

use crate::TrayEvent;

const CLASS: &str = "SlintSystemTrayWindow";
const ICON_MESSAGE: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;

const SUBCLASS_ID: usize = 1;

type Handler = Box<dyn Fn(TrayEvent)>;

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

/// Calls `on_event` for everything that happens to the tray icon, until the icon is removed. Call this on
/// the thread of the user interface, once, after the icon has appeared.
pub fn attach(on_event: impl Fn(TrayEvent) + 'static) -> Result<(), String> {
    let window = find_window().ok_or("The tray icon has no window.")?;
    let handler: Handler = Box::new(on_event);
    let handler = Box::into_raw(Box::new(handler));
    // SAFETY: the window belongs to this thread. `procedure` frees the handler when the window ends.
    unsafe {
        if !SetWindowSubclass(window, Some(procedure), SUBCLASS_ID, handler as usize).as_bool() {
            drop(Box::from_raw(handler));
            return Err("The window of the tray icon refused the connection.".to_owned());
        }
    }
    WINDOW.set(window);
    Ok(())
}

/// Shows a notification. Returns false if there is no tray icon to show it at.
pub fn show(title: &str, text: &str, is_warning: bool) -> bool {
    let window = WINDOW.get();
    if window.is_invalid() {
        return false;
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        uFlags: NIF_INFO,
        dwInfoFlags: if is_warning { NIIF_WARNING } else { NIIF_INFO },
        ..Default::default()
    };
    copy(title, &mut data.szInfoTitle);
    copy(text, &mut data.szInfo);
    // SAFETY: the structure is complete for the flags it has.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool()
}

/// Tells the app the same as an installer that needs it to close, a moment from now. Call this where the
/// icon was attached.
#[cfg(feature = "test-build")]
pub fn end_session_later() {
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_QUERYENDSESSION};
    const CLOSE_APP: LPARAM = LPARAM(1);
    let window = WINDOW.get().0 as usize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let window = HWND(window as *mut _);
        // SAFETY: these messages have no pointers, and Windows checks the window.
        unsafe {
            let answer = SendMessageW(window, WM_QUERYENDSESSION, None, Some(CLOSE_APP));
            assert_eq!(answer.0, 1, "the app holds up the shutdown");
            SendMessageW(window, WM_ENDSESSION, Some(WPARAM(1)), Some(CLOSE_APP));
        }
    });
}

/// Copies as much as fits before the zero at the end.
fn copy(text: &str, buffer: &mut [u16]) {
    let room = buffer.len() - 1;
    let text = uploader_core::text::truncate_utf16(text, room);
    for (to, from) in buffer.iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
}

fn find_window() -> Option<HWND> {
    unsafe extern "system" fn check(window: HWND, found: LPARAM) -> BOOL {
        let mut class = [0; 64];
        // SAFETY: `found` points to a variable of the caller, which waits for this to end.
        unsafe {
            let length = GetClassNameW(window, &mut class).max(0) as usize;
            let is_other = String::from_utf16_lossy(&class[..length]) != CLASS;
            if !is_other {
                *(found.0 as *mut HWND) = window;
            }
            is_other.into()
        }
    }
    let mut window = HWND::default();
    // SAFETY: `window` outlives the call.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(check),
            LPARAM(&raw mut window as isize),
        );
    }
    (!window.is_invalid()).then_some(window)
}

fn event(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<TrayEvent> {
    match message {
        ICON_MESSAGE if wparam.0 == ICON_ID as usize => match lparam.0 as u32 & 0xFFFF {
            NIN_BALLOONUSERCLICK => Some(TrayEvent::NotificationClicked),
            WM_RBUTTONDOWN => Some(TrayEvent::MenuRequested),
            _ => None,
        },
        WM_ENTERMENULOOP => Some(TrayEvent::MenuOpened),
        WM_EXITMENULOOP => Some(TrayEvent::MenuClosed),
        WM_SETTINGCHANGE => Some(TrayEvent::SettingsChanged),
        // Zero means that the shutdown was cancelled.
        WM_ENDSESSION if wparam.0 != 0 => Some(TrayEvent::SessionEnding),
        _ => None,
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    handler: usize,
) -> LRESULT {
    let handler = handler as *mut Handler;
    if let Some(event) = event(message, wparam, lparam) {
        // SAFETY: the handler lives until the window is destroyed.
        let handler = unsafe { &*handler };
        // A panic must not reach Windows. It is in the log already.
        let _ = catch_unwind(AssertUnwindSafe(|| handler(event)));
    }
    // SAFETY: this is the last message of the window, so nobody uses the handler afterwards.
    unsafe {
        if message == WM_NCDESTROY {
            WINDOW.set(HWND::default());
            let _ = RemoveWindowSubclass(window, Some(procedure), SUBCLASS_ID);
            drop(Box::from_raw(handler));
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SendMessageW,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_QUERYENDSESSION, WNDCLASSW,
        },
        core::w,
    };

    use super::*;

    unsafe extern "system" fn plain(w: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: passes on what Windows sent.
        unsafe { DefWindowProcW(w, m, wp, lp) }
    }

    #[test]
    fn the_window_of_the_icon_reports_what_happens() {
        assert!(attach(|_| {}).is_err());
        assert!(!show("Title", "Text", false));
        // SAFETY: a window like the one of Slint, used on one thread only.
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain),
                lpszClassName: w!("SlintSystemTrayWindow"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let events = Rc::new(RefCell::new(Vec::new()));
            let seen = events.clone();
            attach(move |event| seen.borrow_mut().push(event)).unwrap();
            let send = |message, wparam, lparam| {
                SendMessageW(window, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0
            };
            send(ICON_MESSAGE, 1, NIN_BALLOONUSERCLICK as isize);
            send(ICON_MESSAGE, 2, NIN_BALLOONUSERCLICK as isize);
            send(ICON_MESSAGE, 1, WM_RBUTTONDOWN as isize);
            send(WM_SETTINGCHANGE, 0, 0);
            assert_eq!(
                send(WM_QUERYENDSESSION, 0, 0),
                1,
                "a shutdown is never held up"
            );
            send(WM_ENDSESSION, 0, 0);
            send(WM_ENDSESSION, 1, 0);
            assert_eq!(
                *events.borrow(),
                [
                    TrayEvent::NotificationClicked,
                    TrayEvent::MenuRequested,
                    TrayEvent::SettingsChanged,
                    TrayEvent::SessionEnding,
                ]
            );
            DestroyWindow(window).unwrap();
            assert_eq!(Rc::strong_count(&events), 1, "the handler is freed");
        }
        assert!(!show("Title", "Text", false));
    }

    #[test]
    fn long_texts_are_cut_between_characters() {
        let mut buffer = [0; 5];
        copy("abc😀", &mut buffer);
        assert_eq!(buffer, [97, 98, 99, 0, 0]);
    }
}
