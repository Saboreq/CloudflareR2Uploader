//! Updates of the app itself.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use slint::Timer;
use uploader_core::manifest::Manifest;
use uploader_platform::update::{Channel, Error};

use crate::{
    ButtonKind,
    app::{App, guarded, on_ui},
    dialogs::Dialog,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Leaves the start to more urgent work.
const FIRST_CHECK: Duration = Duration::from_millis(2500);

pub struct State {
    /// Nothing means that this copy never updates itself.
    channel: RefCell<Option<Channel>>,
    progress: RefCell<Progress>,
    /// The newest version, if it is newer than this one.
    available: RefCell<Option<Manifest>>,
    installer: RefCell<Option<PathBuf>>,
    /// The user waits for the result of the running check.
    is_asked: Cell<bool>,
    /// From the question about the installation until it was answered with no, or failed.
    is_installing: Cell<bool>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            channel: RefCell::new(Channel::installed()),
            progress: Default::default(),
            available: Default::default(),
            installer: Default::default(),
            is_asked: Default::default(),
            is_installing: Default::default(),
        }
    }
}

/// How far an update is. The Settings page shows this.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Progress {
    /// Nobody has looked yet, or this build has no update address.
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available {
        version: String,
        notes: String,
    },
    Downloading {
        version: String,
        fraction: f32,
    },
    /// The installer was downloaded and checked.
    Ready {
        version: String,
    },
    Failed(String),
}

/// What the user reads. The log has the technical reason.
fn explain(what: &str, error: &Error) -> String {
    let why = match error {
        Error::Network(_) => "Check the network connection, then try again.",
        Error::ProxyLogin => {
            "The proxy asks for a password, and this app cannot sign in to it. Ask your network \
             administrator."
        }
        Error::Rejected(_) => "The update did not pass the security checks.",
        Error::File(_) => "The file could not be saved on this PC.",
    };
    format!("{what} {why}")
}

fn offer(manifest: &Manifest) -> Progress {
    Progress::Available {
        version: manifest.version.clone(),
        notes: manifest.notes.clone(),
    }
}

struct Attempt(Rc<App>);

impl Drop for Attempt {
    fn drop(&mut self) {
        self.0.updates.is_installing.set(false);
    }
}

impl App {
    #[allow(dead_code, reason = "used by the Settings page")]
    pub fn update_progress(&self) -> Progress {
        self.updates.progress.borrow().clone()
    }

    fn set_update_progress(&self, progress: Progress) {
        *self.updates.progress.borrow_mut() = progress;
        self.refresh_updates();
    }

    /// Looks for a newer version once, soon after the start.
    pub fn look_for_updates_later(self: &Rc<Self>) {
        let app = Rc::downgrade(self);
        Timer::single_shot(FIRST_CHECK, move || {
            guarded(|| {
                if let Some(app) = app.upgrade()
                    && app.are_settings_known()
                    && app.settings().check_for_updates_automatically
                {
                    app.check_for_updates(false);
                }
            })
        });
    }

    /// Looks for a newer version. Only a check the user asked for reports problems.
    pub fn check_for_updates(self: &Rc<Self>, asked_by_user: bool) {
        let state = &self.updates;
        let is_checking = *state.progress.borrow() == Progress::Checking;
        let is_downloading = matches!(*state.progress.borrow(), Progress::Downloading { .. });
        if is_downloading || state.is_installing.get() {
            return;
        }
        if is_checking {
            // The running check now has somebody who waits for it.
            state.is_asked.set(state.is_asked.get() || asked_by_user);
            return;
        }
        let Some(channel) = state.channel.borrow().clone() else {
            if asked_by_user {
                let text = "This build has no update channel configured.";
                self.set_update_progress(Progress::Failed(text.to_owned()));
            }
            return;
        };
        state.is_asked.set(asked_by_user);
        self.set_update_progress(Progress::Checking);
        let app = self.clone();
        self.spawn(async move {
            let result = app.run(async move { channel.check(VERSION).await }).await;
            app.update_checked(result);
        });
    }

    fn update_checked(self: &Rc<Self>, result: Result<Option<Manifest>, Error>) {
        let state = &self.updates;
        let is_asked = state.is_asked.take();
        let progress = match &result {
            Ok(Some(manifest)) => {
                let is_known = state.available.borrow().as_ref() == Some(manifest);
                if is_known && state.installer.borrow().is_some() {
                    Progress::Ready {
                        version: manifest.version.clone(),
                    }
                } else {
                    state.installer.take();
                    if !is_asked {
                        self.notify_update(&manifest.version);
                    }
                    offer(manifest)
                }
            }
            Ok(None) => Progress::UpToDate,
            Err(error) => {
                self.log
                    .warning("Update.Check", &format!("The update check failed: {error}"));
                let what = "The update check could not be completed.";
                // An update that is known already stays, and so does its installer.
                let known = state.available.borrow().clone();
                if let Some(manifest) = &known {
                    if is_asked {
                        self.show_error(explain(what, error));
                    }
                    if state.installer.borrow().is_some() {
                        let version = manifest.version.clone();
                        Progress::Ready { version }
                    } else {
                        offer(manifest)
                    }
                } else if is_asked {
                    Progress::Failed(explain(what, error))
                } else {
                    Progress::Unknown
                }
            }
        };
        if let Ok(found) = result {
            *state.available.borrow_mut() = found;
        }
        self.set_update_progress(progress);
    }

