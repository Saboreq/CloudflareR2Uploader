//! Notifications of Windows. They never name objects, because others may see the screen.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Mutex, MutexGuard, PoisonError},
};

use uploader_core::settings::Settings;
use uploader_platform::notifications as native;
use uploader_r2::{
    error::Error,
    queue::{Item, Status},
};

use crate::{app::App, settings::Section};

#[derive(Default)]
pub struct State {
    /// "Still running" is shown once.
    said_still_running: Cell<bool>,
    /// What a click on the newest notification opens.
    opens_updates: Cell<bool>,
    /// Every notification, for the self test.
    #[cfg(feature = "test-build")]
    pub shown: std::cell::RefCell<Vec<String>>,
}

/// The uploads that ended since the last look.
static FINISHED: Mutex<Counts> = Mutex::new(Counts {
    completed: 0,
    failed: 0,
    offline: 0,
});

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Counts {
    completed: usize,
    failed: usize,
    /// How many of the failed ones never reached R2.
    offline: usize,
}

#[derive(Debug, PartialEq)]
struct Message {
    title: &'static str,
    text: String,
    is_warning: bool,
}

impl Counts {
    fn add(&mut self, item: &Item) {
        match item.status {
            Status::Completed => self.completed += 1,
            Status::Failed => {
                self.failed += 1;
                self.offline += usize::from(is_offline(item));
            }
            _ => {}
        }
    }
}

fn finished() -> MutexGuard<'static, Counts> {
    FINISHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts an upload that ended. The queue calls this on another thread, before it ends its run.
pub fn count(item: &Item) {
    finished().add(item);
}

/// Whether the upload failed because R2 could not be reached. The queue keeps only the text.
fn is_offline(item: &Item) -> bool {
    let kinds = [
        Error::Dns,
        Error::Tls,
        Error::Timeout,
        Error::Network,
        Error::Proxy,
        Error::ProxyLogin,
    ];
    kinds.iter().any(|error| {
        let headline = error(String::new()).explain().headline;
        item.error.starts_with(&headline)
    })
}

fn files(count: usize) -> String {
    match count {
        1 => "1 file".to_owned(),
        count => format!("{count} files"),
    }
}

/// One message for a whole run of the queue.
fn message(counts: Counts, settings: &Settings) -> Option<Message> {
    let was = |count| if count == 1 { "was" } else { "were" };
    if !settings.show_tray_notifications {
        None
    } else if counts.offline > 0 && settings.notify_on_connection_error {
        Some(Message {
            title: "Connection error",
            text: format!(
                "Cloudflare R2 could not be reached. {} {} not uploaded.",
                files(counts.failed),
                was(counts.failed)
            ),
            is_warning: true,
        })
    } else if counts.failed > 0 && settings.notify_on_transfer_failure {
        let total = counts.completed + counts.failed;
        Some(Message {
            title: "Transfer failed",
            text: if total == 1 {
                "The file could not be uploaded.".to_owned()
            } else {
                format!("{} of {total} files could not be uploaded.", counts.failed)
            },
            is_warning: true,
        })
    } else if counts.completed > 0 && settings.notify_on_transfer_complete {
        Some(Message {
            title: "Transfer completed",
            text: format!(
                "{} {} uploaded.",
                files(counts.completed),
                was(counts.completed)
            ),
            is_warning: false,
        })
    } else {
        None
    }
}

impl App {
    fn notify(&self, message: &Message, opens_updates: bool) {
        self.notifications.opens_updates.set(opens_updates);
        #[cfg(feature = "test-build")]
        self.notifications
            .shown
            .borrow_mut()
            .push(format!("{}: {}", message.title, message.text));
        if !native::show(message.title, &message.text, message.is_warning) {
            self.log
                .warning("App.Notification", "A notification could not be shown.");
        }
    }

    /// Reports a run of the queue once it has ended, if nobody could see it.
    pub fn notify_finished_uploads(&self) {
        // Everything of a run is counted before it ends, so the order matters here.
        if self.upload.queue.is_running() {
            return;
        }
        let counts = std::mem::take(&mut *finished());
        if !self.is_window_visible()
            && let Some(message) = message(counts, &self.settings())
        {
            self.notify(&message, false);
        }
    }

