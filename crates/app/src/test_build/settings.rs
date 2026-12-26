//! The settings.

use super::*;
use crate::{
    ConnectionState, ConnectionTest, Layers, SettingsForm, SettingsSection, SettingsValues,
    updates::Progress,
};
use slint::platform::{Key, WindowEvent};

impl SelfTest {
    /// Changes a value like the controls do.
    fn edit(&self, change: impl FnOnce(&mut SettingsValues)) {
        let window = self.window();
        let form = window.global::<SettingsForm>();
        let mut values = form.get_values();
        change(&mut values);
        form.set_values(values);
        form.invoke_edited();
    }

    fn press(&self, key: impl Into<slint::SharedString>) {
        let text = key.into();
        let window = self.window();
        let window = window.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn settings_are_open(&self) -> bool {
        self.window().global::<Layers>().get_settings()
    }

    fn connection_is(&self, state: ConnectionState) -> bool {
        self.window().global::<Shell>().get_connection() == state
    }

    pub async fn settings_page(&self) {
        let before = self.app.settings();
        self.window().global::<Shell>().invoke_open_settings();
        assert!(self.settings_are_open());
        let window = self.window();
        let form = window.global::<SettingsForm>();
        assert_eq!(form.get_secret_access_key(), SECRET_KEY);
        assert!(!form.get_can_save());
        for (section, name) in [
            (SettingsSection::Buckets, "buckets"),
            (SettingsSection::Connection, "connection"),
            (SettingsSection::Transfers, "transfers"),
            (SettingsSection::Application, "application"),
            (SettingsSection::Notifications, "notifications"),
            (SettingsSection::Updates, "updates"),
            (SettingsSection::About, "about"),
        ] {
            self.app.open_settings(section);
            self.shot(&format!("settings-{name}")).await;
        }

        // What is typed arrives in Rust, and what Rust changes arrives in the field that was typed into.
        self.app.open_settings(SettingsSection::Buckets);
        pause(100).await;
        for _ in 0..11 {
            self.press(Key::Tab);
        }
        self.press("x");
        self.until("typing changes the name of the bucket", || {
            form.get_values().bucket_name == "x" && form.get_can_save()
        })
        .await;
        form.invoke_select_bucket(1);
        self.press("y");
        self.until("the same field edits the other bucket", || {
            let name = form.get_values().bucket_name;
            name.contains("issing-bucket") && name.contains('y')
        })
        .await;
        let edited = form.get_values().bucket_name;
        self.shot("settings-buckets-edited").await;

        // Unsaved changes survive a closed window, and are not lost without a question.
        self.app.hide_window();
        drop(window);
        self.app.show_window();
        let window = self.window();
        let form = window.global::<SettingsForm>();
        assert!(self.settings_are_open() && form.get_can_save());
        assert_eq!(form.get_values().bucket_name, edited);
        pause(200).await;
        self.press(Key::Escape);
        self.until("closing asks about the changes", || {
            self.dialog_is("Discard changes?")
        })
        .await;
        self.shot("settings-discard").await;
        self.answer(1, "", false);
        pause(200).await;
        assert!(self.settings_are_open());
        // The keyboard is back in the settings.
        self.press(Key::Escape);
        self.until("Escape asks again", || self.dialog_is("Discard changes?"))
            .await;
        self.answer(0, "", false);
        self.until("the settings are closed", || !self.settings_are_open())
            .await;
        assert_eq!(form.get_secret_access_key(), "");
        assert_eq!(self.app.settings(), before);

        // Wrong values
        self.app.open_settings(SettingsSection::Connection);
        self.edit(|values| {
            values.endpoint = "https://a1b2c3d4.r2.cloudflarestorage".into();
            values.public_base_url = "http://cdn.example.com".into();
        });
        assert!(!form.get_can_save());
        form.invoke_test_connection();
        assert_eq!(form.get_test(), ConnectionTest::Failed);
        self.shot("settings-connection-errors").await;
        self.small_shot("settings-small").await;
        self.app.open_settings(SettingsSection::Transfers);
        self.edit(|values| {
            values.threshold = "2".into();
            values.part_size = "many".into();
        });
        self.shot("settings-transfers-errors").await;
        self.app.open_settings(SettingsSection::About);
        self.edit(|values| values.retention = "0".into());
        self.shot("settings-about-errors").await;
        form.invoke_save();
        assert!(self.settings_are_open(), "wrong values are not saved");
        form.invoke_cancel();
        self.until("the question appears", || {
            self.dialog_is("Discard changes?")
        })
        .await;
        self.answer(0, "", false);
        self.until("the wrong values are gone", || !self.settings_are_open())
            .await;

        // Connection tests use what was typed, without saving it.
        self.app.open_settings(SettingsSection::Connection);
        form.invoke_test_connection();
        self.until("the connection test succeeds", || {
            form.get_test() == ConnectionTest::Passed
        })
        .await;
        form.set_secret_shown(true);
        self.shot("settings-test-passed").await;
        form.set_secret_access_key("wrong".into());
        form.invoke_edited();
        assert_eq!(form.get_test(), ConnectionTest::None);
        form.invoke_test_connection();
        self.until("the connection test fails", || {
            form.get_test() == ConnectionTest::Failed && self.app.dialog_title().is_some()
        })
        .await;
        self.shot("settings-test-failed-dialog").await;
        self.answer(-1, "", false);
        self.shot("settings-test-failed").await;
        assert_eq!(self.app.settings(), before);

        // Saving wrong credentials disconnects, and the theme changes at once.
        self.edit(|values| values.theme = 1);
        form.invoke_save();
        self.until("the settings are saved and closed", || {
            !self.settings_are_open()
        })
        .await;
        assert!(!self.app.is_dark() && !window.global::<Theme>().get_dark());
        self.until("the wrong secret is used", || {
            self.connection_is(ConnectionState::Failed)
        })
        .await;
        let generation = self.app.generation();
        self.app.open_settings(SettingsSection::Connection);
        assert_eq!(form.get_secret_access_key(), "wrong");
        form.set_secret_access_key(SECRET_KEY.into());
        self.edit(|values| values.theme = 0);
        form.invoke_save();
        self.until("the right secret connects again", || {
            self.connection_is(ConnectionState::Connected)
        })
        .await;
        assert!(self.app.generation() > generation);

        // Other options leave the connection alone.
        let generation = self.app.generation();
        self.app.open_settings(SettingsSection::Transfers);
        self.edit(|values| {
            values.retries = 2;
            values.retention = "14".into();
        });
        form.invoke_save();
        assert_eq!(self.app.settings().retry_attempts, 3);
        assert_eq!(self.app.generation(), generation);
        let file = fs::read_to_string(self.app.paths.settings_file()).unwrap();
        assert!(!file.contains(SECRET_KEY) && file.contains("\"retryAttempts\": 3"));

        // The test program never touches the startup entry, which looks like Windows refusing it.
        self.app.open_settings(SettingsSection::Application);
        self.edit(|values| values.start_with_windows = true);
        form.invoke_save();
        self.until("a failed startup entry is reported", || {
            self.dialog_is("Start with Windows could not be changed")
        })
        .await;
        self.shot("settings-startup-failed").await;
        self.answer(-1, "", false);
        assert!(!self.app.settings().start_with_windows);

        // A new bucket, and removing it while it is in use
        self.app.open_settings(SettingsSection::Buckets);
        form.invoke_add_bucket();
        assert_eq!(form.get_section(), SettingsSection::Connection);
        assert!(!form.get_can_save());
        self.edit(|values| {
            values.account_id = "fedcba9876543210fedcba9876543210".into();
            values.bucket_name = "photos".into();
        });
        self.shot("settings-new-bucket").await;
        form.invoke_save();
        self.until("the new bucket is in use", || {
            self.app.settings().bucket_name == "photos"
                && self.connection_is(ConnectionState::NotConfigured)
        })
        .await;
        self.app.open_settings(SettingsSection::Buckets);
        form.invoke_remove_bucket();
        self.until("removing asks first", || {
            self.dialog_is("Remove this bucket profile?")
        })
        .await;
        self.shot("settings-remove-bucket").await;
        self.answer(0, "", false);
        self.until("the profile is gone from the list", || {
            form.get_buckets().row_count() == 2
        })
        .await;
        form.invoke_save();
        assert_eq!(self.app.settings().bucket_profiles.len(), 2);
        let first = before.active_bucket_profile_id.clone();
        self.app.select_profile(&first);
        self.until("the first bucket is connected", || {
            self.connection_is(ConnectionState::Connected)
        })
        .await;

        // Every state of an update
        self.app.open_settings(SettingsSection::Updates);
        let version = || "2.1.0".to_owned();
        for (name, progress) in [
            (
                "available",
                Progress::Available {
                    version: version(),
                    notes: "Uploads continue after sleep.\nSmaller fixes.".to_owned(),
                },
            ),
            (
                "downloading",
                Progress::Downloading {
                    version: version(),
                    fraction: 0.4,
                },
            ),
            ("ready", Progress::Ready { version: version() }),
            (
                "failed",
                Progress::Failed("The update check could not be completed.".to_owned()),
            ),
        ] {
            self.app.show_updates(progress);
            self.shot(&format!("settings-update-{name}")).await;
        }
        self.app.show_updates(Progress::default());

        // Without a file, the credentials last until the app ends.
        self.app.open_settings(SettingsSection::Connection);
        self.edit(|values| values.remember_credentials = false);
        form.invoke_save();
        let file = CredentialFile::new(self.app.paths.credentials_file());
        assert!(file.load(&first, &self.app.log).unwrap().is_empty());
        assert!(self.app.is_configured());
        self.app.open_settings(SettingsSection::Connection);
        self.edit(|values| values.remember_credentials = true);
        form.invoke_save();
        assert_eq!(file.load(&first, &self.app.log).unwrap().len(), 2);

        self.app.open_settings(SettingsSection::Connection);
        form.invoke_forget_credentials();
        self.until("forgetting asks first", || {
            self.dialog_is("Forget saved credentials?")
        })
        .await;
        self.shot("settings-forget").await;
        self.answer(0, "", false);
        self.until("the credentials are forgotten", || {
            form.get_access_key_id() == "" && self.connection_is(ConnectionState::NotConfigured)
        })
        .await;
        assert!(file.load(&first, &self.app.log).unwrap().is_empty());
        assert!(!form.get_can_save() && !form.get_has_credentials());
        form.set_access_key_id(ACCESS_KEY.into());
        form.set_secret_access_key(SECRET_KEY.into());
        form.invoke_edited();
        form.invoke_save();
        self.until("entered again, they connect", || {
            self.connection_is(ConnectionState::Connected)
        })
        .await;
    }
}
