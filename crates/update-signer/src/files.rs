//! Reading and writing files the way the release scripts expect.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use uploader_core::text;

use crate::command::{Error, Result};

/// Opens a file for reading. While it is open nobody may write to it, unless `is_held` says that the
/// release script itself holds it open for writing.
pub fn open(path: &Path, is_held: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let share = if is_held {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ
        };
        options.share_mode(share.0);
    }
    #[cfg(not(windows))]
    let _ = is_held;
    options.open(path)
}

/// Reads a file of 1 to `most` bytes.
pub fn read(path: &Path, most: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path, false)?.take(most + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > most {
        return Err(Error::text(
            "The update manifest size is outside the supported range.",
        ));
    }
    Ok(bytes)
}

pub fn sha256(mut file: File) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            length => hash.update(&buffer[..length]),
        }
    }
    let hash = hash.finalize();
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Replaces a file in one step.
pub fn replace(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let temporary = PathBuf::from(name);
    let result = File::create_new(&temporary)
        .and_then(|mut file| {
            file.write_all(contents.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Whether two paths lead to the same file, also if one of them is relative, a link, or, on Windows,
/// written with other letters.
pub fn is_same(first: &Path, second: &Path) -> bool {
    if let (Ok(first), Ok(second)) = (first.canonicalize(), second.canonicalize())
        && first == second
    {
        return true;
    }
    let full = |path: &Path| {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let path = path.to_string_lossy().into_owned();
        path.trim_end_matches(['/', '\\']).to_owned()
    };
    let (first, second) = (full(first), full(second));
    if cfg!(windows) {
        text::eq_ignore_case(&first, &second)
    } else {
        first == second
    }
}
