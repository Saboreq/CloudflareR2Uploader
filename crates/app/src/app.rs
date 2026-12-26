//! What the whole app shares: settings, credentials, the window, and the way from other threads to the
//! user interface.

use std::{
    cell::{Cell, RefCell},
    fs,
    future::Future,
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use slint::{CloseRequestResponse, ComponentHandle, PlatformError, Timer};
use tokio::runtime::{Handle, Runtime};
use uploader_core::{
    activity::{History, Record},
    credentials::{CredentialSet, Credentials},
    logging::Log,
    paths::AppPaths,
    settings::{Settings, SettingsStore, Source, Theme},
};
use uploader_platform::{CredentialFile, Launch, LoadError};
use uploader_r2::{client::Connection, error::Error};

use crate::{
    Layers, MainWindow, Theme as Colors, Tray, activity, dialogs, files, settings, shell, toasts,
    updates, upload,
};

thread_local! {
    static APP: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

/// Runs `action` on the thread of the user interface. Does nothing if the app has ended.
pub fn on_ui(action: impl FnOnce(Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = APP.with_borrow(Weak::upgrade) {
            action(app);
        }
    });
}

/// How long the app waits for uploads to stop before it gives up exiting.
const STOP_TIMEOUT: Duration = Duration::from_secs(45);

pub struct App {
    pub paths: AppPaths,
    pub log: Arc<Log>,
    pub history: Arc<History>,
    /// Taken when the app ends.
    runtime: RefCell<Option<Runtime>>,
    handle: Handle,
    store: SettingsStore,
    settings: RefCell<Settings>,
    /// Saving would replace settings that could not be read.
    settings_unreadable: Cell<bool>,
    credential_file: CredentialFile,
    credentials: RefCell<CredentialSet>,
    credentials_problem: Cell<Option<LoadError>>,
    /// Changes whenever another bucket is chosen. A result that was asked for earlier is dropped.
    generation: Cell<u64>,
    window: RefCell<Option<MainWindow>>,
    tray: RefCell<Option<Tray>>,
    exiting: Cell<bool>,
    pub dialogs: dialogs::State,
    pub toasts: toasts::State,
    pub shell: shell::State,
    pub upload: upload::State,
    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub files: files::State,
    pub activity: activity::State,
    pub settings_page: settings::State,
    pub updates: updates::State,
}

impl App {
    pub fn new(paths: AppPaths) -> Result<Rc<Self>, String> {
        fs::create_dir_all(paths.root())
            .map_err(|error| format!("The data folder could not be created: {error}"))?;
        // The number of days is part of the settings, which are read with a log.
        let store = SettingsStore::new(paths.settings_file());
        let (settings, source) = store.load(&Log::new(paths.log_dir(), 14));
        let days = settings.log_retention_days.max(1) as u32;
        let log = Arc::new(Log::new(paths.log_dir(), days));
        log.info("App.Start", concat!("Version ", env!("CARGO_PKG_VERSION")));
        log_panics(log.clone());

        let credential_file = CredentialFile::new(paths.credentials_file());
        let (credentials, credentials_problem) =
            match credential_file.load(&settings.active_bucket_profile_id, &log) {
                Ok(credentials) => (credentials, None),
                Err(problem) => (CredentialSet::default(), Some(problem)),
            };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_keep_alive(Duration::from_secs(5))
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let history = Arc::new(History::new(paths.activity_file()));
        let upload = upload::State::new(&runtime, &paths, &log, &history, &settings);
        let app = Rc::new(Self {
            history,
            handle: runtime.handle().clone(),
            runtime: RefCell::new(Some(runtime)),
            store,
            settings: RefCell::new(settings),
            settings_unreadable: Cell::new(matches!(source, Source::Unreadable(_))),
            credential_file,
            credentials: RefCell::new(credentials),
            credentials_problem: Cell::new(credentials_problem),
            generation: Cell::new(0),
            window: RefCell::new(None),
            tray: RefCell::new(None),
            exiting: Cell::new(false),
            dialogs: Default::default(),
            toasts: Default::default(),
            shell: Default::default(),
            upload,
            files: Default::default(),
            activity: Default::default(),
            settings_page: Default::default(),
            updates: Default::default(),
            paths,
            log,
        });
        APP.set(Rc::downgrade(&app));
        app.report_problems(&source);
        Ok(app)
    }

    pub fn start(self: &Rc<Self>, launch: Launch) -> Result<(), PlatformError> {
        let tray = Tray::new()?;
        tray.on_open(|| on_ui(|app| app.show_window()));
        tray.on_exit(|| on_ui(|app| app.exit()));
        tray.show()?;
        *self.tray.borrow_mut() = Some(tray);
        self.refresh_tray();
        if launch == Launch::Show {
            self.open_window()?;
        }
        self.check_connection();
        self.clean_up_later();
        Ok(())
    }

    /// Old states, logs and history entries are removed without holding up the start.
    fn clean_up_later(&self) {
        let days = self.settings.borrow().activity_retention_days;
        let (history, states) = (self.history.clone(), self.upload.states.clone());
        self.handle.spawn_blocking(move || {
            if let Ok(days) = u32::try_from(days)
                && days > 0
            {
                let _ = history.prune(days);
            }
            states.remove_stale(30);
        });
    }

    fn report_problems(self: &Rc<Self>, source: &Source) {
        match source {
            Source::File | Source::New => {}
            Source::Damaged => self.show_error(
                "The settings file was damaged. It was kept as settings.json.invalid, and the \
                 defaults are used.",
            ),
            Source::Unreadable(_) => self.show_error(
                "The settings file could not be read. Changes are not saved until it can be.",
            ),
        }
        match self.credentials_problem.get() {
            None => {}
            Some(LoadError::Unreadable) => self.show_error(
                "The saved credentials could not be read. Restart the app to try again.",
            ),
            Some(LoadError::Undecryptable) => self.show_error(
                "The saved credentials belong to another Windows user or are damaged. Enter them \
                 again in Settings.",
            ),
        }
    }

    // Work outside the user interface

    /// Runs a future on this thread. It may use the app and the window.
    pub fn spawn(self: &Rc<Self>, future: impl Future<Output = ()> + 'static) {
        // This fails only if there is no event loop, and then there is nothing to show either.
        let _ = slint::spawn_local(future);
    }

    /// Runs network and file work on other threads and returns its result here.
    pub async fn run<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> T {
        finished(self.handle.spawn(future).await)
    }

    /// Runs work that blocks its thread, such as a Windows dialog.
    pub async fn run_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        finished(self.handle.spawn_blocking(work).await)
    }

    // Settings and credentials

    pub fn settings(&self) -> Settings {
        self.settings.borrow().clone()
    }

    /// Saves settings that were changed with `change`. Returns false if the file could not be written; the
    /// change then lasts until the app ends.
    pub fn change_settings(&self, change: impl FnOnce(&mut Settings)) -> bool {
        let mut settings = self.settings.borrow_mut();
        change(&mut settings);
        settings.clean();
        if self.settings_unreadable.get() {
            // It may be readable by now. If it is, it is newer than what was changed.
            let still_there = self.store.path().exists();
            if still_there && fs::read(self.store.path()).is_err() {
                return false;
            }
            self.settings_unreadable.set(false);
        }
        match self.store.save(&mut settings) {
            Ok(()) => true,
            Err(error) => {
                self.log.error("Settings.Save", &error.to_string());
                false
            }
        }
    }

    pub fn credentials(&self, profile_id: &str) -> Option<Credentials> {
        self.credentials.borrow().get(profile_id).cloned()
    }

    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub fn is_configured(&self) -> bool {
        self.connection().is_ok()
    }

    /// The active bucket, without contacting it.
    pub fn connection(&self) -> Result<Connection, Error> {
        let settings = self.settings.borrow();
        let profile = settings.active_profile();
        let credentials = self
            .credentials(&profile.id)
            .unwrap_or_else(|| Credentials::new("", ""));
        Connection::new(profile, &credentials, &settings, self.log.clone())
    }

    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub fn select_profile(self: &Rc<Self>, id: &str) {
        if self.settings.borrow().active_bucket_profile_id == id {
            return;
        }
        let mut found = false;
        self.change_settings(|settings| found = settings.select_profile(id));
        if found {
            self.generation.set(self.generation.get() + 1);
            self.log
                .info("Session.Profile", "Another bucket was chosen.");
            self.connection_changed();
        }
    }

    /// Everything that depends on the bucket or its settings starts again.
    fn connection_changed(self: &Rc<Self>) {
        self.refresh_shell();
        self.check_connection();
        self.reset_destination();
        self.files_connection_changed();
    }

    /// Adds an entry to the history without blocking the user interface.
    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub fn record(&self, record: Record) {
        let (history, log) = (self.history.clone(), self.log.clone());
        self.handle.spawn_blocking(move || {
            let record = history.record(record, &log);
            on_ui(move |app| app.activity_recorded(&record));
        });
    }

    /// Saves what was edited on the Settings page. `credentials` are those that changed, by profile.
    /// Returns what went wrong; the changes then last until the app ends.
    pub fn apply_settings(
        self: &Rc<Self>,
        new: Settings,
        credentials: Vec<(String, Credentials)>,
    ) -> Result<(), String> {
        let old = self.settings();
        let old_credentials = self.credentials(&old.active_bucket_profile_id);
        let is_saved = self.change_settings(|settings| *settings = new);
        let new = self.settings();
        for (id, credentials) in credentials {
            self.credentials.borrow_mut().set(&id, credentials);
        }
        // Credentials of removed buckets are not kept.
        let removed = old.bucket_profiles.iter().map(|profile| &profile.id);
        let removed: Vec<_> = removed.filter(|id| new.profile(id).is_none()).collect();
        for id in &removed {
            self.credentials.borrow_mut().remove(id);
        }
        self.apply_theme();
        let active = new.active_profile();
        if active != old.active_profile() || self.credentials(&active.id) != old_credentials {
            self.generation.set(self.generation.get() + 1);
            self.connection_changed();
        } else {
            // Nothing that is open or running has to start again.
            self.refresh_shell();
        }
        if new.activity_retention_days != old.activity_retention_days {
            self.activity_retention_changed();
        }
        if !is_saved {
            // The old settings are still on the disk, and so are the credentials that belong to them.
            return Err(
                "The settings could not be written to disk. They are used until the app exits."
                    .to_owned(),
            );
        }
        self.save_credentials(&removed).map_err(|error| {
            self.log.error("Credentials.Save", &error.to_string());
            if new.remember_credentials {
                "The settings were saved, but not the credentials. They are used until the app exits."
            } else {
                "The settings were saved, but the old credentials could not be deleted from the disk."
            }
            .to_owned()
        })
    }

    /// Writes the credentials, or removes the file if they are not to be remembered.
    fn save_credentials(&self, removed: &[&String]) -> std::io::Result<()> {
        if !self.settings.borrow().remember_credentials {
            self.credential_file.clear()?;
            self.credentials_problem.set(None);
            return Ok(());
        }
        match self.credentials_problem.get() {
            None => {}
            Some(LoadError::Undecryptable) => match self.credential_file.set_aside() {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            },
            Some(LoadError::Unreadable) => {
                // The file may be readable by now.
                let active = self.settings.borrow().active_bucket_profile_id.clone();
                let saved = self
                    .credential_file
                    .load(&active, &self.log)
                    .map_err(|_| std::io::Error::other("The saved credentials are unreadable."))?;
                let entered = self.credentials.take();
                let ids = self.settings.borrow().bucket_profiles.clone();
                let ids = ids.iter().map(|profile| profile.id.as_str());
                *self.credentials.borrow_mut() = merge_credentials(saved, &entered, ids, removed);
            }
        }
        self.credentials_problem.set(None);
        self.credential_file.save(&self.credentials.borrow())
    }

    /// Forgets all credentials, in memory and on disk.
    pub fn forget_credentials(self: &Rc<Self>) -> bool {
        *self.credentials.borrow_mut() = CredentialSet::default();
        let result = self.credential_file.clear();
        self.credentials_problem.set(None);
        self.log
            .info("Session.Credentials", "The credentials were cleared.");
        self.generation.set(self.generation.get() + 1);
        self.connection_changed();
        result.is_ok()
    }

    /// Uses the light or dark colours the settings ask for.
    pub fn apply_theme(&self) {
        if let Some(window) = self.window() {
            let is_dark = self.is_dark();
            window.global::<Colors>().set_dark(is_dark);
            if let Some(handle) = crate::files_in::handle(&window) {
                uploader_platform::window::set_dark_title_bar(handle, is_dark);
            }
        }
    }

    /// Shows or hides the settings above the page.
    pub fn show_settings_layer(&self, is_open: bool) {
        if let Some(window) = self.window() {
            window.global::<Layers>().set_settings(is_open);
        }
    }

    // The window

    pub fn window(&self) -> Option<MainWindow> {
        self.window
            .borrow()
            .as_ref()
            .map(|window| window.clone_strong())
    }

    /// The native handle, as the owner of Windows dialogs. 0 if there is no window.
    pub fn window_handle(&self) -> isize {
        self.window()
            .and_then(|window| crate::files_in::handle(&window))
            .unwrap_or(0)
    }

    /// Opens the window or brings it to the front.
    pub fn show_window(self: &Rc<Self>) {
        if let Some(window) = self.window() {
            use slint::winit_030::WinitWindowAccessor;
            window.window().with_winit_window(|window| {
                window.set_minimized(false);
                window.focus_window();
            });
        } else if let Err(error) = self.open_window() {
            self.log.error("App.Window", &error.to_string());
        }
    }

    fn open_window(self: &Rc<Self>) -> Result<(), PlatformError> {
        let window = MainWindow::new()?;
        window.global::<Colors>().set_dark(self.is_dark());
        self.connect_shell(&window);
        self.connect_dialogs(&window);
        self.connect_toasts(&window);
        self.connect_upload(&window);
        self.connect_files(&window);
        self.connect_activity(&window);
        self.connect_settings(&window);
        window.window().on_close_requested(|| {
            // The window must not be destroyed while it still handles its own event.
            Timer::single_shot(Duration::ZERO, || on_ui(|app| app.close_requested()));
            CloseRequestResponse::KeepWindowShown
        });
        crate::files_in::accept(&window);
        *self.window.borrow_mut() = Some(window.clone_strong());
        window.show()?;
        self.page_shown();
        Ok(())
    }

    pub fn is_dark(&self) -> bool {
        match self.settings.borrow().theme() {
            Theme::Dark => true,
            Theme::Light => false,
            Theme::System => uploader_platform::window::system_is_dark(),
        }
    }

    fn close_requested(self: &Rc<Self>) {
        if self.settings.borrow().close_to_tray || self.upload.queue.is_running() {
            self.hide_window();
        } else {
            self.exit();
        }
    }

    /// Destroys the window, which frees nearly all memory of the user interface.
    pub fn hide_window(&self) {
        if let Some(window) = self.window.take()
            && let Err(error) = window.hide()
        {
            self.log.error("App.Window", &error.to_string());
        }
    }

    pub fn refresh_tray(&self) {
        if let Some(tray) = &*self.tray.borrow() {
            tray.set_summary(self.upload_summary().into());
        }
    }

    // The end

    /// Ends the app, after uploads have stopped and cleaned up. Stays open if they cannot.
    pub fn exit(self: &Rc<Self>) {
        if self.exiting.replace(true) {
            return;
        }
        let app = self.clone();
        self.spawn(async move {
            if app.stop_uploads_for_exit().await {
                let _ = slint::quit_event_loop();
            } else {
                app.exiting.set(false);
            }
        });
    }

    async fn stop_uploads_for_exit(self: &Rc<Self>) -> bool {
        let queue = &self.upload.queue;
        if !queue.is_running() {
            return true;
        }
        let Some(keep_parts) = self.ask_keep_parts().await else {
            return false;
        };
        queue.stop(keep_parts);
        let waiting = queue.clone();
        let stopped = self
            .run(async move {
                tokio::time::timeout(STOP_TIMEOUT, waiting.wait_until_idle())
                    .await
                    .is_ok()
            })
            .await;
        if !stopped {
            self.log
                .error("App.Exit", "Uploads did not stop before the exit.");
            self.ask(dialogs::Dialog::message(
                "The app is still finishing an upload",
                "Cloudflare R2 Uploader stayed open so that the upload can be continued later.",
            ))
            .await;
        }
        stopped
    }

    /// Runs after the event loop has ended.
    pub fn finish(&self) {
        if self.settings.borrow().forget_credentials_on_exit
            && let Err(error) = self.credential_file.clear()
        {
            self.log.error("Credentials.Clear", &error.to_string());
        }
        self.hide_window();
        self.tray.take();
        if let Some(runtime) = self.runtime.take() {
            // Entries of the history may still be written, but an open Windows dialog must not hold this up.
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
        self.log.info("App.Exit", "The app ended.");
    }
}

fn finished<T>(result: Result<T, tokio::task::JoinError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// Adds what was entered while the file could not be read to what the file contains.
fn merge_credentials<'a>(
    mut saved: CredentialSet,
    entered: &CredentialSet,
    profile_ids: impl Iterator<Item = &'a str>,
    removed: &[&String],
) -> CredentialSet {
    for id in removed {
        saved.remove(id);
    }
    for id in profile_ids {
        if let Some(credentials) = entered.get(id) {
            saved.set(id, credentials.clone());
        }
    }
    saved
}

/// A release build has no console, so the log is the only place where a crash leaves a trace.
fn log_panics(log: Arc<Log>) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        log.error("App.Panic", &panic.to_string());
        default(panic);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_entered_later_are_newer_and_removed_ones_stay_removed() {
        let set = |entries: &[(&str, &str)]| {
            let mut set = CredentialSet::default();
            for (id, key) in entries {
                set.set(id, Credentials::new(*key, "secret"));
            }
            set
        };
        let saved = set(&[("1", "old"), ("2", "kept"), ("3", "gone")]);
        let entered = set(&[("1", "new")]);
        let removed = "3".to_owned();
        let merged = merge_credentials(saved, &entered, ["1", "2"].into_iter(), &[&removed]);
        assert_eq!(merged.get("1").unwrap().access_key_id, "new");
        assert_eq!(merged.get("2").unwrap().access_key_id, "kept");
        assert!(merged.get("3").is_none());
    }
}
