//! What is being edited in the settings, and what is wrong with it.

use uploader_core::{
    credentials::{CredentialSet, Credentials},
    settings::{BucketProfile, Settings},
};
use url::Url;

use crate::SettingsValues;

/// Hours a temporary link can last.
const EXPIRY: [i32; 5] = [1, 6, 24, 72, 168];
/// 5 GB, the largest part R2 accepts.
const MOST_MIB: i32 = 5 * 1024;

pub struct Draft {
    /// What the app uses now.
    saved: Settings,
    saved_credentials: CredentialSet,
    /// With every edit whose text can be used.
    settings: Settings,
    credentials: CredentialSet,
    /// The profile that is being edited.
    selected: String,
    // Texts as they were typed, which may be wrong.
    endpoint: String,
    threshold: String,
    part_size: String,
    retention: String,
    /// The app uses these values already, but they are not on the disk.
    pub is_unwritten: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Problems {
    pub endpoint: Option<&'static str>,
    pub public_base_url: Option<&'static str>,
    pub threshold: Option<String>,
    pub part_size: Option<String>,
    pub retention: Option<String>,
    /// Something is wrong with a profile that is not selected.
    pub in_other_profile: bool,
}

impl Problems {
    pub fn any(&self) -> bool {
        *self != Self::default()
    }
}

impl Draft {
    /// Something else changed this option. It is not an edit of the user.
    pub fn set_startup(&mut self, is_on: bool) {
        self.saved.start_with_windows = is_on;
        self.settings.start_with_windows = is_on;
    }

    pub fn new(settings: Settings, get: impl Fn(&str) -> Option<Credentials>) -> Self {
        let mut credentials = CredentialSet::default();
        for profile in &settings.bucket_profiles {
            if let Some(found) = get(&profile.id) {
                credentials.set(&profile.id, found);
            }
        }
        let mut draft = Self {
            selected: settings.active_bucket_profile_id.clone(),
            endpoint: String::new(),
            threshold: settings.multipart_threshold_mib.to_string(),
            part_size: settings.part_size_mib.to_string(),
            retention: settings.activity_retention_days.to_string(),
            saved: settings.clone(),
            settings,
            saved_credentials: credentials.clone(),
            credentials,
            is_unwritten: false,
        };
        draft.endpoint = shown_endpoint(draft.profile());
        draft
    }

    // Profiles

    pub fn profiles(&self) -> &[BucketProfile] {
        &self.settings.bucket_profiles
    }

    pub fn profile(&self) -> &BucketProfile {
        &self.settings.bucket_profiles[self.position()]
    }

    /// The selected profile in `profiles`.
    pub fn position(&self) -> usize {
        let is_selected = |profile: &BucketProfile| profile.id == self.selected;
        self.profiles().iter().position(is_selected).unwrap_or(0)
    }

    pub fn is_in_use(&self, profile: &BucketProfile) -> bool {
        profile.id == self.settings.active_bucket_profile_id
    }

    pub fn select(&mut self, position: usize) {
        if let Some(profile) = self.settings.bucket_profiles.get(position) {
            self.selected = profile.id.clone();
            self.endpoint = shown_endpoint(profile);
        }
    }

    /// Adds an empty profile, which is in use once it is saved.
    pub fn add_profile(&mut self) {
        let profile = BucketProfile::default();
        self.settings.active_bucket_profile_id = profile.id.clone();
        self.settings.bucket_profiles.push(profile);
        self.select(self.settings.bucket_profiles.len() - 1);
    }

    /// Removes the selected profile. The last one stays.
    pub fn remove_profile(&mut self) {
        if self.profiles().len() < 2 {
            return;
        }
        let position = self.position();
        let removed = self.settings.bucket_profiles.remove(position);
        self.credentials.remove(&removed.id);
        if self.is_in_use(&removed) {
            let is_kept = self.settings.profile(&self.saved.active_bucket_profile_id);
            let next = is_kept.unwrap_or(&self.settings.bucket_profiles[0]);
            self.settings.active_bucket_profile_id = next.id.clone();
        }
        self.select(position.min(self.profiles().len() - 1));
    }

    // Values

    pub fn credentials(&self) -> Credentials {
        credentials_of(&self.credentials, &self.selected)
    }

