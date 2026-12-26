//! The entry that starts the app with Windows.

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{may_start_with_windows, startup_command};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("CloudflareR2Uploader");

fn executable() -> Option<String> {
    Some(std::env::current_exe().ok()?.to_string_lossy().into_owned())
}

fn registered() -> Option<String> {
    let mut buffer = vec![0u16; 1024];
    let mut size = size_of_val(buffer.as_slice()) as u32;
    // SAFETY: `size` is the length of the buffer in bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    // The size is in bytes and includes the zero at the end.
    let length = (size as usize / 2).checked_sub(1)?;
    (result == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buffer[..length]))
}

/// True if Windows starts this very program.
pub fn is_enabled() -> bool {
    match (registered(), executable()) {
        (Some(command), Some(path)) => command.eq_ignore_ascii_case(&startup_command(&path)),
        _ => false,
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let result = if enabled {
        let path = executable().ok_or("The program's own path is not known.")?;
        if !may_start_with_windows(&path) {
            return Err("Only an installed copy can start with Windows.".to_owned());
        }
        let command = HSTRING::from(startup_command(&path));
        let size = (command.len() + 1) * 2;
        // SAFETY: an `HSTRING` ends with a zero, which `size` includes.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                size as u32,
            )
        }
    } else {
        // SAFETY: both names are constants.
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) } {
            ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
            result => result,
        }
    };
    result.ok().map_err(|error| error.message())
}
