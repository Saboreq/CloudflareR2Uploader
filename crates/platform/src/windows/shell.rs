//! Opens files, folders and web addresses with the program Windows has for them.

use std::path::Path;

use windows::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{HSTRING, PCWSTR, w},
};

fn execute(target: &HSTRING, arguments: Option<&HSTRING>) -> bool {
    let arguments = arguments.map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr()));
    // SAFETY: all strings outlive the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            target,
            arguments,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // The documentation defines every value above 32 as success.
    result.0 as usize > 32
}

/// Opens a web address. Anything but HTTPS is refused, so that a value from outside can never start a
/// program.
pub fn open_url(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        && execute(&HSTRING::from(url), None)
}

pub fn open_folder(path: &Path) -> bool {
    path.is_dir() && execute(&HSTRING::from(path.as_os_str()), None)
}

/// Opens a picture or a PDF in the program the user has for it.
pub fn open_document(path: &Path) -> bool {
    path.is_file()
        && crate::is_document(&path.to_string_lossy())
        && execute(&HSTRING::from(path.as_os_str()), None)
}