    pub fn has_saved_credentials(&self) -> bool {
        !self.saved_credentials.is_empty()
    }

    /// The hours that can be chosen, with the one from the file if it is another one.
    fn expiry_hours(&self) -> Vec<i32> {
        let mut hours = EXPIRY.to_vec();
        if !hours.contains(&self.saved.temporary_link_expiry_hours) {
            hours.push(self.saved.temporary_link_expiry_hours);
            hours.sort_unstable();
        }
        hours
    }

    pub fn expiry_choices(&self) -> Vec<String> {
        let name = |hours: i32| match hours {
            1 => "1 hour".to_owned(),
            hours if hours > 24 && hours % 24 == 0 => format!("{} days", hours / 24),
            hours => format!("{hours} hours"),
        };
        self.expiry_hours().into_iter().map(name).collect()
    }

    pub fn values(&self) -> SettingsValues {
        let (settings, profile) = (&self.settings, self.profile());
        let expiry = self.expiry_hours();
        let is_expiry = |hours: &i32| *hours == settings.temporary_link_expiry_hours;
        SettingsValues {
            account_id: profile.account_id.as_str().into(),
            bucket_name: profile.bucket_name.as_str().into(),
            endpoint: self.endpoint.as_str().into(),
            public_base_url: profile.public_base_url.as_str().into(),
            link_expiry: expiry.iter().position(is_expiry).unwrap_or(0) as i32,
            parallel_parts: settings.parallel_parts - 1,
            retries: settings.retry_attempts - 1,
            theme: settings.theme,
            threshold: self.threshold.as_str().into(),
            part_size: self.part_size.as_str().into(),
            retention: self.retention.as_str().into(),
            prefer_public_urls: settings.prefer_public_urls,
            remember_credentials: settings.remember_credentials,
            forget_on_exit: settings.forget_credentials_on_exit,
            verify_etag: settings.verify_etag_after_upload,
            start_with_windows: settings.start_with_windows,
            start_minimized: settings.start_minimized,
            close_to_tray: settings.close_to_tray,
            minimize_to_tray: settings.minimize_to_tray,
            continue_minimized: settings.continue_transfers_while_minimized,
            confirm_deletes: settings.confirm_deletes,
            show_notifications: settings.show_tray_notifications,
            notify_complete: settings.notify_on_transfer_complete,
            notify_failure: settings.notify_on_transfer_failure,
            notify_connection: settings.notify_on_connection_error,
            notify_update: settings.notify_on_update_available,
            check_for_updates: settings.check_for_updates_automatically,
        }
    }

    /// Takes over what is on the page. The endpoint follows the account while it is the usual one.
    pub fn change(&mut self, values: &SettingsValues, credentials: Credentials) {
        let position = self.position();
        let usual = usual_endpoint(&self.profile().account_id);
        let account = values.account_id.trim();
        self.endpoint = values.endpoint.to_string();
        let typed = self.endpoint.trim();
        if account != self.profile().account_id
            && (typed.is_empty() || typed.eq_ignore_ascii_case(&usual))
        {
            self.endpoint = usual_endpoint(account);
        }
        let endpoint = self.endpoint.trim();
        let is_usual = endpoint.eq_ignore_ascii_case(&usual_endpoint(account));
        let profile = &mut self.settings.bucket_profiles[position];
        profile.custom_endpoint = if is_usual { "" } else { endpoint }.to_owned();
        profile.account_id = account.to_owned();
        profile.bucket_name = values.bucket_name.trim().to_owned();
        profile.public_base_url = values.public_base_url.trim().to_owned();
        self.credentials.set(&self.selected, credentials);

        let expiry = self.expiry_hours();
        let settings = &mut self.settings;
        if let Some(hours) = expiry.get(values.link_expiry as usize) {
            settings.temporary_link_expiry_hours = *hours;
        }
        settings.parallel_parts = values.parallel_parts + 1;
        settings.retry_attempts = values.retries + 1;
        settings.theme = values.theme;
        for (text, typed, value) in [
            (
                &values.threshold,
                &mut self.threshold,
                &mut settings.multipart_threshold_mib,
            ),
            (
                &values.part_size,
                &mut self.part_size,
                &mut settings.part_size_mib,
            ),
            (
                &values.retention,
                &mut self.retention,
                &mut settings.activity_retention_days,
            ),
        ] {
            *typed = text.to_string();
            if let Ok(number) = text.trim().parse() {
                *value = number;
            }
        }
        settings.prefer_public_urls = values.prefer_public_urls;
        settings.remember_credentials = values.remember_credentials;
        settings.forget_credentials_on_exit = values.forget_on_exit;
        settings.verify_etag_after_upload = values.verify_etag;
        settings.start_with_windows = values.start_with_windows;
        settings.start_minimized = values.start_minimized;
        settings.close_to_tray = values.close_to_tray;
        settings.minimize_to_tray = values.minimize_to_tray;
        settings.continue_transfers_while_minimized = values.continue_minimized;
        settings.confirm_deletes = values.confirm_deletes;
        settings.show_tray_notifications = values.show_notifications;
        settings.notify_on_transfer_complete = values.notify_complete;
        settings.notify_on_transfer_failure = values.notify_failure;
        settings.notify_on_connection_error = values.notify_connection;
        settings.notify_on_update_available = values.notify_update;
        settings.check_for_updates_automatically = values.check_for_updates;
    }

