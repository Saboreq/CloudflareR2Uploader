//! Stand-ins for systems other than Windows.

use std::path::PathBuf;

use uploader_core::{credentials::CredentialSet, logging::Log, paths::AppPaths};

pub fn app_paths() -> Result<AppPaths, String> {
    Err("There is no data folder on this system.".to_owned())
}

/// Never writes credentials to disk, because there is nothing here to encrypt them.
pub struct CredentialFile;

impl CredentialFile {
    pub fn new(_: impl Into<PathBuf>) -> Self {
        Self
    }

    pub fn load(&self, _: &str, _: &Log) -> Result<CredentialSet, crate::LoadError> {
        Ok(CredentialSet::default())
    }

    pub fn set_aside(&self) -> std::io::Result<()> {
        Ok(())
    }

    pub fn save(&self, _: &CredentialSet) -> std::io::Result<()> {
        Ok(())
    }

    pub fn clear(&self) -> std::io::Result<()> {
        Ok(())
    }
}

pub struct SingleInstance;

impl SingleInstance {
    pub fn acquire(_: Option<&str>) -> Option<Self> {
        Some(Self)
    }

    pub fn signal(_: Option<&str>) -> bool {
        false
    }

    pub fn listen(&self, _: impl Fn() + Send + 'static) {}
}

pub mod clipboard {
    pub fn set_text(_: &str) -> bool {
        true
    }
}

pub mod dialogs {
    use std::path::PathBuf;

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

pub mod drop_target {
    use std::path::PathBuf;

    pub fn register(
        _: isize,
        _: impl Fn(bool) + 'static,
        _: impl Fn(Vec<PathBuf>) -> bool + 'static,
    ) -> Result<(), String> {
        Ok(())
    }
}

pub mod locale {
    use std::cmp::Ordering;

    use chrono::{DateTime, Utc};

    pub fn compare(left: &str, right: &str) -> Ordering {
        uploader_core::text::compare_ignore_case(left, right)
    }

    pub fn decimal_separator() -> String {
        ".".to_owned()
    }

    pub fn date_time(time: DateTime<Utc>) -> String {
        time.format("%-d %b %Y, %H:%M").to_string()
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
}

pub mod signature {
    use uploader_core::manifest::Manifest;

    pub fn is_valid_public_key(_: &str) -> bool {
        false
    }

    pub fn verify(_: &Manifest, _: &str) -> bool {
        false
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

    pub fn system_is_dark() -> bool {
        true
    }
}
