//! `credentials.bin`, encrypted for the current Windows user.

use std::{fs, io, path::PathBuf, slice};

use uploader_core::{
    atomic_file,
    credentials::{CredentialSet, ENTROPY},
    logging::Log,
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};
use zeroize::{Zeroize, Zeroizing};

use crate::LoadError;

pub struct CredentialFile {
    path: PathBuf,
}

impl CredentialFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the saved credentials. `single_profile_id` receives the entry of a file from before bucket
    /// profiles.
    pub fn load(&self, single_profile_id: &str, log: &Log) -> Result<CredentialSet, LoadError> {
        let encrypted = match fs::read(&self.path) {
            Ok(bytes) if bytes.is_empty() => return Ok(CredentialSet::default()),
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(CredentialSet::default());
            }
            Err(error) => {
                let message = format!("The file is unreadable: {error}");
                log.error("Credentials.Load", &message);
                return Err(LoadError::Unreadable);
            }
        };
        let result = unprotect(&encrypted)
            .map_err(|error| error.to_string())
            .and_then(|plain| {
                CredentialSet::decode(&plain, single_profile_id).map_err(|error| error.to_string())
            });
        result.map_err(|error| {
            log.warning(
                "Credentials.Load",
                &format!("Saved credentials could not be decrypted for this Windows user: {error}"),
            );
            LoadError::Undecryptable
        })
    }

    /// Keeps a file that cannot be decrypted, before a new one takes its place.
    pub fn set_aside(&self) -> io::Result<()> {
        let mut name = self.path.clone().into_os_string();
        name.push(".invalid");
        fs::rename(&self.path, name)
    }

    pub fn save(&self, credentials: &CredentialSet) -> io::Result<()> {
        let encrypted = protect(&credentials.encode()).map_err(io::Error::other)?;
        atomic_file::write(&self.path, &encrypted)
    }

    /// Overwrites the file before deleting it.
    pub fn clear(&self) -> io::Result<()> {
        let length = match fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if length < 64 * 1024 {
            // The contents are encrypted anyway, so failing to do this is not a reason to keep them.
            let _ = fs::write(&self.path, vec![0; length as usize]);
        }
        fs::remove_file(&self.path)
    }
}

type Transform = fn(
    &CRYPT_INTEGER_BLOB,
    &CRYPT_INTEGER_BLOB,
    &mut CRYPT_INTEGER_BLOB,
) -> windows::core::Result<()>;

fn protect(plain: &[u8]) -> windows::core::Result<Zeroizing<Vec<u8>>> {
    transform(plain, |input, entropy, output| {
        // SAFETY: the blobs describe memory that outlives the call.
        unsafe {
            CryptProtectData(
                input,
                PCWSTR::null(),
                Some(entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

fn unprotect(encrypted: &[u8]) -> windows::core::Result<Zeroizing<Vec<u8>>> {
    transform(encrypted, |input, entropy, output| {
        // SAFETY: as above.
        unsafe {
            CryptUnprotectData(
                input,
                None,
                Some(entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

fn transform(input: &[u8], run: Transform) -> windows::core::Result<Zeroizing<Vec<u8>>> {
    let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    run(&blob(input), &blob(ENTROPY), &mut output)?;
    // SAFETY: on success Windows returns `cbData` bytes that the caller has to free. They may be
    // secret, so they are wiped first.
    unsafe {
        let bytes = slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let copy = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uploader_core::credentials::Credentials;

    const FIRST: &str = "7f1c2b3a4d5e6f708192a3b4c5d6e7f8";
    const SECOND: &str = "8e2d3c4b5a6f70819243b5c6d7e8f901";

    fn sample() -> CredentialSet {
        let mut set = CredentialSet::default();
        set.set(
            FIRST,
            Credentials::new("made-up-id-1", "made-up-secret-zażółć"),
        );
        set.set(SECOND, Credentials::new("made-up-id-2", "made-up-secret-2"));
        set
    }

    fn log(directory: &tempfile::TempDir) -> Log {
        Log::new(directory.path().join("Logs"), 1)
    }

    #[test]
    fn credentials_are_encrypted_and_read_back() {
        let directory = tempfile::tempdir().unwrap();
        let file = CredentialFile::new(directory.path().join("credentials.bin"));
        let log = log(&directory);
        assert_eq!(file.load("", &log), Ok(CredentialSet::default()));
        file.save(&sample()).unwrap();
        let stored = fs::read(&file.path).unwrap();
        assert!(!stored.windows(7).any(|bytes| bytes == b"made-up"));
        assert_eq!(file.load("", &log), Ok(sample()));

        file.clear().unwrap();
        file.clear().unwrap();
        assert!(!file.path.exists());
    }

    #[test]
    fn credentials_that_cannot_be_read_are_not_mistaken_for_none() {
        let directory = tempfile::tempdir().unwrap();
        let file = CredentialFile::new(directory.path().join("credentials.bin"));
        let load = || file.load("", &log(&directory));
        fs::write(&file.path, b"").unwrap();
        assert_eq!(load(), Ok(CredentialSet::default()));
        fs::write(&file.path, b"not encrypted").unwrap();
        assert_eq!(load(), Err(LoadError::Undecryptable));
        file.set_aside().unwrap();
        assert_eq!(load(), Ok(CredentialSet::default()));
        let kept = directory.path().join("credentials.bin.invalid");
        assert_eq!(fs::read(kept).unwrap(), b"not encrypted");

        fs::create_dir(&file.path).unwrap();
        assert_eq!(load(), Err(LoadError::Unreadable));
    }

    /// CI lets the .NET app write one file and read the other.
    #[test]
    fn files_are_exchanged_with_dotnet() {
        let Some(folder) = std::env::var_os("DOTNET_CHECK_DIR").map(PathBuf::from) else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let from_dotnet = CredentialFile::new(folder.join("from-dotnet/credentials.bin"));
        assert_eq!(from_dotnet.load("", &log(&directory)), Ok(sample()));
        let to_dotnet = CredentialFile::new(folder.join("from-rust/credentials.bin"));
        to_dotnet.save(&sample()).unwrap();
    }
}