    /// Explains, once, that closing the window did not end the app.
    pub fn notify_still_running(&self) {
        if self.settings().show_tray_notifications
            && !self.notifications.said_still_running.replace(true)
        {
            let message = Message {
                title: "Still running",
                text:
                    "Cloudflare R2 Uploader is continuing in the notification area. Use Exit from \
                       the tray menu to close it."
                        .to_owned(),
                is_warning: false,
            };
            self.notify(&message, false);
        }
    }

    /// Unlike the others, this one also appears while the window is open.
    pub fn notify_update(&self, version: &str) {
        let settings = self.settings();
        if settings.show_tray_notifications && settings.notify_on_update_available {
            let message = Message {
                title: "Update available",
                text: format!("Cloudflare R2 Uploader {version} is ready to download."),
                is_warning: false,
            };
            self.notify(&message, true);
        }
    }

    pub fn notification_clicked(self: &Rc<Self>) {
        self.show_window();
        if self.notifications.opens_updates.get() {
            self.open_settings(Section::Updates);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uploader_core::time;
    use uploader_r2::upload::LocalFile;

    use super::*;

    fn counts(completed: usize, failed: usize, offline: usize) -> Counts {
        Counts {
            completed,
            failed,
            offline,
        }
    }

    fn text(counts: Counts, change: impl FnOnce(&mut Settings)) -> String {
        let mut settings = Settings::default();
        change(&mut settings);
        message(counts, &settings).map_or_else(String::new, |message| {
            format!("{}: {}", message.title, message.text)
        })
    }

    #[test]
    fn a_run_gives_one_message() {
        for (counts, expected) in [
            (counts(0, 0, 0), ""),
            (counts(1, 0, 0), "Transfer completed: 1 file was uploaded."),
            (
                counts(3, 0, 0),
                "Transfer completed: 3 files were uploaded.",
            ),
            (
                counts(0, 1, 0),
                "Transfer failed: The file could not be uploaded.",
            ),
            (
                counts(3, 2, 0),
                "Transfer failed: 2 of 5 files could not be uploaded.",
            ),
            (
                counts(3, 2, 1),
                "Connection error: Cloudflare R2 could not be reached. 2 files were not uploaded.",
            ),
        ] {
            assert_eq!(text(counts, |_| {}), expected);
        }
    }

    #[test]
    fn every_kind_can_be_turned_off() {
        let all = counts(3, 2, 1);
        assert_eq!(text(all, |s| s.show_tray_notifications = false), "");
        let failed = text(all, |s| s.notify_on_connection_error = false);
        assert!(failed.starts_with("Transfer failed"), "{failed}");
        let completed = text(all, |s| {
            s.notify_on_connection_error = false;
            s.notify_on_transfer_failure = false;
        });
        assert_eq!(completed, "Transfer completed: 3 files were uploaded.");
        let nothing = text(counts(3, 0, 0), |s| s.notify_on_transfer_complete = false);
        assert_eq!(nothing, "");
    }

    #[test]
    fn failures_without_a_connection_are_told_apart() {
        let mut finished = Counts::default();
        let mut item = Item {
            id: 1,
            file: LocalFile {
                path: "C:/a.bin".into(),
                size: 1,
                modified: time::now(),
            },
            relative: "a.bin".to_owned(),
            key: "a.bin".to_owned(),
            status: Status::Failed,
            detail: String::new(),
            done: 0,
            bytes_per_second: 0.0,
            parts_done: 0,
            parts: 0,
            retries: 0,
            error: Error::Dns("no such host".to_owned()).explain().to_string(),
            error_code: String::new(),
            technical: String::new(),
            public_url: None,
            bucket: "bucket".to_owned(),
            profile: String::new(),
            is_retry: false,
            elapsed: Duration::ZERO,
        };
        finished.add(&item);
        item.error = Error::Network("reset".to_owned()).explain().to_string();
        finished.add(&item);
        item.error = Error::Service {
            status: 403,
            code: "AccessDenied".to_owned(),
            message: String::new(),
            request_id: String::new(),
        }
        .explain()
        .to_string();
        finished.add(&item);
        item.status = Status::Cancelled;
        finished.add(&item);
        item.status = Status::Completed;
        finished.add(&item);
        assert_eq!(finished, counts(1, 3, 2));
    }
}
