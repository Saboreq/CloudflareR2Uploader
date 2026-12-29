//! Holds and starts the installer of an update.

use std::{fs::File, io, os::windows::fs::OpenOptionsExt, path::Path, process::Command};

use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

/// The same as in 1.x: a progress window, no questions, and `UPDATE=1`, which starts the app again.
const ARGUMENTS: [&str; 5] = [
    "/SILENT",
    "/SUPPRESSMSGBOXES",
    "/NORESTART",
    "/CLOSEAPPLICATIONS",
    "/UPDATE=1",
];

/// Opens a file so that nobody can change, replace, rename or delete it until it is closed.
pub fn open_locked(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
}

/// Starts exactly this file, without asking the shell what to do with it.
pub fn start(path: &Path) -> io::Result<()> {
    Command::new(path).args(ARGUMENTS).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_locked_installer_cannot_be_changed_but_started() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Setup.exe");
        let system = std::env::var_os("SystemRoot").unwrap();
        fs::copy(Path::new(&system).join("System32/hostname.exe"), &path).unwrap();
        let lock = open_locked(&path).unwrap();
        assert!(File::options().write(true).open(&path).is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, folder.path().join("other.exe")).is_err());
        assert!(File::open(&path).is_ok());
        start(&path).unwrap();
        drop(lock);
    }

    #[test]
    fn a_file_in_use_by_a_writer_cannot_be_locked() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Setup.exe");
        let _writer = File::create(&path).unwrap();
        assert!(open_locked(&path).is_err());
    }
}
