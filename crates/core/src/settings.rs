//! `settings.json`, shared with the 1.x app.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::{atomic_file, logging::Log, multipart::MIB, object_key, text};

pub const SCHEMA_VERSION: i32 = 2;

/// Defines an enum that is stored as a number. Unknown numbers read as the default.
macro_rules! stored_enum {
    ($(#[$meta:meta])* $name:ident { $first:ident = $first_value:literal $(, $variant:ident = $value:literal)* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum $name { #[default] $first = $first_value $(, $variant = $value)* }

        impl $name {
            pub fn from_stored(value: i32) -> Option<Self> {
                match value {
                    $first_value => Some(Self::$first),
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub fn stored(self) -> i32 {
                self as i32
            }
        }
    };
}
pub(crate) use stored_enum;

stored_enum!(
    /// The palette the app draws with.
    Theme { Dark = 0, Light = 1, System = 2 }
);
stored_enum!(
    /// What to do when the destination key already exists.
    OverwriteBehavior { Ask = 0, Overwrite = 1, Skip = 2, Rename = 3 }
);
stored_enum!(SortColumn { Name = 0, Type = 1, Size = 2, Modified = 3 });
stored_enum!(SortDirection { Ascending = 0, Descending = 1 });

/// One bucket with its connection. Credentials are stored separately, under `id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BucketProfile {
    #[serde(deserialize_with = "text_or_null")]
    pub id: String,
    #[serde(deserialize_with = "text_or_null")]
    pub account_id: String,
    #[serde(deserialize_with = "text_or_null")]
    pub bucket_name: String,
    #[serde(deserialize_with = "text_or_null")]
    pub custom_endpoint: String,
    #[serde(deserialize_with = "text_or_null")]
    pub public_base_url: String,
    /// Fields from a newer version, which are written back unchanged.
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Default for BucketProfile {
    fn default() -> Self {
        Self {
            id: new_id(),
            account_id: String::new(),
            bucket_name: String::new(),
            custom_endpoint: String::new(),
            public_base_url: String::new(),
            unknown: Map::new(),
        }
    }
}

impl BucketProfile {
    pub fn display_name(&self) -> String {
        if !self.bucket_name.trim().is_empty() {
            self.bucket_name.trim().to_owned()
        } else if !self.account_id.trim().is_empty() {
            format!("Bucket on {}", self.account_id.trim())
        } else {
            "New bucket".to_owned()
        }
    }

    /// The address requests go to, or nothing if the profile is incomplete.
    pub fn service_url(&self) -> Option<String> {
        let custom = self.custom_endpoint.trim().trim_end_matches('/');
        if !custom.is_empty() {
            let scheme = if custom.contains("://") {
                ""
            } else {
                "https://"
            };
            return Some(format!("{scheme}{custom}"));
        }
        let account = self.account_id.trim();
        (!account.is_empty()).then(|| format!("https://{account}.r2.cloudflarestorage.com"))
    }

    fn clean(&mut self) {
        for field in [
            &mut self.id,
            &mut self.account_id,
            &mut self.bucket_name,
            &mut self.custom_endpoint,
            &mut self.public_base_url,
        ] {
            trim(field);
        }
        if self.id.is_empty() {
            self.id = new_id();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    // The four connection fields repeat the active profile, because older versions read them.
    #[serde(deserialize_with = "text_or_null")]
    pub account_id: String,
    #[serde(deserialize_with = "text_or_null")]
    pub bucket_name: String,
    #[serde(deserialize_with = "text_or_null")]
    pub custom_endpoint: String,
    #[serde(deserialize_with = "text_or_null")]
    pub public_base_url: String,
    #[serde(deserialize_with = "text_or_null")]
    pub key_prefix: String,
    #[serde(rename = "multipartThresholdMiB")]
    pub multipart_threshold_mib: i32,
    #[serde(rename = "partSizeMiB")]
    pub part_size_mib: i32,
    pub parallel_parts: i32,
    pub retry_attempts: i32,
    pub remember_credentials: bool,
    pub preserve_folder_structure: bool,
    pub overwrite_behavior: i32,
    pub log_retention_days: i32,
    #[serde(deserialize_with = "profiles_or_null")]
    pub bucket_profiles: Vec<BucketProfile>,
    #[serde(deserialize_with = "text_or_null")]
    pub active_bucket_profile_id: String,
    pub browser_sort_column: i32,
    pub browser_sort_direction: i32,
    pub details_panel_visible: bool,
    pub details_panel_width: i32,
    pub details_selected_tab: i32,
    pub close_to_tray: bool,
    pub minimize_to_tray: bool,
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub show_tray_notifications: bool,
    pub check_for_updates_automatically: bool,
    pub schema_version: i32,
    pub theme: i32,
    pub temporary_link_expiry_hours: i32,
    pub prefer_public_urls: bool,
    #[serde(rename = "verifyETagAfterUpload")]
    pub verify_etag_after_upload: bool,
    pub continue_transfers_while_minimized: bool,
    pub confirm_deletes: bool,
    pub forget_credentials_on_exit: bool,
    pub activity_retention_days: i32,
    pub notify_on_transfer_complete: bool,
    pub notify_on_transfer_failure: bool,
    pub notify_on_connection_error: bool,
    pub notify_on_update_available: bool,
    /// Fields from a newer version, which are written back unchanged.
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Default for Settings {
    /// The values for fields that a file does not have. `schema_version` is 0 there, which marks a
    /// file from before versions existed.
    fn default() -> Self {
        Self {
            account_id: String::new(),
            bucket_name: String::new(),
            custom_endpoint: String::new(),
            public_base_url: String::new(),
            key_prefix: String::new(),
            multipart_threshold_mib: 100,
            part_size_mib: 64,
            parallel_parts: 4,
            retry_attempts: 5,
            remember_credentials: false,
            preserve_folder_structure: true,
            overwrite_behavior: OverwriteBehavior::Ask.stored(),
            log_retention_days: 14,
            bucket_profiles: Vec::new(),
            active_bucket_profile_id: String::new(),
            browser_sort_column: SortColumn::Name.stored(),
            browser_sort_direction: SortDirection::Ascending.stored(),
            details_panel_visible: true,
            details_panel_width: 360,
            details_selected_tab: 0,
            close_to_tray: true,
            minimize_to_tray: true,
            start_with_windows: false,
            start_minimized: false,
            show_tray_notifications: true,
            check_for_updates_automatically: true,
            schema_version: 0,
            theme: Theme::Dark.stored(),
            temporary_link_expiry_hours: 24,
            prefer_public_urls: false,
            verify_etag_after_upload: true,
            continue_transfers_while_minimized: true,
            confirm_deletes: true,
            forget_credentials_on_exit: false,
            activity_retention_days: 30,
            notify_on_transfer_complete: true,
            notify_on_transfer_failure: true,
            notify_on_connection_error: true,
            notify_on_update_available: true,
            unknown: Map::new(),
        }
    }
}

impl Settings {
    /// Settings for a first start.
    pub fn fresh() -> Self {
        let mut settings = Self {
            schema_version: SCHEMA_VERSION,
            ..Self::default()
        };
        settings.clean();
        settings
    }

    pub fn theme(&self) -> Theme {
        Theme::from_stored(self.theme).unwrap_or_default()
    }

    pub fn overwrite_behavior(&self) -> OverwriteBehavior {
        OverwriteBehavior::from_stored(self.overwrite_behavior).unwrap_or_default()
    }

    pub fn sort(&self) -> (SortColumn, SortDirection) {
        (
            SortColumn::from_stored(self.browser_sort_column).unwrap_or_default(),
            SortDirection::from_stored(self.browser_sort_direction).unwrap_or_default(),
        )
    }

    pub fn multipart_threshold(&self) -> u64 {
        self.multipart_threshold_mib.max(0) as u64 * MIB
    }

    pub fn part_size(&self) -> u64 {
        self.part_size_mib.max(0) as u64 * MIB
    }

    pub fn temporary_link_expiry(&self) -> Duration {
        Duration::from_secs(self.temporary_link_expiry_hours.max(1) as u64 * 60 * 60)
    }

    /// The selected bucket. `clean` guarantees that there is one.
    pub fn active_profile(&self) -> &BucketProfile {
        self.profile(&self.active_bucket_profile_id)
            .or(self.bucket_profiles.first())
            .expect("cleaned settings always have a bucket profile")
    }

    pub fn profile(&self, id: &str) -> Option<&BucketProfile> {
        self.bucket_profiles
            .iter()
            .find(|profile| text::eq_ignore_case(&profile.id, id))
    }

    pub fn select_profile(&mut self, id: &str) -> bool {
        let Some(profile) = self.profile(id) else {
            return false;
        };
        self.active_bucket_profile_id = profile.id.clone();
        self.copy_active_profile();
        true
    }

    /// Brings every value into its allowed range.
    pub fn clean(&mut self) {
        for field in [
            &mut self.account_id,
            &mut self.bucket_name,
            &mut self.custom_endpoint,
            &mut self.public_base_url,
        ] {
            trim(field);
        }
        self.key_prefix = object_key::normalize(&self.key_prefix);
        limit(&mut self.multipart_threshold_mib, 5, 5 * 1024, 100);
        limit(&mut self.part_size_mib, 5, 5 * 1024, 64);
        limit(&mut self.parallel_parts, 1, 8, 4);
        limit(&mut self.retry_attempts, 1, 10, 5);
        limit(&mut self.log_retention_days, 1, 365, 14);
        limit(&mut self.details_panel_width, 240, 700, 360);
        limit(&mut self.temporary_link_expiry_hours, 1, 24 * 7, 24);
        limit(&mut self.activity_retention_days, 1, 365, 30);
        self.overwrite_behavior = self.overwrite_behavior().stored();
        let (column, direction) = self.sort();
        self.browser_sort_column = column.stored();
        self.browser_sort_direction = direction.stored();
        self.theme = self.theme().stored();
        // 1.x knew two tabs and shows the first one for any other number.
        if !(0..=2).contains(&self.details_selected_tab) {
            self.details_selected_tab = 0;
        }
        self.schema_version = self.schema_version.max(0);
        self.clean_profiles();
    }

    fn clean_profiles(&mut self) {
        if self.bucket_profiles.is_empty() {
            // Files from before bucket profiles describe their only bucket in the top-level fields.
            self.bucket_profiles.push(BucketProfile {
                account_id: self.account_id.clone(),
                bucket_name: self.bucket_name.clone(),
                custom_endpoint: self.custom_endpoint.clone(),
                public_base_url: self.public_base_url.clone(),
                ..BucketProfile::default()
            });
        }
        let mut seen: Vec<String> = Vec::new();
        // From the end, so that of two profiles with the same id the last one keeps it, as before.
        for profile in self.bucket_profiles.iter_mut().rev() {
            profile.clean();
            while seen.iter().any(|id| text::eq_ignore_case(id, &profile.id)) {
                profile.id = new_id();
            }
            seen.push(profile.id.clone());
        }
        self.active_bucket_profile_id = self.active_profile().id.clone();
        self.copy_active_profile();
    }

    fn copy_active_profile(&mut self) {
        let active = self.active_profile().clone();
        self.account_id = active.account_id;
        self.bucket_name = active.bucket_name;
        self.custom_endpoint = active.custom_endpoint;
        self.public_base_url = active.public_base_url;
    }

    /// Upgrades old settings. Returns the version they had, if anything changed. Settings from a newer
    /// version of the app are left as they are.
    fn migrate(&mut self) -> Option<i32> {
        let from = self.schema_version.max(1);
        if from >= SCHEMA_VERSION {
            return None;
        }
        // The first version had only a dark theme, one notification switch, and no delete question.
        self.theme = Theme::Dark.stored();
        self.prefer_public_urls = !self.public_base_url.trim().is_empty();
        self.verify_etag_after_upload = true;
        self.continue_transfers_while_minimized = true;
        self.confirm_deletes = true;
        self.forget_credentials_on_exit = false;
        self.notify_on_transfer_complete = self.show_tray_notifications;
        self.notify_on_transfer_failure = self.show_tray_notifications;
        self.notify_on_connection_error = self.show_tray_notifications;
        self.notify_on_update_available = self.check_for_updates_automatically;
        self.schema_version = SCHEMA_VERSION;
        self.clean();
        Some(from)
    }
}

/// Where loaded settings came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    File,
    /// There was no file yet.
    New,
    /// The file was damaged. It was moved to `settings.json.invalid`.
    Damaged,
    /// The file exists but could not be read, for example because it is locked. It was not touched, and
    /// saving would replace it.
    Unreadable(String),
}

pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self, log: &Log) -> (Settings, Source) {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return (Settings::fresh(), Source::New);
            }
            Err(error) => {
                log.error(
                    "Settings.Load",
                    &format!("The settings file could not be read: {error}"),
                );
                return (Settings::fresh(), Source::Unreadable(error.to_string()));
            }
        };
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let mut settings: Settings = match serde_json::from_slice(json) {
            Ok(settings) => settings,
            Err(error) => {
                log.error(
                    "Settings.Load",
                    &format!("The settings file is damaged: {error}"),
                );
                let _ = fs::rename(&self.path, self.sibling(".invalid"));
                return (Settings::fresh(), Source::Damaged);
            }
        };
        settings.clean();
        if let Some(from) = settings.migrate() {
            log.info(
                "Settings.Migrate",
                &format!("Settings upgraded from schema {from}."),
            );
            // Kept once, so that going back to an older version stays possible.
            let backup = self.sibling(&format!(".schema{from}.bak"));
            if !backup.exists() {
                let _ = fs::copy(&self.path, backup);
            }
            if let Err(error) = self.save(&mut settings) {
                log.error(
                    "Settings.Save",
                    &format!("The settings file could not be written: {error}"),
                );
            }
        }
        (settings, Source::File)
    }

    pub fn save(&self, settings: &mut Settings) -> io::Result<()> {
        settings.clean();
        let json = serde_json::to_vec_pretty(settings)?;
        atomic_file::write(&self.path, &json)
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(suffix);
        name.into()
    }
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn trim(text: &mut String) {
    let trimmed = text.trim();
    if trimmed.len() != text.len() {
        *text = trimmed.to_owned();
    }
}

/// Zero and below mean "not set".
fn limit(value: &mut i32, min: i32, max: i32, fallback: i32) {
    *value = if *value <= 0 {
        fallback
    } else {
        (*value).clamp(min, max)
    };
}

fn text_or_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

fn profiles_or_null<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<BucketProfile>, D::Error> {
    let profiles: Option<Vec<Option<BucketProfile>>> = Option::deserialize(d)?;
    Ok(profiles.unwrap_or_default().into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        store: SettingsStore,
        log: Log,
    }

    fn fixture(json: Option<&str>) -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(directory.path().join("settings.json"));
        if let Some(json) = json {
            fs::write(store.path(), json).unwrap();
        }
        let log = Log::new(directory.path().join("Logs"), 1);
        Fixture {
            _directory: directory,
            store,
            log,
        }
    }

    #[test]
    fn out_of_range_values_are_limited() {
        let mut settings = Settings {
            browser_sort_column: 99,
            browser_sort_direction: 99,
            details_panel_width: 9999,
            details_selected_tab: 99,
            parallel_parts: 50,
            retry_attempts: -3,
            theme: 7,
            key_prefix: r"//releases\stable//".to_owned(),
            ..Settings::default()
        };
        settings.clean();
        assert_eq!(
            settings.sort(),
            (SortColumn::Name, SortDirection::Ascending)
        );
        assert_eq!(settings.details_panel_width, 700);
        assert_eq!(settings.details_selected_tab, 0);
        assert_eq!(settings.parallel_parts, 8);
        assert_eq!(settings.retry_attempts, 5);
        assert_eq!(settings.theme(), Theme::Dark);
        assert_eq!(settings.key_prefix, "releases/stable");
    }

    #[test]
    fn a_missing_file_gives_current_defaults() {
        let f = fixture(None);
        let (settings, source) = f.store.load(&f.log);
        assert_eq!(source, Source::New);
        assert_eq!(settings.schema_version, SCHEMA_VERSION);
        assert_eq!(settings.bucket_profiles.len(), 1);
        assert!(!f.store.path().exists());
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let f = fixture(Some("{ definitely not json"));
        let (settings, source) = f.store.load(&f.log);
        assert_eq!(source, Source::Damaged);
        assert_eq!(settings.multipart_threshold_mib, 100);
        assert!(!f.store.path().exists());
        let kept = fs::read_to_string(f.store.sibling(".invalid")).unwrap();
        assert_eq!(kept, "{ definitely not json");
    }

    #[test]
    fn an_unreadable_file_is_not_touched() {
        let f = fixture(None);
        fs::create_dir(f.store.path()).unwrap();
        assert!(matches!(f.store.load(&f.log).1, Source::Unreadable(_)));
        assert!(f.store.path().is_dir());
    }

    #[test]
    fn a_single_legacy_connection_becomes_a_profile() {
        let f = fixture(Some(
            r#"{"accountId":"legacy-account","bucketName":"legacy-bucket"}"#,
        ));
        let (settings, _) = f.store.load(&f.log);
        assert_eq!(settings.bucket_profiles.len(), 1);
        let profile = settings.active_profile();
        assert_eq!(profile.id, settings.active_bucket_profile_id);
        assert_eq!(profile.account_id, "legacy-account");
        assert_eq!(profile.bucket_name, "legacy-bucket");
    }

    #[test]
    fn migration_keeps_the_original_once() {
        let original = r#"{"accountId":"a","showTrayNotifications":false}"#;
        let f = fixture(Some(original));
        let (settings, _) = f.store.load(&f.log);
        assert!(!settings.notify_on_transfer_failure);
        assert!(settings.notify_on_update_available);
        let backup = f.store.sibling(".schema1.bak");
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        let (again, _) = f.store.load(&f.log);
        assert_eq!(again, settings, "a second load changes nothing");
    }

    #[test]
    fn newer_files_keep_their_version_and_unknown_fields() {
        let f = fixture(Some(
            r#"{"schemaVersion":7,"futureOption":{"a":[1,2]},
                "bucketProfiles":[null,{"id":"P","jurisdiction":"eu"}],"accountId":null}"#,
        ));
        let (mut settings, _) = f.store.load(&f.log);
        assert_eq!(settings.schema_version, 7);
        f.store.save(&mut settings).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(f.store.path()).unwrap()).unwrap();
        assert_eq!(saved["futureOption"]["a"][1], 2);
        assert_eq!(saved["bucketProfiles"][0]["jurisdiction"], "eu");
        assert_eq!(saved["schemaVersion"], 7);
    }

    #[test]
    fn profiles_with_the_same_id_are_told_apart() {
        let profile = |name: &str| BucketProfile {
            id: "same".to_owned(),
            bucket_name: name.to_owned(),
            ..BucketProfile::default()
        };
        let mut settings = Settings {
            bucket_profiles: vec![profile("one"), profile("two")],
            ..Settings::default()
        };
        settings.clean();
        assert_ne!(
            settings.bucket_profiles[0].id,
            settings.bucket_profiles[1].id
        );
        assert_eq!(settings.profile("SAME").unwrap().bucket_name, "two");
        assert!(settings.select_profile("same"));
        assert_eq!(settings.bucket_name, "two");
        assert!(!settings.select_profile("missing"));
    }

    #[test]
    fn service_urls_prefer_the_custom_endpoint() {
        let mut profile = BucketProfile::default();
        assert_eq!(profile.service_url(), None);
        profile.account_id = "abc".to_owned();
        let expected = "https://abc.r2.cloudflarestorage.com";
        assert_eq!(profile.service_url().as_deref(), Some(expected));
        profile.custom_endpoint = " s3.example.com/ ".to_owned();
        assert_eq!(
            profile.service_url().as_deref(),
            Some("https://s3.example.com")
        );
    }
}