    /// Downloads and checks the installer of the available version, then asks whether to install it.
    #[allow(dead_code, reason = "used by the Settings page")]
    pub fn download_update(self: &Rc<Self>) {
        let state = &self.updates;
        if !matches!(*state.progress.borrow(), Progress::Available { .. }) {
            return;
        }
        let channel = state.channel.borrow().clone();
        let manifest = state.available.borrow().clone();
        let (Some(channel), Some(manifest)) = (channel, manifest) else {
            return;
        };
        let version = manifest.version.clone();
        self.set_update_progress(Progress::Downloading {
            version: version.clone(),
            fraction: 0.0,
        });
        let on_progress = report_percent(version.clone(), manifest.size_bytes.max(1) as u64);
        let folder = self.paths.update_dir();
        let app = self.clone();
        self.spawn(async move {
            let download = async move {
                channel
                    .download(&manifest, VERSION, &folder, on_progress)
                    .await
            };
            match app.run(download).await {
                Ok(path) => {
                    *app.updates.installer.borrow_mut() = Some(path);
                    app.set_update_progress(Progress::Ready { version });
                    app.install_update();
                }
                Err(error) => {
                    app.log
                        .warning("Update.Download", &format!("The download failed: {error}"));
                    app.offer_update_again();
                    let text = explain("The installer was not opened.", &error);
                    app.ask(Dialog::message("Update download failed", text))
                        .await;
                }
            }
        });
    }

    /// Goes back to the point before the download.
    fn offer_update_again(&self) {
        self.updates.installer.take();
        let available = self.updates.available.borrow().clone();
        self.set_update_progress(available.as_ref().map_or(Progress::Unknown, offer));
    }

    #[cfg(feature = "test-build")]
    pub fn is_installing_update(&self) -> bool {
        self.updates.is_installing.get()
    }

    /// Asks, then ends the app and starts the installer. Does nothing without a checked installer.
    pub fn install_update(self: &Rc<Self>) {
        let state = &self.updates;
        let channel = state.channel.borrow().clone();
        let manifest = state.available.borrow().clone();
        let path = state.installer.borrow().clone();
        let (Some(channel), Some(manifest), Some(path)) = (channel, manifest, path) else {
            return;
        };
        if state.is_installing.replace(true) {
            // The question may be waiting in a window that was closed.
            self.show_window();
            return;
        }
        let app = self.clone();
        self.spawn(async move {
            // Another attempt is possible after this one, however it ends.
            let attempt = Attempt(app);
            attempt.0.ask_and_install(channel, manifest, path).await;
        });
    }

    async fn ask_and_install(self: &Rc<Self>, channel: Channel, manifest: Manifest, path: PathBuf) {
        let text = format!(
            "Cloudflare R2 Uploader {} is ready. The app will close, and the installer opens it again \
             when it is finished.",
            manifest.version
        );
        let question = Dialog::new("Install update now?", text).buttons(&[
            ("Install now", ButtonKind::Primary),
            ("Later", ButtonKind::Normal),
        ]);
        if self.ask(question).await.map(|reply| reply.button) != Some(0) {
            return;
        }
        // Locked from here until it runs, so the wait for uploads gives nobody time to replace it.
        let checked = self
            .run_blocking(move || channel.open_verified(&manifest, &path))
            .await;
        let installer = match checked {
            Ok(installer) => installer,
            Err(error) => {
                self.log.warning(
                    "Update.Install",
                    &format!("The installer was refused: {error}"),
                );
                self.offer_update_again();
                self.ask(Dialog::message(
                    "Update could not start",
                    "The downloaded installer is missing or was changed, so it was not started. \
                     Download it again.",
                ))
                .await;
                return;
            }
        };
        // The same way out as "Exit". Without it the installer never starts.
        if !self.settle_before_end().await || self.upload.queue.is_running() {
            return;
        }
        match installer.start() {
            Ok(()) => {
                self.log
                    .info("Update.Install", "The installer was started.");
                let _ = slint::quit_event_loop();
            }
            Err(error) => {
                self.log.error(
                    "Update.Install",
                    &format!("The installer did not start: {error}"),
                );
                self.ask(Dialog::message(
                    "Update could not start",
                    "The installer was downloaded and verified, but Windows did not start it.",
                ))
                .await;
            }
        }
    }

    #[cfg(feature = "test-build")]
    pub fn set_update_channel(&self, channel: Option<Channel>) {
        self.updates.channel.replace(channel);
    }
}

/// Passes on whole percents, so that a fast download does not keep the user interface busy.
fn report_percent(version: String, total: u64) -> impl Fn(u64) + Send {
    let last = AtomicU32::new(0);
    move |bytes| {
        let percent = (bytes * 100 / total) as u32;
        if last.swap(percent, Ordering::Relaxed) == percent {
            return;
        }
        let version = version.clone();
        on_ui(move |app| {
            // The last steps may arrive after the end.
            let is_running = matches!(*app.updates.progress.borrow(), Progress::Downloading { .. });
            if is_running {
                app.set_update_progress(Progress::Downloading {
                    version,
                    fraction: percent as f32 / 100.0,
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_are_explained_without_technical_words() {
        let text = explain("It failed.", &Error::Network("dns error".to_owned()));
        assert_eq!(
            text,
            "It failed. Check the network connection, then try again."
        );
        let text = explain("It failed.", &Error::Rejected("signature"));
        assert_eq!(
            text,
            "It failed. The update did not pass the security checks."
        );
    }
}
