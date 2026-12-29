//! The settings, above the page.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use tokio_util::sync::CancellationToken;
use uploader_core::{credentials::Credentials, format};
use uploader_platform::{clipboard, shell};
use uploader_r2::client::Connection;

pub use crate::SettingsSection as Section;
use crate::{
    ButtonKind, ConnectionTest, Layers, MainWindow, SettingsBucket, SettingsForm, SettingsValues,
    app::{App, guarded},
    dialogs::Dialog,
    updates::Progress,
};
use draft::Draft;

mod draft;

const REPOSITORY: &str = "https://github.com/Saboreq/CloudflareR2Uploader";

pub struct State {
    /// Exists while the settings are open. It outlasts the window, so that nothing typed is lost when the
    /// window is hidden.
    draft: RefCell<Option<Draft>>,
    section: Cell<Section>,
    test: RefCell<(ConnectionTest, String)>,
    running_test: RefCell<CancellationToken>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            draft: Default::default(),
            section: Cell::new(Section::Connection),
            test: RefCell::new((ConnectionTest::None, String::new())),
            running_test: Default::default(),
        }
    }
}

/// What the Updates page says about the progress of an update.
#[derive(Debug, Default, PartialEq)]
struct UpdateText {
    status: String,
    notes: String,
    /// Shown as a bar.
    fraction: Option<f32>,
    is_failed: bool,
    can_check: bool,
    can_download: bool,
    can_install: bool,
}

impl From<Progress> for UpdateText {
    fn from(progress: Progress) -> Self {
        let status = |status: String| Self {
            status,
            ..Self::default()
        };
        match progress {
            Progress::Unknown => Self {
                can_check: true,
                ..status("No update check has run yet.".to_owned())
            },
            Progress::Checking => status("Checking for updates…".to_owned()),
            Progress::UpToDate => Self {
                can_check: true,
                ..status("Cloudflare R2 Uploader is up to date.".to_owned())
            },
            Progress::Available { version, notes } => Self {
                notes,
                can_check: true,
                can_download: true,
                ..status(format!("Version {version} is available."))
            },
            Progress::Downloading { version, fraction } => {
                let percent = format::percent(fraction.into());
                Self {
                    fraction: Some(fraction),
                    ..status(format!("Downloading version {version}… {percent}%"))
                }
            }
            Progress::Ready { version } => Self {
                can_install: true,
                ..status(format!("Version {version} was downloaded and verified."))
            },
            Progress::Failed(problem) => Self {
                is_failed: true,
                can_check: true,
                ..status(problem)
            },
        }
    }
}

/// Starts the app with Windows, or no longer. A test program must not replace the entry of the real app.
fn set_startup(is_enabled: bool) -> Result<(), String> {
    if cfg!(feature = "test-build") {
        return Err("The test program does not change how Windows starts.".to_owned());
    }
    uploader_platform::startup::set_enabled(is_enabled)
}

/// Whether Windows starts the app. Other programs and version 1.x change the entry without the settings, so
/// the entry decides.
fn is_startup_on(settings: &uploader_core::settings::Settings) -> bool {
    if cfg!(feature = "test-build") {
        return settings.start_with_windows;
    }
    uploader_platform::startup::is_enabled()
}

fn names(names: impl Iterator<Item = String>) -> ModelRc<SharedString> {
    let names = names.map(SharedString::from);
    ModelRc::from(Rc::new(names.collect::<VecModel<_>>()))
}

impl App {
    pub fn connect_settings(self: &Rc<Self>, window: &MainWindow) {
        let form = window.global::<SettingsForm>();
        macro_rules! on {
            ($setter:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {
                let weak = Rc::downgrade(self);
                form.$setter(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        guarded(|| {
                            $body;
                        });
                    }
                });
            };
        }
        on!(on_edited, |app| app.settings_edited());
        on!(on_section_changed, |app, section| app
            .settings_page
            .section
            .set(section));
        on!(on_select_bucket, |app, index| app
            .change_draft(|draft| draft.select(index as usize)));
        on!(on_add_bucket, |app| {
            app.change_draft(Draft::add_profile);
            app.show_section(Section::Connection);
        });
        on!(on_remove_bucket, |app| app.ask_to_remove_bucket());
        on!(on_copy, |app, text| {
            if clipboard::set_text(text.trim()) {
                app.show_success("Address copied");
            } else {
                app.show_error("The clipboard is in use by another program");
            }
        });
        on!(on_forget_credentials, |app| app.ask_to_forget_credentials());
        on!(on_test_connection, |app| app.test_draft());
        on!(on_save, |app| app.save_settings());
        on!(on_cancel, |app| {
            let closing = app.clone();
            app.spawn(async move {
                closing.settle_settings().await;
            });
        });
        on!(on_check_for_updates, |app| app.check_for_updates(true));
        on!(on_download_update, |app| app.download_update());
        on!(on_install_update, |app| app.install_update());
        on!(on_open_logs, |app| app
            .open_local_folder(app.paths.log_dir()));
        on!(on_open_data, |app| app
            .open_local_folder(app.paths.root().to_owned()));
        on!(on_open_repository, |app| {
            if !shell::open_url(REPOSITORY) {
                app.show_error("Windows could not open the browser");
            }
        });

