//! What the whole app shares: settings, credentials, the window, and the way from other threads to the
//! user interface.

use std::{
    cell::{Cell, RefCell},
    fs,
    future::{Future, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::{Rc, Weak},
    sync::Arc,
    task::Poll,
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
    Layers, MainWindow, Theme as Colors, activity,
    dialogs::{self, Dialog},
    files, folders, inspector, notifications, settings, shell, toasts, tray, updates, upload,
};

thread_local! {
    static APP: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

const WENT_WRONG: &str = "Something went wrong and the action could not be completed. The log has more \
    about it.";

#[cfg(feature = "test-build")]
thread_local! {
    /// The panics that did not end the app. The self test must know about each of them.
    pub static PANICS: Cell<usize> = const { Cell::new(0) };
}

/// Runs `action` on the thread of the user interface. Does nothing if the app has ended.
pub fn on_ui(action: impl FnOnce(Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = APP.with_borrow(Weak::upgrade) {
            guarded(|| action(app));
        }
    });
}

/// Runs what a callback, a timer or a message from another thread has to do. A panic in it ends only this
/// action: the uploads and the rest of the app go on. It is in the log already.
///
/// All code of this app that Slint calls has to go through this, `on_ui` or `App::spawn`, because a panic
/// that gets into Slint ends the program.
pub fn guarded(action: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(action)).is_err() {
        tell_about_panic();
    }
}

fn tell_about_panic() {
    #[cfg(feature = "test-build")]
    PANICS.with(|panics| panics.set(panics.get() + 1));
    // Later, because the window may be in the middle of something.
    let _ = slint::invoke_from_event_loop(|| {
        if let Some(app) = APP.with_borrow(Weak::upgrade) {
            // If even this fails, there is no way left to show anything.
            let _ = catch_unwind(AssertUnwindSafe(|| app.show_error(WENT_WRONG)));
        }
    });
}

#[derive(PartialEq)]
enum Reading {
    UpToDate,
    Loaded,
    Unreadable,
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
    /// False while defaults take the place of settings that are damaged or could not be read.
    are_settings_known: Cell<bool>,
    /// Credentials that changed together with settings that could not be written, with the profiles that
    /// were removed. They are written with the next settings, because they belong together.
    unwritten_credentials: RefCell<Option<Vec<String>>>,
    credential_file: CredentialFile,
    credentials: RefCell<CredentialSet>,
    credentials_problem: Cell<Option<LoadError>>,
    /// Changes whenever another bucket is chosen. A result that was asked for earlier is dropped.
    generation: Cell<u64>,
    window: RefCell<Option<MainWindow>>,
    pub tray: tray::State,
    pub notifications: notifications::State,
    exiting: Cell<bool>,
    /// The self test makes this shorter.
    pub stop_timeout: Cell<Duration>,
    pub dialogs: dialogs::State,
    pub toasts: toasts::State,
    pub shell: shell::State,
    pub upload: upload::State,
    pub files: files::State,
    pub folders: folders::State,
    pub inspector: inspector::State,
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
        let (mut settings, source) = store.load(&Log::new(paths.log_dir(), 14));
        let days = settings.log_retention_days.max(1) as u32;
        let log = Arc::new(Log::new(paths.log_dir(), days));
        log.info("App.Start", concat!("Version ", env!("CARGO_PKG_VERSION")));
        log_panics(log.clone());

