//! Stand-ins for systems other than Windows.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

use uploader_core::{credentials::CredentialSet, logging::Log, paths::AppPaths};

pub fn app_paths() -> Result<AppPaths, String> {
    Err("There is no data folder on this system.".to_owned())
}

/// Keeps credentials in memory only, because there is nothing here to encrypt a file with.
pub struct CredentialFile(PathBuf);

static CREDENTIALS: Mutex<BTreeMap<PathBuf, CredentialSet>> = Mutex::new(BTreeMap::new());

fn credentials() -> MutexGuard<'static, BTreeMap<PathBuf, CredentialSet>> {
    CREDENTIALS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

impl CredentialFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn load(&self, _: &str, _: &Log) -> Result<CredentialSet, crate::LoadError> {
        Ok(credentials().get(&self.0).cloned().unwrap_or_default())
    }

    pub fn set_aside(&self) -> std::io::Result<()> {
        self.clear()
    }

    pub fn save(&self, set: &CredentialSet) -> std::io::Result<()> {
        credentials().insert(self.0.clone(), set.clone());
        Ok(())
    }

    pub fn clear(&self) -> std::io::Result<()> {
        credentials().remove(&self.0);
        Ok(())
    }
}

pub struct SingleInstance;

impl SingleInstance {
    pub fn acquire_or_signal(_: Option<&str>) -> Option<Self> {
        Some(Self)
    }

    pub fn listen(&self, _: impl Fn() + Send + 'static) {}

    pub fn stop_listening(&self) {}
}

pub mod clipboard {
    pub fn set_text(_: &str) -> bool {
        true
    }
}

pub mod dialogs {
    use std::path::PathBuf;

    pub fn show_error(title: &str, text: &str) {
        eprintln!("{title}: {text}");
    }

    pub fn pick_files(_: isize, _: &str) -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn pick_folder(_: isize, _: &str) -> Option<PathBuf> {
        None
    }

    pub fn save_file(_: isize, _: &str, _: &str) -> Option<PathBuf> {
        None
    }
}

#[cfg(feature = "test-build")]
pub mod drag_source {
    use std::path::PathBuf;

    pub fn drag(_: &[PathBuf], _: i32, _: i32) -> Result<bool, String> {
        Err("There is no OLE on this system.".to_owned())
    }
}

pub mod drop_target {
    use std::path::PathBuf;

    // Never made on this system.
    #[allow(dead_code)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DropEvent {
        Hover(bool),
        Files(Vec<PathBuf>),
        Unreadable,
        Unusual(String),
    }

    pub fn register(_: isize, _: impl Fn(DropEvent) -> bool + 'static) -> Result<(), String> {
        Ok(())
    }
}

pub mod installer {
    use std::{fs::File, io, path::Path};

    pub fn open_locked(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    pub fn start(_: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub mod locale {
    use std::cmp::Ordering;

    use chrono::{DateTime, Local, NaiveDate, Utc};

    pub fn compare(left: &str, right: &str) -> Ordering {
        uploader_core::text::compare_ignore_case(left, right)
    }

    pub fn decimal_separator() -> String {
        ".".to_owned()
    }

    pub fn date_time(time: DateTime<Utc>) -> String {
        time.format("%-d %b %Y, %H:%M").to_string()
    }

    /// Today as "2026-08-04", for file names.
    pub fn file_date() -> String {
        Local::now().format("%Y-%m-%d").to_string()
    }

    pub fn long_date(date: NaiveDate) -> String {
        date.format("%-d %B %Y").to_string()
    }

    pub fn weekday(date: NaiveDate) -> String {
        date.format("%A").to_string()
    }
}

#[cfg(feature = "test-build")]
pub mod memory {
    pub fn private_bytes() -> u64 {
        0
    }
}

pub mod pdf {
    use crate::{PdfError, PdfPage};

    pub struct Document;

    impl Document {
        pub fn open(_: &[u8]) -> Result<Self, PdfError> {
            Err(PdfError::Unreadable)
        }

        pub fn pages(&self) -> u32 {
            0
        }

        pub fn render(&self, _: u32, _: u32) -> Result<PdfPage, PdfError> {
            Err(PdfError::Unreadable)
        }
    }
}

pub mod shell {
    use std::path::Path;

    pub fn open_url(_: &str) -> bool {
        false
    }

    pub fn open_folder(_: &Path) -> bool {
        false
    }

    pub fn open_document(_: &Path) -> bool {
        false
    }
}

pub mod notifications {
    pub fn attach(_: impl Fn(crate::TrayEvent) + 'static) -> Result<(), String> {
        Ok(())
    }

    pub fn show(_: &str, _: &str, _: bool) -> bool {
        true
    }
}

pub(crate) mod proxy {
    use crate::proxy::{Servers, Settings};

    pub fn settings() -> Settings {
        Settings::default()
    }

    pub fn automatic(_: &Settings, _: &str) -> Option<Servers> {
        None
    }
}

pub mod signature {
    use aws_lc_rs::{
        rsa::PublicKey,
        signature::{RSA_PSS_2048_8192_SHA256, UnparsedPublicKey},
    };
    use uploader_core::manifest::{self, Manifest};

    pub fn is_valid_public_key(encoded: &str) -> bool {
        manifest::decode_base64(encoded).is_some_and(|der| PublicKey::from_der(&der).is_ok())
    }

    pub fn verify(manifest: &Manifest, public_key: &str) -> bool {
        let (Ok(payload), Some(signature), Some(key)) = (
            manifest.payload(),
            manifest.signature_bytes(),
            manifest::decode_base64(public_key),
        ) else {
            return false;
        };
        let key = UnparsedPublicKey::new(&RSA_PSS_2048_8192_SHA256, key);
        key.verify(&payload, &signature).is_ok()
    }
}

pub mod startup {
    pub fn is_enabled() -> bool {
        false
    }

    pub fn set_enabled(_: bool) -> Result<(), String> {
        Err("This system has no startup entries.".to_owned())
    }
}

pub mod window {
    pub fn set_dark_title_bar(_: isize, _: bool) {}

    pub fn is_on_screen(_: i32, _: i32) -> bool {
        true
    }

    pub fn system_is_dark() -> bool {
        true
    }
}

pub fn limit_memory(_: usize) -> Result<(), String> {
    Ok(())
}