        form.set_version(env!("CARGO_PKG_VERSION").into());
        form.set_log_folder(self.paths.log_dir().to_string_lossy().as_ref().into());
        form.set_section(self.settings_page.section.get());
        window
            .global::<Layers>()
            .set_settings(self.are_settings_open());
        self.push_draft(window);
        self.push_test(window);
        push_updates(&form, self.update_progress());
    }

    fn open_local_folder(self: &Rc<Self>, folder: std::path::PathBuf) {
        if !shell::open_folder(&folder) {
            self.show_error("The folder could not be opened");
        }
    }

    pub fn are_settings_open(&self) -> bool {
        self.settings_page.draft.borrow().is_some()
    }

    /// Opens the settings, or shows another part of them if they are open.
    pub fn open_settings(self: &Rc<Self>, section: Section) {
        self.clear_messages();
        self.close_folders();
        self.settings_page.section.set(section);
        if self.settings_page.draft.borrow().is_none() {
            self.start_draft();
        }
        if self.window().is_none() {
            self.show_window();
        }
        self.show_section(section);
        self.show_settings_layer(true);
    }

    fn show_section(&self, section: Section) {
        self.settings_page.section.set(section);
        if let Some(window) = self.window() {
            let form = window.global::<SettingsForm>();
            form.set_section(section);
            form.set_focus_request(form.get_focus_request() + 1);
        }
    }

    /// Edits what the app uses now. Earlier edits are gone.
    fn start_draft(&self) {
        let mut settings = self.settings();
        settings.start_with_windows = is_startup_on(&settings);
        let draft = Draft::new(settings, |id| self.credentials(id));
        *self.settings_page.draft.borrow_mut() = Some(draft);
        self.reset_test();
        if let Some(window) = self.window() {
            self.push_draft(&window);
        }
    }

    /// The tray changed whether the app starts with Windows. An open draft must not undo that.
    pub fn startup_changed(&self, is_on: bool) {
        if let Some(draft) = &mut *self.settings_page.draft.borrow_mut() {
            draft.set_startup(is_on);
        }
        if let Some(window) = self.window() {
            self.push_draft(&window);
        }
    }

    fn close_settings(&self) {
        self.settings_page.draft.take();
        self.reset_test();
        if let Some(window) = self.window() {
            self.push_draft(&window);
        }
        self.show_settings_layer(false);
    }

    /// Closes the settings, and asks first if there are unsaved changes. Returns false if they stay open.
    pub async fn settle_settings(self: &Rc<Self>) -> bool {
        let is_changed = {
            let draft = self.settings_page.draft.borrow();
            draft.as_ref().is_some_and(Draft::is_changed)
        };
        if is_changed {
            let question = Dialog::new(
                "Discard changes?",
                "The changes you made in Settings have not been saved.",
            )
            .buttons(&[
                ("Discard changes", ButtonKind::DangerFilled),
                ("Keep editing", ButtonKind::Normal),
            ]);
            let reply = self.ask(question).await;
            if reply.is_none_or(|reply| reply.button != 0) {
                return false;
            }
        }
        self.close_settings();
        true
    }

    // Between the page and the draft

    /// Shows the whole draft. Without one, the fields are emptied, so that no secret stays in them.
    fn push_draft(&self, window: &MainWindow) {
        let form = window.global::<SettingsForm>();
        let draft = self.settings_page.draft.borrow();
        let Some(draft) = &*draft else {
            form.set_values(SettingsValues::default());
            form.set_access_key_id(Default::default());
            form.set_secret_access_key(Default::default());
            form.set_secret_shown(false);
            return;
        };
        let credentials = draft.credentials();
        form.set_expiry_choices(names(draft.expiry_choices().into_iter()));
        form.set_values(draft.values());
        form.set_access_key_id(credentials.access_key_id.as_str().into());
        form.set_secret_access_key(credentials.secret_access_key.as_str().into());
        form.set_has_credentials(draft.has_saved_credentials());
        push_draft_state(&form, draft);
    }

    /// Changes the draft other than by typing.
    fn change_draft(&self, change: impl FnOnce(&mut Draft)) {
        if let Some(draft) = &mut *self.settings_page.draft.borrow_mut() {
            change(draft);
        }
        self.reset_test();
        if let Some(window) = self.window() {
            window.global::<SettingsForm>().set_secret_shown(false);
            self.push_draft(&window);
        }
    }

    fn settings_edited(&self) {
        let (Some(window), Some(draft)) =
            (self.window(), &mut *self.settings_page.draft.borrow_mut())
        else {
            return;
        };
        let form = window.global::<SettingsForm>();
        let mut values = form.get_values();
        let (profile, credentials) = (draft.profile().clone(), draft.credentials());
        let typed = Credentials::new(
            form.get_access_key_id().trim(),
            form.get_secret_access_key().as_str(),
        );
        draft.change(&values, typed);
        if *draft.profile() != profile || draft.credentials() != credentials {
            // It was about something else.
            self.reset_test();
        }
        let endpoint = draft.values().endpoint;
        if values.endpoint != endpoint {
            values.endpoint = endpoint;
            form.set_values(values);
        }
        push_draft_state(&form, draft);
    }

    fn ask_to_remove_bucket(self: &Rc<Self>) {
        let app = self.clone();
        self.spawn(async move {
            let name = {
                let draft = app.settings_page.draft.borrow();
                let Some(draft) = &*draft else {
                    return;
                };
                draft.profile().display_name()
            };
            let question = Dialog::new(
                "Remove this bucket profile?",
                "The profile and its saved credentials are removed from this computer when you save. \
                 Nothing in the bucket itself changes.",
            )
            .subject(name)
            .buttons(&[
                ("Remove profile", ButtonKind::DangerFilled),
                ("Cancel", ButtonKind::Normal),
            ]);
            if app.ask(question).await.is_some_and(|reply| reply.button == 0) {
                app.change_draft(Draft::remove_profile);
            }
        });
    }

    fn ask_to_forget_credentials(self: &Rc<Self>) {
        let app = self.clone();
        self.spawn(async move {
            let question = Dialog::new(
                "Forget saved credentials?",
                "Every stored Access Key ID and Secret Access Key is removed from this computer \
                 immediately. You will need to enter them again to upload or browse.",
            )
            .buttons(&[
                ("Forget credentials", ButtonKind::DangerFilled),
                ("Cancel", ButtonKind::Normal),
            ]);
            if app.ask(question).await.is_none_or(|reply| reply.button != 0) {
                return;
            }
            let is_deleted = app.forget_credentials();
            app.change_draft(Draft::credentials_forgotten);
            if is_deleted {
                app.show_success("Credentials forgotten");
            } else {
                app.ask(Dialog::message(
                    "The credentials could not be deleted",
                    "The app no longer uses them, but the file credentials.bin is still in the data \
                     folder. Close programs using it and try again.",
                ))
                .await;
            }
        });
    }

    fn save_settings(self: &Rc<Self>) {
        let (new, credentials) = {
            let draft = self.settings_page.draft.borrow();
            match &*draft {
                Some(draft) if draft.can_save() => draft.result(),
                _ => return,
            }
        };
        let old_startup = is_startup_on(&self.settings());
        let new_startup = new.start_with_windows;
        if let Err(problem) = self.apply_settings(new.clone(), credentials) {
            self.start_draft();
            // Some changes last until the app ends. They can be saved again without editing them.
            let is_applied = self.settings() == new;
            if let Some(draft) = &mut *self.settings_page.draft.borrow_mut() {
                draft.is_unwritten = is_applied;
            }
            if let Some(window) = self.window() {
                self.push_draft(&window);
            }
            let app = self.clone();
            self.spawn(async move {
                app.ask(Dialog::message("Settings could not be saved", problem))
                    .await;
            });
            return;
        }
        self.close_settings();
        if old_startup != new_startup
            && let Err(problem) = set_startup(new_startup)
        {
            self.log.warning("Settings.Startup", &problem);
            // The switch shows what Windows really does.
            self.change_settings(|settings| settings.start_with_windows = !new_startup);
            let app = self.clone();
            self.spawn(async move {
                app.ask(Dialog::message(
                    "Start with Windows could not be changed",
                    format!("All other settings were saved. {problem}"),
                ))
                .await;
            });
        }
    }

    // The connection test

    fn reset_test(&self) {
        self.settings_page.running_test.borrow().cancel();
        self.set_test(ConnectionTest::None, "");
    }

    fn set_test(&self, test: ConnectionTest, text: impl Into<String>) {
        *self.settings_page.test.borrow_mut() = (test, text.into());
        if let Some(window) = self.window() {
            self.push_test(&window);
        }
    }

    fn push_test(&self, window: &MainWindow) {
        let form = window.global::<SettingsForm>();
        let (test, text) = &*self.settings_page.test.borrow();
        form.set_test(*test);
        form.set_test_text(text.into());
    }

    /// Tries the selected bucket with what was typed, without saving it.
    fn test_draft(self: &Rc<Self>) {
        self.reset_test();
        let connection = {
            let draft = self.settings_page.draft.borrow();
            let Some(draft) = &*draft else {
                return;
            };
            let problems = draft.problems();
            if problems.endpoint.is_some() || problems.public_base_url.is_some() {
                self.set_test(ConnectionTest::Failed, "Fix the highlighted fields first.");
                return;
            }
            Connection::new(
                draft.profile(),
                &draft.credentials(),
                &draft.cleaned(),
                self.log.clone(),
                uploader_platform::proxy::for_url,
            )
        };
        let connection = match connection {
            Ok(connection) => connection,
            Err(error) => {
                self.set_test(ConnectionTest::Failed, error.explain().detail);
                return;
            }
        };
        let cancel = CancellationToken::new();
        *self.settings_page.running_test.borrow_mut() = cancel.clone();
        self.set_test(ConnectionTest::Running, "");
        let app = self.clone();
        self.spawn(async move {
            let started = Instant::now();
            let running = cancel.clone();
            let result = app
                .run(async move { connection.test(&running).await })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => {
                    let time = started.elapsed().as_millis();
                    app.set_test(
                        ConnectionTest::Passed,
                        format!("Tested just now · {time} ms"),
                    );
                }
                Err(error) => {
                    app.set_test(ConnectionTest::Failed, error.explain().headline);
                    app.ask(Dialog::error(&error)).await;
                }
            }
        });
    }

    // Updates

    /// Shows how far an update is. Called after every change of `update_progress`.
    pub fn refresh_updates(&self) {
        self.show_updates(self.update_progress());
    }

    pub fn show_updates(&self, progress: Progress) {
        if let Some(window) = self.window() {
            push_updates(&window.global::<SettingsForm>(), progress);
        }
    }
}