    /// All credentials were deleted from the app, so there is nothing left to save or to undo.
    pub fn credentials_forgotten(&mut self) {
        self.credentials = CredentialSet::default();
        self.saved_credentials = CredentialSet::default();
    }

    // Checks

    /// A profile that was not touched cannot keep other settings from being saved. A new installation, for
    /// example, has one that is still empty.
    fn is_touched(&self, profile: &BucketProfile) -> bool {
        self.saved.profile(&profile.id) != Some(profile)
    }

    /// Why this profile cannot be saved. A new profile is only complete with an address.
    pub fn has_problem(&self, profile: &BucketProfile) -> bool {
        if profile.id == self.selected {
            let problems = self.problems();
            problems.endpoint.is_some() || problems.public_base_url.is_some()
        } else {
            self.is_touched(profile)
                && (endpoint_problem(&shown_endpoint(profile), &profile.account_id).is_some()
                    || public_base_url_problem(&profile.public_base_url).is_some())
        }
    }

    pub fn problems(&self) -> Problems {
        let profile = self.profile();
        let is_touched = self.is_touched(profile);
        let endpoint = endpoint_problem(&self.endpoint, &profile.account_id);
        let public_base_url = public_base_url_problem(&profile.public_base_url);
        let mut others = self.profiles().iter().filter(|p| p.id != self.selected);
        Problems {
            endpoint: endpoint.filter(|_| is_touched),
            public_base_url: public_base_url.filter(|_| is_touched),
            threshold: number_problem(&self.threshold, 5, MOST_MIB, "threshold"),
            part_size: number_problem(&self.part_size, 5, MOST_MIB, "part size"),
            retention: number_problem(&self.retention, 1, 365, "number of days"),
            in_other_profile: others.any(|profile| self.has_problem(profile)),
        }
    }

    fn changed_credentials(&self) -> Vec<(String, Credentials)> {
        let ids = self.profiles().iter().map(|profile| &profile.id);
        ids.map(|id| (id.clone(), credentials_of(&self.credentials, id)))
            .filter(|(id, credentials)| *credentials != credentials_of(&self.saved_credentials, id))
            .collect()
    }

    /// Whether closing would lose something. Text that cannot be saved counts too.
    pub fn is_changed(&self) -> bool {
        self.is_unwritten
            || self.problems().any()
            || self.cleaned() != self.saved
            || !self.changed_credentials().is_empty()
    }

    pub fn can_save(&self) -> bool {
        self.is_changed() && !self.problems().any()
    }

    /// The settings with every value in its range.
    pub fn cleaned(&self) -> Settings {
        let mut settings = self.settings.clone();
        settings.clean();
        settings
    }

