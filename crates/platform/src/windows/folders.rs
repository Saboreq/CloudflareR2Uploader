//! Known folders.

use std::path::PathBuf;

use uploader_core::paths::{AppPaths, FOLDER_NAME};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
};

/// `%LocalAppData%\CloudflareR2Uploader`. Windows is asked directly, because the environment variable
/// may be changed.
pub fn app_paths() -> Result<AppPaths, String> {
    // SAFETY: the returned text is copied before it is freed.
    let folder = unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
            .map_err(|error| error.message())?;
        let folder = text.to_hstring().to_os_string();
        CoTaskMemFree(Some(text.0.cast()));
        folder
    };
    Ok(AppPaths::new(PathBuf::from(folder).join(FOLDER_NAME)))
}