        let credential_file = CredentialFile::new(paths.credentials_file());
        if settings.forget_credentials_on_exit {
            // Whatever is there was left behind by a crash or a power cut.
            clear_credentials(&credential_file, &log);
        }
        let (credentials, credentials_problem) =
            match credential_file.load(&settings.active_bucket_profile_id, &log) {
                Ok(credentials) => (credentials, None),
                Err(problem) => (CredentialSet::default(), Some(problem)),
            };
        if matches!(source, Source::Damaged) && !credentials.is_empty() {
            // The user's choice is lost with the file. Without this, the next save would delete them.
            settings.remember_credentials = true;
        }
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
            are_settings_known: Cell::new(matches!(source, Source::File | Source::New)),
            unwritten_credentials: RefCell::new(None),
            credential_file,
            credentials: RefCell::new(credentials),
            credentials_problem: Cell::new(credentials_problem),
            generation: Cell::new(0),
            window: RefCell::new(None),
            tray: Default::default(),
            notifications: Default::default(),
            exiting: Cell::new(false),
            stop_timeout: Cell::new(STOP_TIMEOUT),
            dialogs: Default::default(),
            toasts: Default::default(),
            shell: Default::default(),
            upload,
            files: Default::default(),
            folders: Default::default(),
            inspector: Default::default(),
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
        self.start_tray()?;
        if launch == Launch::Show && !self.settings.borrow().start_minimized {
            self.open_window()?;
        }
        self.check_connection();
        self.clean_up_later();
        self.look_for_updates_later();
        Ok(())
    }

    pub fn are_settings_known(&self) -> bool {
        self.are_settings_known.get()
    }

    /// Old states, logs and history entries are removed without holding up the start.
    fn clean_up_later(&self) {
        // The defaults must not decide how much of the history is kept.
        let days = if self.are_settings_known() {
            self.settings.borrow().activity_retention_days
        } else {
            0
        };
        let (history, states) = (self.history.clone(), self.upload.states.clone());
        let updates = self.paths.update_dir();
        let previews = self.paths.preview_cache_dir();
        let start = std::time::SystemTime::now();
        self.handle.spawn_blocking(move || {
            // Copies that could not be deleted when the app ended, because they were open.
            crate::inspector::clean_cache(&previews, start);
            if let Ok(days) = u32::try_from(days)
                && days > 0
            {
                let _ = history.prune(days);
            }
            states.remove_stale(30);
            uploader_platform::update::remove_old_downloads(&updates);
        });
    }

    fn report_problems(&self, source: &Source) {
        let settings = match source {
            Source::File | Source::New => None,
            Source::Damaged => Some(Dialog::message(
                "The settings file was damaged",
                "The app uses its default settings. The damaged file was kept as \
                 settings.json.invalid in the data folder.",
            )),
            Source::Unreadable(error) => {
                let mut dialog = Dialog::message(
                    "The settings file could not be read",
                    "The app uses its default settings for now. Another program may be using the \
                     file. Restart the app to try again. Your file is not changed until then.",
                );
                dialog.data.details = error.into();
                Some(dialog)
            }
        };
        let credentials = self.credentials_problem.get().map(|problem| match problem {
            LoadError::Unreadable => Dialog::message(
                "The saved credentials could not be read",
                "Another program may be using the file. Restart the app to try again.",
            ),
            LoadError::Undecryptable => Dialog::message(
                "The saved credentials cannot be used",
                "They belong to another Windows user or are damaged. Enter them again in Settings.",
            ),
        });
        for mut dialog in settings.into_iter().chain(credentials) {
            dialog.data.is_error = true;
            self.tell(dialog);
        }
    }

    // Work outside the user interface

    /// Runs a future on this thread. It may use the app and the window. A panic, also one in the work it
    /// waits for with `run`, ends the future with a message.
    pub fn spawn(self: &Rc<Self>, future: impl Future<Output = ()> + 'static) {
        let mut future = Box::pin(future);
        let guarded = poll_fn(move |context| {
            let step = || future.as_mut().poll(context);
            catch_unwind(AssertUnwindSafe(step)).unwrap_or_else(|_| {
                tell_about_panic();
                Poll::Ready(())
            })
        });
        // This fails only if there is no event loop, and then there is nothing to show either.
        let _ = slint::spawn_local(guarded);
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
        // Else the defaults that were used meanwhile would replace the user's settings.
        let is_readable = self.read_settings_again() != Reading::Unreadable;
        let mut settings = self.settings.borrow_mut();
        change(&mut settings);
        settings.clean();
        if !is_readable {
            return false;
        }
        let result = self.store.save(&mut settings);
        drop(settings);
        if let Err(error) = result {
            self.log.error("Settings.Save", &error.to_string());
            return false;
        }
        if let Some(removed) = self.unwritten_credentials.take()
            && let Err(error) = self.save_credentials(&removed.iter().collect::<Vec<_>>())
        {
            self.log.error("Credentials.Save", &error.to_string());
            self.unwritten_credentials.replace(Some(removed));
        }
        true
    }

    /// Loads the settings now if the file could not be read when the app started.
    fn read_settings_again(&self) -> Reading {
        if !self.settings_unreadable.get() {
            return Reading::UpToDate;
        }
        let (settings, source) = self.store.load(&self.log);
        if matches!(source, Source::Unreadable(_)) {
            return Reading::Unreadable;
        }
        self.settings_unreadable.set(false);
        self.are_settings_known
            .set(matches!(source, Source::File | Source::New));
        *self.settings.borrow_mut() = settings;
        Reading::Loaded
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
        self.connection_with(&self.settings.borrow())
    }

    /// The bucket that is active in `settings`.
    pub fn connection_with(&self, settings: &Settings) -> Result<Connection, Error> {
        let profile = settings.active_profile();
        let credentials = self
            .credentials(&profile.id)
            .unwrap_or_else(|| Credentials::new("", ""));
        let find_proxy = uploader_platform::proxy::for_url;
        let log = self.log.clone();
        Connection::new(profile, &credentials, settings, log, find_proxy)
    }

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
            // Files that were not started go to the new bucket, so the page has to say so.
            self.apply_destination();
            self.connection_changed();
        }
    }

    /// Everything that depends on the bucket or its settings starts again.
    fn connection_changed(self: &Rc<Self>) {
        self.refresh_shell();
        self.check_connection();
        // It shows the folders of the old bucket.
        self.close_folders();
        self.files_connection_changed();
    }

    /// Adds an entry to the history without blocking the user interface.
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
        if self.read_settings_again() == Reading::Loaded {
            self.generation.set(self.generation.get() + 1);
            self.apply_theme();
            self.reset_destination();
            self.connection_changed();
            return Err(
                "The settings file can be read again. Its contents were loaded; please make \
                 your changes once more."
                    .to_owned(),
            );
        }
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
        let destination = |settings: &Settings| {
            (
                settings.key_prefix.clone(),
                settings.overwrite_behavior,
                settings.preserve_folder_structure,
            )
        };
        if destination(&new) == destination(&old) {
            self.apply_destination();
        } else {
            self.reset_destination();
        }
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
            let removed = removed.into_iter().cloned().collect();
            self.unwritten_credentials.replace(Some(removed));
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
        let theme = window.global::<Colors>();
        theme.set_dark(self.is_dark());
        theme.set_mono(crate::fonts::mono().into());
        self.connect_shell(&window);
        self.connect_dialogs(&window);
        self.connect_toasts(&window);
        self.connect_upload(&window);
        self.connect_files(&window);
        self.connect_folders(&window);
        self.connect_activity(&window);
        self.connect_settings(&window);
        window.window().on_close_requested(|| {
            // The window must not be destroyed while it still handles its own event.
            Timer::single_shot(Duration::ZERO, || on_ui(|app| app.close_requested()));
            CloseRequestResponse::KeepWindowShown
        });
        crate::files_in::accept(&window, self);
        *self.window.borrow_mut() = Some(window.clone_strong());
        self.restore_placement(&window);
        window.show()?;
        self.page_shown();
        self.window_changed();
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
        if self.settings.borrow().close_to_tray || self.upload.queue.is_running() || self.has_job()
        {
            self.hide_window();
            self.notify_still_running();
        } else {
            self.exit();
        }
    }

    /// Destroys the window, which frees nearly all memory of the user interface.
    pub fn hide_window(&self) {
        self.close_folders();
        if let Some(window) = self.window() {
            self.keep_placement(window.window());
        }
        if let Some(window) = self.window.take()
            && let Err(error) = window.hide()
        {
            self.log.error("App.Window", &error.to_string());
        }
        self.window_changed();
        self.release_preview();
    }

    // The end

    /// Ends the app, after uploads have stopped and cleaned up. Stays open if they cannot.
    pub fn exit(self: &Rc<Self>) {
        if self.exiting.replace(true) {
            // The question may be waiting in a window that was closed.
            if !self.dialogs.is_empty() {
                self.show_window();
            }
            return;
        }
        /// The app can be ended later if this attempt stops for any reason.
        struct Attempt(Rc<App>);
        impl Drop for Attempt {
            fn drop(&mut self) {
                self.0.exiting.set(false);
            }
        }
        let attempt = Attempt(self.clone());
        self.spawn(async move {
            // Changes in the settings that are not saved, then uploads that are not finished.
            if attempt.0.settle_before_end().await {
                let _ = slint::quit_event_loop();
            }
        });
    }

    /// Asks about everything an end of the app would cut off: unsaved settings, work on the Files page, and
    /// uploads. Returns false if the app has to stay.
    pub async fn settle_before_end(self: &Rc<Self>) -> bool {
        // All questions first, because "Go back" must not come too late for anything.
        self.settle_settings().await
            && self.ask_about_job().await
            && self.stop_uploads_for_exit().await
            && self.stop_job().await
    }

    pub async fn stop_uploads_for_exit(self: &Rc<Self>) -> bool {
        let queue = &self.upload.queue;
        if !queue.is_running() {
            return true;
        }
        let Some(keep_parts) = self.ask_before_exit().await else {
            return false;
        };
        queue.stop(keep_parts);
        let waiting = queue.clone();
        let limit = self.stop_timeout.get();
        let stopped = self
            .run(async move {
                tokio::time::timeout(limit, waiting.wait_until_idle())
                    .await
                    .is_ok()
            })
            .await;
        if !stopped {
            self.log
                .error("App.Exit", "Uploads did not stop before the exit.");
            self.ask(Dialog::message(
                "The app is still finishing an upload",
                "Cloudflare R2 Uploader stayed open so that the upload can be continued later.",
            ))
            .await;
        }
        stopped
    }

    /// Windows ends this program as soon as this returns, so there is time only for the most important.
    /// What is needed to continue uploads is on the disk already, because it is saved after every part.
    pub fn session_ending(&self) {
        self.log.info("App.Exit", "The Windows session is ending.");
        self.forget_credentials_if_wanted();
        self.upload.queue.stop(true);
        // An installer that asked the app to close waits for it.
        let _ = slint::quit_event_loop();
    }

    fn forget_credentials_if_wanted(&self) {
        if self.settings.borrow().forget_credentials_on_exit {
            clear_credentials(&self.credential_file, &self.log);
        }
    }

    /// Runs after the event loop has ended.
    pub fn finish(&self) {
        self.forget_credentials_if_wanted();
        self.hide_window();
        self.remove_tray();
        crate::inspector::remove_cache(&self.paths.preview_cache_dir());
        if let Some(runtime) = self.runtime.take() {
            // Entries of the history may still be written, but an open Windows dialog must not hold this up.
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
        self.log.info("App.Exit", "The app ended.");
    }
}