fn push_updates(form: &SettingsForm, progress: Progress) {
    let text = UpdateText::from(progress);
    form.set_update_status(text.status.into());
    form.set_update_notes(text.notes.into());
    form.set_update_fraction(text.fraction.unwrap_or(-1.0));
    form.set_update_failed(text.is_failed);
    form.set_update_waiting(text.can_download || text.can_install);
    form.set_can_check(text.can_check);
    form.set_can_download(text.can_download);
    form.set_can_install(text.can_install);
}

/// Everything next to the fields, which changes while someone types.
fn push_draft_state(form: &SettingsForm, draft: &Draft) {
    let problems = draft.problems();
    form.set_endpoint_error(problems.endpoint.unwrap_or_default().into());
    form.set_public_base_url_error(problems.public_base_url.unwrap_or_default().into());
    form.set_threshold_error(problems.threshold.unwrap_or_default().into());
    form.set_part_size_error(problems.part_size.unwrap_or_default().into());
    form.set_retention_error(problems.retention.unwrap_or_default().into());
    form.set_other_bucket_error(problems.in_other_profile);
    form.set_can_save(draft.can_save());

    let profiles = draft.profiles().iter();
    let buckets = profiles.clone().map(|profile| SettingsBucket {
        name: profile.display_name().into(),
        detail: profile.service_url().unwrap_or_default().into(),
        in_use: draft.is_in_use(profile),
        has_error: draft.has_problem(profile),
    });
    let buckets: Vec<_> = buckets.collect();
    let names: Vec<_> = profiles
        .map(|profile| SharedString::from(profile.display_name()))
        .collect();
    let (old_buckets, old_names) = (form.get_buckets(), form.get_bucket_names());
    if old_buckets.row_count() == buckets.len() {
        // Rows that stay keep the keyboard focus.
        for (row, (bucket, name)) in buckets.into_iter().zip(names).enumerate() {
            old_buckets.set_row_data(row, bucket);
            old_names.set_row_data(row, name);
        }
    } else {
        form.set_buckets(ModelRc::from(Rc::new(VecModel::from(buckets))));
        form.set_bucket_names(ModelRc::from(Rc::new(VecModel::from(names))));
    }
    form.set_bucket(draft.position() as i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_of_an_update_offers_what_can_be_done() {
        let version = || "2.1.0".to_owned();
        let steps = [
            (Progress::Unknown, (true, false, false)),
            (Progress::Checking, (false, false, false)),
            (Progress::UpToDate, (true, false, false)),
            (
                Progress::Available {
                    version: version(),
                    notes: "New".to_owned(),
                },
                (true, true, false),
            ),
            (
                Progress::Downloading {
                    version: version(),
                    fraction: 0.5,
                },
                (false, false, false),
            ),
            (Progress::Ready { version: version() }, (false, false, true)),
            (Progress::Failed("No.".to_owned()), (true, false, false)),
        ];
        for (progress, expected) in steps {
            let text = UpdateText::from(progress);
            assert!(!text.status.is_empty());
            let offered = (text.can_check, text.can_download, text.can_install);
            assert_eq!(offered, expected, "{}", text.status);
        }
    }
}
