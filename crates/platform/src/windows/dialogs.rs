//! The Windows dialogs for files and folders. They block, so call them from a thread of their own.

use std::path::PathBuf;

use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT,
            FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS,
            FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog,
            IShellItem, SIGDN_FILESYSPATH,
        },
        UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
    },
    core::{HSTRING, Interface, PCWSTR, Result, w},
};

/// A plain message box, for errors before the app has a window of its own.
pub fn show_error(title: &str, text: &str) {
    // SAFETY: both strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR,
        );
    }
}

struct Com;

impl Com {
    fn start() -> Self {
        // SAFETY: undone in `drop`, on the same thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: matches `start`.
        unsafe { CoUninitialize() };
    }
}

/// `owner` is the handle of the window the dialog belongs to, or 0.
pub fn pick_files(owner: isize, title: &str) -> Vec<PathBuf> {
    open(owner, title, FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST).unwrap_or_default()
}

pub fn pick_folder(owner: isize, title: &str) -> Option<PathBuf> {
    open(owner, title, FOS_PICKFOLDERS).ok()?.pop()
}

/// Asks before an existing file is chosen. A name that is typed without an extension gets that of `name`.
pub fn save_file(owner: isize, title: &str, name: &str) -> Option<PathBuf> {
    let _com = Com::start();
    let save = || -> Result<PathBuf> {
        // SAFETY: COM is initialised on this thread, and all objects are dropped before `_com`.
        unsafe {
            let dialog: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetFileName(&HSTRING::from(name))?;
            if let Some(extension) = extension(name) {
                let title = HSTRING::from(format!("{} file", extension.to_uppercase()));
                let pattern = HSTRING::from(format!("*.{extension}"));
                // Windows copies the texts.
                dialog.SetFileTypes(&[
                    COMDLG_FILTERSPEC {
                        pszName: PCWSTR(title.as_ptr()),
                        pszSpec: PCWSTR(pattern.as_ptr()),
                    },
                    COMDLG_FILTERSPEC {
                        pszName: w!("All files"),
                        pszSpec: w!("*.*"),
                    },
                ])?;
                dialog.SetDefaultExtension(&HSTRING::from(extension))?;
            }
            show(&dialog.cast()?, owner, title, FOS_OVERWRITEPROMPT)?;
            path(&dialog.GetResult()?)
        }
    };
    save().ok()
}

/// The extension, if it is one that can be used in a pattern.
fn extension(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    let is_usual = !stem.is_empty()
        && !extension.is_empty()
        && extension.len() <= 12
        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric());
    is_usual.then_some(extension)
}

fn open(owner: isize, title: &str, options: FILEOPENDIALOGOPTIONS) -> Result<Vec<PathBuf>> {
    let _com = Com::start();
    // SAFETY: as in `save_file`.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        show(&dialog.cast()?, owner, title, options)?;
        let items = dialog.GetResults()?;
        (0..items.GetCount()?)
            .map(|index| path(&items.GetItemAt(index)?))
            .collect()
    }
}

/// Fails if the user cancels.
unsafe fn show(
    dialog: &IFileDialog,
    owner: isize,
    title: &str,
    options: FILEOPENDIALOGOPTIONS,
) -> Result<()> {
    // SAFETY: the caller has initialised COM.
    unsafe {
        dialog.SetOptions(dialog.GetOptions()? | options | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        dialog.Show((owner != 0).then_some(HWND(owner as *mut _)))
    }
}

unsafe fn path(item: &IShellItem) -> Result<PathBuf> {
    // SAFETY: the text is copied before it is freed.
    unsafe {
        let text = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = text.to_hstring().to_os_string();
        CoTaskMemFree(Some(text.0.cast()));
        Ok(path.into())
    }
}

#[cfg(test)]
mod tests {
    use super::extension;

    #[test]
    fn only_usual_extensions_become_a_file_type() {
        assert_eq!(extension("activity-2026.csv"), Some("csv"));
        assert_eq!(extension("a.tar.gz"), Some("gz"));
        for name in ["README", ".gitignore", "a.", "a.b;c", "version 1.5 final"] {
            assert_eq!(extension(name), None, "{name}");
        }
    }
}