fn clear_credentials(file: &CredentialFile, log: &Log) {
    if let Err(error) = file.clear() {
        log.error("Credentials.Clear", &error.to_string());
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
    fn a_panic_ends_only_the_action() {
        guarded(|| panic!("expected by this test"));
        let mut is_done = false;
        guarded(|| is_done = true);
        assert!(is_done);
    }

    /// This crate's tests use the engine as the program does. Only the test program accepts such an
    /// address.
    #[cfg(not(feature = "test-build"))]
    #[test]
    fn the_normal_program_refuses_addresses_without_encryption() {
        let directory = tempfile::tempdir().unwrap();
        let profile = uploader_core::settings::BucketProfile {
            bucket_name: "bucket".to_owned(),
            custom_endpoint: "http://127.0.0.1:9000".to_owned(),
            ..Default::default()
        };
        let log = Arc::new(Log::new(directory.path(), 1));
        let credentials = Credentials::new("id", "secret");
        let settings = Settings::default();
        assert!(Connection::new(&profile, &credentials, &settings, log, |_| None).is_err());
    }

    /// Another program may hold the file while the app starts.
    #[cfg(unix)]
    #[test]
    fn settings_that_were_locked_at_the_start_are_not_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        // A folder in place of the file cannot be read, whatever the user may do.
        fs::create_dir(&path).unwrap();
        let app = App::new(AppPaths::new(directory.path())).unwrap();
        assert!(!app.change_settings(|settings| settings.part_size_mib = 32));

        fs::remove_dir(&path).unwrap();
        let mut saved = Settings::fresh();
        saved.bucket_profiles[0].bucket_name = "precious".to_owned();
        SettingsStore::new(&path).save(&mut saved).unwrap();
        assert!(app.apply_settings(Settings::fresh(), Vec::new()).is_err());
        assert_eq!(app.settings().active_profile().bucket_name, "precious");
        assert!(app.change_settings(|settings| settings.part_size_mib = 16));
        let (settings, _) = SettingsStore::new(&path).load(&app.log);
        assert_eq!(settings.active_profile().bucket_name, "precious");
        assert_eq!(settings.part_size_mib, 16);
    }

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

    #[test]
    fn credentials_that_must_be_forgotten_do_not_survive() {
        let folder = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(folder.path());
        let log = Log::new(paths.log_dir(), 1);
        let store = SettingsStore::new(paths.settings_file());
        let (mut settings, _) = store.load(&log);
        settings.forget_credentials_on_exit = true;
        store.save(&mut settings).unwrap();
        let id = settings.active_bucket_profile_id.clone();
        let file = CredentialFile::new(paths.credentials_file());
        let mut saved = CredentialSet::default();
        saved.set(&id, Credentials::new("made-up-id", "made-up-secret"));
        let is_there = || file.load(&id, &log).unwrap().get(&id).is_some();

        // The app was killed before it could forget them.
        file.save(&saved).unwrap();
        assert!(is_there());
        let app = App::new(paths.clone()).unwrap();
        assert!(app.credentials(&id).is_none());
        assert!(!is_there());

        // The user signs out of Windows.
        file.save(&saved).unwrap();
        app.session_ending();
        assert!(!is_there());
    }

    /// What belongs together is written together, also after a save that failed.
    #[cfg(unix)]
    #[test]
    fn credentials_follow_the_settings_after_a_failed_save() {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(directory.path().join("data"));
        let app = App::new(paths.clone()).unwrap();
        app.change_settings(|settings| settings.remember_credentials = true);
        let on_disk = || {
            CredentialFile::new(paths.credentials_file())
                .load("", &app.log)
                .unwrap()
        };

        // Nothing can be written while a folder is in the place of the file.
        fs::remove_file(paths.settings_file()).unwrap();
        fs::create_dir(paths.settings_file()).unwrap();
        fs::write(paths.settings_file().join("x"), "").unwrap();
        let mut settings = app.settings();
        settings.bucket_profiles[0].bucket_name = "new".to_owned();
        let id = settings.active_bucket_profile_id.clone();
        let entered = vec![(id.clone(), Credentials::new("new-id", "new-secret"))];
        assert!(app.apply_settings(settings, entered).is_err());
        assert!(on_disk().get(&id).is_none());

        fs::remove_dir_all(paths.settings_file()).unwrap();
        assert!(app.change_settings(|settings| settings.part_size_mib = 16));
        assert_eq!(on_disk().get(&id).unwrap().access_key_id, "new-id");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_settings_do_not_shorten_the_history() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join("settings.json")).unwrap();
        let app = App::new(AppPaths::new(directory.path())).unwrap();
        let mut old = Record::new(
            uploader_core::activity::Action::Upload,
            uploader_core::activity::Outcome::Success,
            "old",
        );
        old.time -= chrono::Duration::days(300);
        app.history.record(old, &app.log);
        app.clean_up_later();
        // Waits for the work that was started.
        app.runtime
            .take()
            .unwrap()
            .shutdown_timeout(Duration::from_secs(10));
        let all = app.history.query(&Default::default()).unwrap();
        assert_eq!(all.len(), 1);
    }
}
