//! The bar that shows what is being done with many objects, and stops it.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use slint::{ComponentHandle, Timer};
use uploader_core::{format, progress::Throttle};
use uploader_r2::{CancellationToken, operations::Progress};

use super::amount;
use crate::{
    ButtonKind, Files, MainWindow,
    app::{App, guarded, on_ui},
    dialogs::Dialog,
};

/// The bar appears after this time.
const DELAY: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct State {
    current: RefCell<Option<Current>>,
    next_id: Cell<u64>,
}

struct Current {
    id: u64,
    /// Work that is done at once shows no bar, because the list would jump.
    is_visible: bool,
    title: String,
    progress: Progress,
    cancel: CancellationToken,
}

/// Work the user can see and stop. The bar disappears when this is dropped.
pub struct Job {
    app: Weak<App>,
    id: u64,
    pub cancel: CancellationToken,
}

impl Job {
    /// Shows the progress in the bar, a few times per second.
    pub fn report(&self) -> impl Fn(Progress) + Send + Sync + 'static {
        let throttle = Throttle::new(Duration::from_millis(100));
        let id = self.id;
        move |progress: Progress| {
            let is_last = progress.total > 0 && progress.done == progress.total;
            if throttle.allow(Instant::now(), is_last) {
                on_ui(move |app| app.change_job(id, |current| current.progress = progress));
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(app) = self.app.upgrade() {
            app.files.jobs.current.take();
            app.job_changed();
        }
    }
}

/// What the bar says: the object, the numbers, and how full it is. Less than zero is not known.
fn describe(progress: &Progress) -> (String, String, f32) {
    if progress.total == 0 {
        let found = match progress.done {
            0 => String::new(),
            count => format!("{} found", amount(count, "object")),
        };
        return (found, String::new(), -1.0);
    }
    let mut numbers = Vec::new();
    if progress.total > 1 {
        numbers.push(format!("{} / {}", progress.done, progress.total));
    }
    let fraction = if progress.bytes > 0 && progress.total_bytes > 0 {
        numbers.push(format::progress(progress.bytes, progress.total_bytes));
        progress.bytes as f32 / progress.total_bytes as f32
    } else {
        progress.done as f32 / progress.total as f32
    };
    let current = progress.current.clone();
    (current, numbers.join(" · "), fraction.clamp(0.0, 1.0))
}

async fn wait(time: Duration) {
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    Timer::single_shot(time, move || {
        let _ = sender.send(());
    });
    let _ = receiver.await;
}

impl App {
    /// Starts to show a job. One runs at a time; if there is one already, this says so.
    pub fn begin_job(self: &Rc<Self>, title: &str) -> Option<Job> {
        let state = &self.files.jobs;
        if self.has_job() {
            self.show_error("Something else is still being done. Wait for it or cancel it first.");
            return None;
        }
        let job = Job {
            app: Rc::downgrade(self),
            id: state.next_id.get(),
            cancel: CancellationToken::new(),
        };
        state.next_id.set(job.id + 1);
        *state.current.borrow_mut() = Some(Current {
            id: job.id,
            is_visible: false,
            title: title.to_owned(),
            progress: Progress::default(),
            cancel: job.cancel.clone(),
        });
        let (app, id) = (Rc::downgrade(self), job.id);
        Timer::single_shot(DELAY, move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.change_job(id, |current| current.is_visible = true);
                }
            })
        });
        Some(job)
    }

    pub fn has_job(&self) -> bool {
        self.files.jobs.current.borrow().is_some()
    }

    pub fn cancel_job(&self) {
        if let Some(current) = &mut *self.files.jobs.current.borrow_mut() {
            current.cancel.cancel();
            "Stopping…".clone_into(&mut current.title);
        }
        self.job_changed();
    }

    /// Asks before an exit cuts off a download, a move or something like it.
    pub async fn ask_about_job(self: &Rc<Self>) -> bool {
        if !self.has_job() {
            return true;
        }
        let dialog = Dialog::new(
            "Exit before this is finished?",
            "The app is still working on files in the bucket. What is done stays done, and the rest is \
             left as it is.",
        )
        .buttons(&[
            ("Go back", ButtonKind::Primary),
            ("Exit", ButtonKind::Danger),
        ]);
        self.ask(dialog).await.map(|reply| reply.button) == Some(1)
    }

    /// Stops the work and waits for its end.
    pub async fn stop_job(self: &Rc<Self>) -> bool {
        if !self.has_job() {
            return true;
        }
        self.cancel_job();
        let start = Instant::now();
        while self.has_job() && start.elapsed() < self.stop_timeout.get() {
            wait(Duration::from_millis(50)).await;
        }
        if self.has_job() {
            self.log.error("App.Exit", "A file operation did not stop.");
            self.show_error("The app is still working on files. Try to exit again in a moment.");
        }
        !self.has_job()
    }

    fn change_job(&self, id: u64, change: impl FnOnce(&mut Current)) {
        if let Some(current) = &mut *self.files.jobs.current.borrow_mut()
            && current.id == id
        {
            change(current);
        }
        self.job_changed();
    }

    fn job_changed(&self) {
        if let Some(window) = self.window() {
            self.push_job(&window);
        }
    }

    pub fn push_job(&self, window: &MainWindow) {
        let page = window.global::<Files>();
        let current = self.files.jobs.current.borrow();
        page.set_has_job(current.as_ref().is_some_and(|current| current.is_visible));
        if let Some(current) = &*current {
            let (detail, numbers, fraction) = describe(&current.progress);
            page.set_job_title(current.title.as_str().into());
            page.set_job_detail(detail.into());
            page.set_job_numbers(numbers.into());
            page.set_job_fraction(fraction);
            page.set_job_stopping(current.cancel.is_cancelled());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_described_by_what_is_known() {
        let progress = |done, total, bytes, total_bytes| Progress {
            done,
            total,
            bytes,
            total_bytes,
            current: "a/b".to_owned(),
        };
        let (detail, numbers, fraction) = describe(&progress(1200, 0, 0, 0));
        assert_eq!(
            (detail.as_str(), numbers.as_str()),
            ("1200 objects found", "")
        );
        assert!(fraction < 0.0);
        let (detail, numbers, fraction) = describe(&progress(1, 4, 0, 4096));
        assert_eq!((detail.as_str(), numbers.as_str()), ("a/b", "1 / 4"));
        assert_eq!(fraction, 0.25);
        let (_, numbers, fraction) = describe(&progress(0, 1, 1024, 4096));
        assert_eq!((numbers.as_str(), fraction), ("1.00 KB / 4.00 KB", 0.25));
    }
}