    /// What to save: all settings, and the credentials that changed.
    pub fn result(&self) -> (Settings, Vec<(String, Credentials)>) {
        (self.cleaned(), self.changed_credentials())
    }
}

fn credentials_of(set: &CredentialSet, id: &str) -> Credentials {
    set.get(id)
        .cloned()
        .unwrap_or_else(|| Credentials::new("", ""))
}

fn usual_endpoint(account_id: &str) -> String {
    match account_id.trim() {
        "" => String::new(),
        account => format!("https://{account}.r2.cloudflarestorage.com"),
    }
}

fn shown_endpoint(profile: &BucketProfile) -> String {
    match profile.custom_endpoint.trim() {
        "" => usual_endpoint(&profile.account_id),
        custom => custom.to_owned(),
    }
}

fn endpoint_problem(endpoint: &str, account_id: &str) -> Option<&'static str> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() {
        return account_id
            .trim()
            .is_empty()
            .then_some("Enter an Account ID, or a custom endpoint.");
    }
    let Ok(url) = Url::parse(endpoint) else {
        return Some("The endpoint is not a valid URL.");
    };
    let host = url.host_str().unwrap_or_default();
    #[cfg(any(test, feature = "test-build"))]
    if url.scheme() == "http" && host == "127.0.0.1" {
        return None;
    }
    if url.scheme() != "https" {
        return Some(
            "The endpoint must use HTTPS. The contents of uploads are not signed, so they are only \
             safe over an encrypted connection.",
        );
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some("The endpoint must not contain embedded credentials.");
    }
    if host.ends_with(".r2.cloudflarestorage") {
        return Some(
            "The endpoint must end in .com, like https://<account>.r2.cloudflarestorage.com.",
        );
    }
    None
}

fn public_base_url_problem(url: &str) -> Option<&'static str> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let parsed = if url.contains("://") {
        Url::parse(url)
    } else {
        Url::parse(&format!("https://{url}"))
    };
    match parsed {
        Err(_) => Some("That is not a valid URL."),
        Ok(url) if url.scheme() != "https" => Some("The public base URL must use HTTPS."),
        Ok(_) => None,
    }
}

fn number_problem(text: &str, least: i32, most: i32, what: &str) -> Option<String> {
    match text.trim().parse::<i32>() {
        Err(_) => Some("Enter a whole number.".to_owned()),
        Ok(number) if !(least..=most).contains(&number) => {
            Some(format!("The {what} must be between {least} and {most}."))
        }
        Ok(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "0123456789abcdef";

    fn draft() -> Draft {
        let profile = |id: &str, bucket: &str| BucketProfile {
            id: id.to_owned(),
            account_id: ACCOUNT.to_owned(),
            bucket_name: bucket.to_owned(),
            ..BucketProfile::default()
        };
        let mut settings = Settings {
            bucket_profiles: vec![profile("1", "one"), profile("2", "two")],
            active_bucket_profile_id: "1".to_owned(),
            schema_version: 2,
            ..Settings::default()
        };
        settings.clean();
        Draft::new(settings, |id| {
            (id == "1").then(|| Credentials::new("key", "secret"))
        })
    }

    impl Draft {
        fn edit(&mut self, edit: impl FnOnce(&mut SettingsValues)) {
            let mut values = self.values();
            edit(&mut values);
            self.change(&values, self.credentials());
        }
    }

    #[test]
    fn nothing_is_changed_at_first() {
        let mut draft = draft();
        assert!(!draft.is_changed() && !draft.can_save());
        draft.edit(|_| {});
        assert!(!draft.is_changed());
        draft.select(1);
        draft.edit(|_| {});
        assert!(!draft.is_changed(), "looking at a bucket changes nothing");
        assert_eq!(draft.result().1, []);
    }

    #[test]
    fn every_option_arrives_in_the_settings() {
        let mut draft = draft();
        let before = draft.values();
        draft.edit(|values| {
            *values = SettingsValues {
                link_expiry: 4,
                parallel_parts: 7,
                retries: 9,
                theme: 2,
                threshold: "200".into(),
                part_size: " 32 ".into(),
                retention: "7".into(),
                prefer_public_urls: !before.prefer_public_urls,
                remember_credentials: !before.remember_credentials,
                forget_on_exit: !before.forget_on_exit,
                verify_etag: !before.verify_etag,
                start_with_windows: !before.start_with_windows,
                start_minimized: !before.start_minimized,
                close_to_tray: !before.close_to_tray,
                minimize_to_tray: !before.minimize_to_tray,
                continue_minimized: !before.continue_minimized,
                confirm_deletes: !before.confirm_deletes,
                show_notifications: !before.show_notifications,
                notify_complete: !before.notify_complete,
                notify_failure: !before.notify_failure,
                notify_connection: !before.notify_connection,
                notify_update: !before.notify_update,
                check_for_updates: !before.check_for_updates,
                ..values.clone()
            };
        });
        let old = Settings::default();
        let (new, credentials) = draft.result();
        assert_eq!(credentials, []);
        assert_eq!(new.temporary_link_expiry_hours, 168);
        assert_eq!((new.parallel_parts, new.retry_attempts), (8, 10));
        assert_eq!((new.theme, new.multipart_threshold_mib), (2, 200));
        assert_eq!((new.part_size_mib, new.activity_retention_days), (32, 7));
        for (new, old) in [
            (new.prefer_public_urls, old.prefer_public_urls),
            (new.remember_credentials, old.remember_credentials),
            (
                new.forget_credentials_on_exit,
                old.forget_credentials_on_exit,
            ),
            (new.verify_etag_after_upload, old.verify_etag_after_upload),
            (new.start_with_windows, old.start_with_windows),
            (new.start_minimized, old.start_minimized),
            (new.close_to_tray, old.close_to_tray),
            (new.minimize_to_tray, old.minimize_to_tray),
            (
                new.continue_transfers_while_minimized,
                old.continue_transfers_while_minimized,
            ),
            (new.confirm_deletes, old.confirm_deletes),
            (new.show_tray_notifications, old.show_tray_notifications),
            (
                new.notify_on_transfer_complete,
                old.notify_on_transfer_complete,
            ),
            (
                new.notify_on_transfer_failure,
                old.notify_on_transfer_failure,
            ),
            (
                new.notify_on_connection_error,
                old.notify_on_connection_error,
            ),
            (
                new.notify_on_update_available,
                old.notify_on_update_available,
            ),
            (
                new.check_for_updates_automatically,
                old.check_for_updates_automatically,
            ),
        ] {
            assert_ne!(new, old);
        }
        // A page made from these settings shows the same values.
        let values = Draft::new(new, |_| None).values();
        assert_eq!(values.part_size, "32");
        assert!(draft.can_save());
    }

    #[test]
    fn the_endpoint_follows_the_account() {
        let mut draft = draft();
        assert_eq!(draft.values().endpoint, usual_endpoint(ACCOUNT).as_str());
        draft.edit(|values| values.account_id = "abc ".into());
        assert_eq!(
            draft.values().endpoint,
            "https://abc.r2.cloudflarestorage.com"
        );
        assert_eq!(draft.profile().custom_endpoint, "");
        draft.edit(|values| values.endpoint = "https://s3.example.com".into());
        draft.edit(|values| values.account_id = "def".into());
        assert_eq!(draft.values().endpoint, "https://s3.example.com");
        assert_eq!(draft.profile().custom_endpoint, "https://s3.example.com");
        draft.edit(|values| values.endpoint = "HTTPS://DEF.r2.cloudflarestorage.com".into());
        assert_eq!(draft.profile().custom_endpoint, "");
        // An endpoint may be emptied without coming back at once.
        draft.edit(|values| values.endpoint = "".into());
        assert_eq!(draft.values().endpoint, "");
        assert!(!draft.problems().any());
    }

    #[test]
    fn endpoints_are_checked() {
        let problem = |endpoint| endpoint_problem(endpoint, "").unwrap_or_default();
        assert!(problem(" ").contains("Account ID"));
        assert_eq!(endpoint_problem("", "abc"), None);
        assert!(problem("s3.example.com").contains("not a valid URL"));
        assert!(problem("http://example.com").contains("HTTPS"));
        assert!(problem("https://user:pass@example.com").contains("credentials"));
        assert!(problem("https://a1b2.r2.cloudflarestorage").contains(".com"));
        assert_eq!(problem("https://a1b2.r2.cloudflarestorage.com"), "");

        assert_eq!(public_base_url_problem(""), None);
        assert_eq!(public_base_url_problem("cdn.example.com"), None);
        assert!(public_base_url_problem("http://cdn.example.com").is_some());
        assert!(public_base_url_problem("https://").is_some());
    }

    #[test]
    fn numbers_are_checked_against_what_the_settings_allow() {
        assert!(number_problem("", 1, 8, "x").is_some());
        assert!(number_problem("1.5", 1, 8, "x").is_some());
        assert!(number_problem("99999999999", 1, 8, "x").is_some());
        let text = number_problem("0", 1, 8, "part size").unwrap();
        assert_eq!(text, "The part size must be between 1 and 8.");
        for (mib, days) in [(5, 1), (MOST_MIB, 365)] {
            let mut draft = draft();
            draft.edit(|values| {
                values.threshold = mib.to_string().into();
                values.part_size = mib.to_string().into();
                values.retention = days.to_string().into();
            });
            assert!(draft.can_save());
            let settings = draft.result().0;
            assert_eq!(settings.multipart_threshold_mib, mib);
            assert_eq!(settings.part_size_mib, mib);
            assert_eq!(settings.activity_retention_days, days);
        }
    }

    #[test]
    fn wrong_text_stops_saving_and_is_not_lost_silently() {
        let mut draft = draft();
        draft.edit(|values| values.part_size = "many".into());
        assert_eq!(draft.values().part_size, "many");
        assert!(draft.is_changed() && !draft.can_save());
        draft.edit(|values| values.part_size = "64".into());
        assert!(!draft.is_changed());
    }

    #[test]
    fn an_empty_profile_blocks_nothing_until_it_is_used() {
        let mut settings = Settings::fresh();
        settings.clean();
        let mut draft = Draft::new(settings, |_| None);
        draft.edit(|values| values.theme = 1);
        assert!(draft.can_save());
        draft.edit(|values| values.bucket_name = "photos".into());
        assert!(draft.problems().endpoint.is_some() && !draft.can_save());
    }

    #[test]
    fn a_problem_in_another_profile_stops_saving() {
        let mut draft = draft();
        draft.edit(|values| values.public_base_url = "http://x.example.com".into());
        draft.select(1);
        let problems = draft.problems();
        assert!(problems.in_other_profile && problems.public_base_url.is_none());
        assert!(draft.has_problem(&draft.profiles()[0]) && !draft.can_save());
    }

    #[test]
    fn a_new_profile_is_used_and_the_last_one_stays() {
        let mut draft = draft();
        draft.add_profile();
        assert_eq!(draft.position(), 2);
        assert!(draft.is_in_use(draft.profile()) && !draft.can_save());
        draft.edit(|values| values.account_id = ACCOUNT.into());
        assert_eq!(
            draft.result().0.active_bucket_profile_id,
            draft.profile().id
        );
        // Without it, the bucket that was in use is used again.
        draft.remove_profile();
        assert!(!draft.is_changed());

        draft.select(0);
        draft.remove_profile();
        let (settings, credentials) = draft.result();
        assert_eq!(settings.active_bucket_profile_id, "2");
        assert_eq!(settings.bucket_name, "two");
        assert_eq!(credentials, []);
        draft.remove_profile();
        assert_eq!(draft.profiles().len(), 1);
    }

    #[test]
    fn only_changed_credentials_are_returned() {
        let mut draft = draft();
        draft.select(1);
        let values = draft.values();
        draft.change(&values, Credentials::new("other", "hidden"));
        draft.select(0);
        assert_eq!(draft.credentials(), Credentials::new("key", "secret"));
        let expected = ("2".to_owned(), Credentials::new("other", "hidden"));
        assert_eq!(draft.result().1, [expected]);
        assert!(draft.can_save());
        draft.credentials_forgotten();
        assert!(!draft.is_changed());
        assert_eq!(draft.credentials(), Credentials::new("", ""));
    }

    #[test]
    fn an_unusual_link_expiry_is_kept() {
        assert_eq!(draft().expiry_choices()[3..], ["3 days", "7 days"]);
        let settings = Settings {
            temporary_link_expiry_hours: 48,
            ..draft().result().0
        };
        let mut draft = Draft::new(settings, |_| None);
        assert_eq!(draft.expiry_choices()[3], "2 days");
        draft.edit(|_| {});
        assert!(!draft.is_changed());
    }
}
