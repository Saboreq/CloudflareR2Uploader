//! The Upload page.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel};
use tokio::{runtime::Runtime, sync::oneshot};
use uploader_core::{
    activity::{Action, History, Outcome, Record},
    format,
    logging::Log,
    object_key,
    paths::AppPaths,
    settings::{OverwriteBehavior, Settings},
    text,
    upload_state::UploadStateStore,
};
use uploader_platform::{clipboard, dialogs as native, locale};
use uploader_r2::{
    queue::{Item, ItemId, Queue, Scan, Status, Totals},
    upload::{Ask, Conflict, Decision},
};

use crate::{
    ButtonKind, MainWindow, Page, RowState, Upload, UploadRow,
    app::{App, guarded, on_ui},
    dialogs::Dialog,
};

/// Progress is drawn at most this often.
const REFRESH: Duration = Duration::from_millis(100);

/// Where the files go. Edits on the page last until the app ends or the settings change.
struct Destination {
    prefix: String,
    /// Replaces the file name if there is only one file.
    name: String,
    overwrite: OverwriteBehavior,
    keep_folders: bool,
}

impl From<&Settings> for Destination {
    fn from(settings: &Settings) -> Self {
        Self {
            prefix: settings.key_prefix.clone(),
            name: String::new(),
            overwrite: settings.overwrite_behavior(),
            keep_folders: settings.preserve_folder_structure,
        }
    }
}

pub struct State {
    pub queue: Queue,
    pub states: Arc<UploadStateStore>,
    rows: Rc<VecModel<UploadRow>>,
    destination: RefCell<Destination>,
    is_editing: Cell<bool>,
    was_running: Cell<bool>,
    /// An answer that was given for all files of the current run.
    answer_for_all: Rc<Cell<Option<Decision>>>,
}

impl State {
    pub fn new(
        runtime: &Runtime,
        paths: &AppPaths,
        log: &Arc<Log>,
        history: &Arc<History>,
        settings: &Settings,
    ) -> Self {
        let states = Arc::new(UploadStateStore::new(paths.upload_state_dir()));
        // The queue may report hundreds of changes per second. Only the first one of each interval has to
        // wake the user interface.
        let is_scheduled = Arc::new(AtomicBool::new(false));
        let on_change = move || {
            if !is_scheduled.swap(true, Ordering::AcqRel) {
                let is_scheduled = is_scheduled.clone();
                on_ui(move |_| {
                    Timer::single_shot(REFRESH, move || {
                        is_scheduled.store(false, Ordering::Release);
                        on_ui(|app| app.refresh_queue());
                    });
                });
            }
        };
        let (history, history_log) = (history.clone(), log.clone());
        let on_finished = move |item: Item| {
            crate::notifications::count(&item);
            let record = history.record(record(&item), &history_log);
            on_ui(move |app| app.activity_recorded(&record));
        };
        Self {
            queue: Queue::new(
                runtime.handle().clone(),
                states.clone(),
                log.clone(),
                on_change,
                on_finished,
            ),
            states,
            rows: Default::default(),
            destination: RefCell::new(settings.into()),
            is_editing: Cell::new(false),
            was_running: Cell::new(false),
            answer_for_all: Default::default(),
        }
    }
}

fn record(item: &Item) -> Record {
    let outcome = match item.status {
        Status::Completed => Outcome::Success,
        Status::Failed => Outcome::Failed,
        Status::Skipped => Outcome::Skipped,
        _ => Outcome::Cancelled,
    };
    let is_failed = outcome == Outcome::Failed;
    let mut record = Record::new(Action::Upload, outcome, item.key.clone());
    record.bucket = item.bucket.clone();
    record.profile_id = item.profile.clone();
    record.size = (outcome == Outcome::Success).then_some(item.file.size);
    record.duration_ms = item.elapsed.as_millis().try_into().ok();
    if is_failed {
        record.error_code = item.error_code.clone();
        record.error_message = item.error.clone();
    }
    record
}

/// Splits a name so that only its first part has to be shortened. Names with text that is written from
/// right to left, or that is joined at the split, stay whole.
pub fn split_name(name: &str) -> (&str, &str) {
    let extension = text::extension(name);
    if extension.is_empty()
        || extension.len() > 12
        || extension.len() == name.len()
        || name.chars().any(is_right_to_left)
    {
        return (name, "");
    }
    let mut split = name.len() - extension.len();
    // Shows a few characters before the extension too, where versions and numbers often are.
    let before = name[..split].bytes().rev();
    let ascii = before.take_while(u8::is_ascii_graphic).count();
    if ascii > 5 && split > 12 {
        split -= 4;
    }
    name.split_at(split)
}

/// The two parts of a name for display. A mark at the start keeps the extension on the right, as in File
/// Explorer, even if the name begins with Arabic or Hebrew text.
pub fn shown_name(name: &str) -> (SharedString, SharedString) {
    let (stem, tail) = split_name(name);
    if stem.chars().any(is_right_to_left) {
        (format!("\u{200E}{stem}").into(), tail.into())
    } else {
        (stem.into(), tail.into())
    }
}

/// Leaves out the end of `stem`, so that about `fraction` of the whole name remains.
pub fn shorten(stem: &str, tail: &str, fraction: f32) -> String {
    let (stem_length, tail_length) = (stem.chars().count(), tail.chars().count());
    // Letters are not equally wide, so there is some room for error. What is still too long is cut by the
    // text element.
    let fits = ((stem_length + tail_length) as f32 * fraction * 0.98) as usize;
    let kept = fits.saturating_sub(tail_length + 1).min(stem_length);
    if fraction >= 1.0 || kept == stem_length || kept == 0 {
        return format!("{stem}{tail}");
    }
    let mut start: String = stem.chars().take(kept).collect();
    start.truncate(start.trim_end().len());
    format!("{start}…{tail}")
}

fn is_right_to_left(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8FF | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069
        | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

fn count(number: usize, one: &str, many: &str) -> String {
    if number == 1 {
        format!("1 {one}")
    } else {
        format!("{number} {many}")
    }
}

/// What the rows need to know about the queue.
#[derive(Default)]
struct Run {
    is_running: bool,
    is_paused: bool,
    /// The bucket files are being uploaded to.
    profile: Option<String>,
}

impl Run {
    fn of(queue: &Queue) -> Self {
        let profile = queue.running_profile();
        Self {
            is_running: profile.is_some(),
            is_paused: profile.is_some() && queue.is_paused(),
            profile,
        }
    }
}

fn row(item: &Item, run: &Run) -> UploadRow {
    let status = item.status;
    let is_waiting = run.profile.as_ref().is_some_and(|id| *id != item.profile);
    let is_moving = matches!(
        status,
        Status::Uploading | Status::Verifying | Status::Paused
    );
    let detail = match status {
        Status::Failed => item.error.clone(),
        Status::Queued if is_waiting => {
            format!("for {}, starts with the next upload", item.bucket)
        }
        Status::Uploading | Status::Paused if item.parts > 1 && item.detail.is_empty() => {
            let part = (item.parts_done + 1).min(item.parts);
            let mut text = format!("part {part}/{}", item.parts);
            if item.retries > 0 {
                text += &format!(", {}", count(item.retries as usize, "retry", "retries"));
            }
            text
        }
        _ if item.detail.is_empty() && status != Status::Completed => {
            // Shows where the file goes, if that is more than its name.
            let is_plain = item.key == item.file_name();
            if is_plain {
                String::new()
            } else {
                item.key.clone()
            }
        }
        _ => item.detail.clone(),
    };
    let is_sending = status == Status::Uploading;
    // Also while the parts that are being sent finish, so that the button does not turn into its opposite.
    let is_in_run = run.is_running
        && matches!(
            status,
            Status::Preparing | Status::Uploading | Status::Paused
        );
    let remaining = item.file.size.saturating_sub(item.done);
    let (stem, tail) = shown_name(item.file_name());
    UploadRow {
        id: item.id as i32,
        stem,
        tail,
        key: item.key.as_str().into(),
        state: match status {
            Status::Queued => RowState::Queued,
            Status::Preparing | Status::Uploading | Status::Verifying => RowState::Active,
            Status::Paused => RowState::Paused,
            Status::Completed => RowState::Done,
            Status::Failed => RowState::Failed,
            Status::Cancelled | Status::Skipped => RowState::Idle,
        },
        status: match status {
            Status::Queued => "Queued",
            Status::Preparing => "Preparing",
            Status::Uploading => "Uploading",
            Status::Paused => "Paused",
            Status::Verifying => "Verifying",
            Status::Completed => "Completed",
            Status::Failed => "Failed",
            Status::Cancelled => "Cancelled",
            Status::Skipped => "Skipped",
        }
        .into(),
        detail: detail.into(),
        amount: if is_moving {
            format::progress(item.done, item.file.size)
        } else {
            format::size(item.file.size)
        }
        .into(),
        speed: if is_sending && item.bytes_per_second > 0.0 {
            format::speed(item.bytes_per_second).into()
        } else {
            Default::default()
        },
        left: if is_sending && item.bytes_per_second > 0.0 {
            format::time_left(remaining, item.bytes_per_second).into()
        } else {
            Default::default()
        },
        fraction: item.fraction() as f32,
        can_pause: is_in_run && !run.is_paused,
        can_resume: is_in_run && run.is_paused,
        can_cancel: status.is_active(),
        can_retry: matches!(status, Status::Failed | Status::Cancelled | Status::Skipped),
        can_remove: status == Status::Queued || status.is_finished(),
        can_copy: status == Status::Completed && item.public_url.is_some(),
        has_error: status == Status::Failed,
    }
}

/// One line for the tray.
fn summary(totals: &Totals, is_running: bool, is_paused: bool) -> String {
    let left = totals.queued + totals.active;
    match (is_running, is_paused) {
        (false, _) => "No uploads are running".to_owned(),
        (true, true) => format!("Paused, {} left", count(left, "file", "files")),
        (true, false) => format!(
            "Uploading, {}%, {} left",
            format::percent(totals.fraction()),
            count(left, "file", "files")
        ),
    }
}

/// The text next to "To:". A file that is alone in the list is named with its own bucket, because it may
/// have gone to another one than `bucket`, the active one.
fn destination_text(bucket: &str, destination: &Destination, only: Option<&Item>) -> String {
    let (bucket, key) = match only {
        Some(item) => (item.bucket.as_str(), item.key.clone()),
        None => (bucket, object_key::normalize_prefix(&destination.prefix)),
    };
    if bucket.is_empty() {
        "no bucket yet".to_owned()
    } else {
        format!("{bucket}/{key}")
    }
}

impl App {
    pub fn connect_upload(self: &Rc<Self>, window: &MainWindow) {
        let page = window.global::<Upload>();
        page.set_rows(ModelRc::from(self.upload.rows.clone()));
        page.set_editing(self.upload.is_editing.get());

        // Every callback needs its own weak reference.
        macro_rules! on {
            ($setter:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {
                let weak = Rc::downgrade(self);
                page.$setter(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        guarded(|| {
                            $body;
                        });
                    }
                });
            };
        }
        on!(on_add_files, |app| app.browse(false));
        on!(on_add_folder, |app| app.browse(true));
        on!(on_upload_all, |app| app.start_uploads());
        on!(on_pause_or_resume, |app| app.pause_or_resume());
        on!(on_cancel_all, |app| app.cancel_uploads());
        on!(on_retry_failed, |app| {
            if app.upload.queue.retry_failed() > 0 {
                app.start_uploads();
            }
        });
        on!(on_clear_completed, |app| app.upload.queue.clear_completed());
        on!(on_cancel, |app, id| app.cancel_upload(id as ItemId));
        on!(on_retry, |app, id| {
            let item = app.upload.queue.item(id as ItemId);
            if let Some(item) = item
                && app.upload.queue.retry(&[item.id]) > 0
            {
                app.start_uploads_for(&item.profile);
            }
        });
        on!(on_remove, |app, id| app
            .upload
            .queue
            .remove(id as ItemId, true));
        on!(on_copy_link, |app, id| {
            let item = app.upload.queue.item(id as ItemId);
            if let Some(url) = item.and_then(|item| item.public_url) {
                app.copy_text(&url, "Link copied");
            }
        });
        on!(on_show_error, |app, id| app.show_upload_error(id as ItemId));
        on!(on_set_prefix, |app, text| app
            .change_destination(|to| to.prefix = text.into()));
        on!(on_choose_folder, |app| app.show_folders());
        on!(on_set_object_name, |app, text| app
            .change_destination(|to| to.name = text.into()));
        on!(on_set_overwrite, |app, index| app.change_destination(
            |to| to.overwrite = OverwriteBehavior::from_stored(index).unwrap_or_default()
        ));
        on!(on_set_keep_folders, |app, keep| app
            .change_destination(|to| to.keep_folders = keep));
        on!(on_editing_changed, |app, editing| app
            .upload
            .is_editing
            .set(editing));

        self.push_destination(window);
        self.push_totals(window);
    }

    /// The saved settings with the changes made on this page.
    fn upload_settings(&self) -> Settings {
        self.with_destination(self.settings())
    }

    fn with_destination(&self, mut settings: Settings) -> Settings {
        let destination = self.upload.destination.borrow();
        settings.key_prefix = object_key::normalize_prefix(&destination.prefix);
        settings.overwrite_behavior = destination.overwrite.stored();
        settings.preserve_folder_structure = destination.keep_folders;
        settings
    }

    fn change_destination(&self, change: impl FnOnce(&mut Destination)) {
        change(&mut self.upload.destination.borrow_mut());
        self.apply_destination();
    }

    /// The folder files go to now.
    pub fn destination_prefix(&self) -> String {
        self.upload_settings().key_prefix
    }

    pub fn set_destination_prefix(&self, prefix: String) {
        self.change_destination(|to| to.prefix = prefix);
    }

    /// Takes the destination from the settings again.
    pub fn reset_destination(&self) {
        *self.upload.destination.borrow_mut() = (&self.settings()).into();
        self.apply_destination();
    }

    /// Shows the destination, and applies it to files that have not started.
    pub fn apply_destination(&self) {
        let settings = self.upload_settings();
        let name = self.upload.destination.borrow().name.clone();
        let name = Some(name.trim()).filter(|name| !name.is_empty());
        self.upload.queue.set_destination(&settings, name);
        if let Some(window) = self.window() {
            self.push_destination(&window);
        }
    }

    fn push_destination(&self, window: &MainWindow) {
        let page = window.global::<Upload>();
        let settings = self.settings();
        let destination = self.upload.destination.borrow();
        let rows = &self.upload.rows;
        let only = rows.row_data(0).filter(|_| rows.row_count() == 1);
        let only = only.and_then(|row| self.upload.queue.item(row.id as ItemId));
        let bucket = &settings.active_profile().bucket_name;
        page.set_destination(destination_text(bucket, &destination, only.as_ref()).into());
        page.set_prefix(destination.prefix.as_str().into());
        page.set_object_name(destination.name.as_str().into());
        page.set_single_file(
            only.is_some_and(|item| item.status == Status::Queued && !item.is_retry),
        );
        page.set_overwrite(destination.overwrite.stored());
        page.set_keep_folders(destination.keep_folders);
    }

    // The queue

    pub fn browse(self: &Rc<Self>, folder: bool) {
        let app = self.clone();
        let owner = self.window_handle();
        self.spawn(async move {
            let paths = app
                .run_blocking(move || {
                    if folder {
                        Vec::from_iter(native::pick_folder(owner, "Choose a folder to upload"))
                    } else {
                        native::pick_files(owner, "Choose files to upload")
                    }
                })
                .await;
            app.add_paths(paths);
        });
    }

    /// Adds files, and everything inside folders.
    pub fn add_paths(self: &Rc<Self>, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let app = self.clone();
        self.spawn(async move {
            let scan = app.run_blocking(move || Scan::of(&paths)).await;
            let unreadable = scan.unreadable.len();
            let is_empty = scan.files.is_empty();
            let added = app.upload.queue.add(scan, &app.upload_settings());
            app.apply_destination();
            // On this page, the new rows say enough.
            if added.added > 0 && app.page() != Page::Upload {
                let files = count(added.added, "file", "files");
                app.show_success(format!("{files} added to the queue"));
            } else if added.added > 0 {
            } else if added.duplicates > 0 {
                app.show_info("Already in the queue");
            } else if is_empty && unreadable == 0 {
                app.show_error("There are no files in this folder");
            }
            if unreadable > 0 {
                let items = count(unreadable, "item", "items");
                app.show_error(format!(
                    "{items} could not be read and will not be uploaded"
                ));
            }
        });
    }

    pub fn start_uploads(self: &Rc<Self>) {
        self.start_uploads_for(&self.settings().active_bucket_profile_id);
    }

    /// Uploads what waits for the preferred profile, or else for another one. Only files that are tried
    /// again can wait for a bucket that is not the active one.
    fn start_uploads_for(self: &Rc<Self>, preferred: &str) {
        let queue = &self.upload.queue;
        if queue.is_running() {
            // New files join the current run.
            return;
        }
        self.apply_destination();
        let mut settings = self.settings();
        let profile = queue.next_profile(preferred);
        if let Some(id) = profile
            && !settings.select_profile(&id)
        {
            self.show_error(
                "The bucket a file was meant for is not in the settings any more. Remove the file from \
                 the list and add it again.",
            );
            return;
        }
        let connection = match self.connection_with(&settings) {
            Ok(connection) => connection,
            Err(error) => {
                self.show_error(error.explain().to_string());
                return;
            }
        };
        self.upload.answer_for_all.set(None);
        let settings = self.with_destination(settings);
        let ask: Ask = Arc::new(|conflict| {
            let (sender, answer) = oneshot::channel();
            on_ui(move |app| {
                let asking = app.clone();
                app.spawn(async move { asking.ask_about_conflict(conflict, sender).await });
            });
            // Without a user interface nothing may be overwritten.
            Box::pin(async move { answer.await.unwrap_or(Decision::Skip) })
        });
        queue.start(connection, &settings, ask);
    }

    async fn ask_about_conflict(
        self: &Rc<Self>,
        conflict: Conflict,
        mut answer: oneshot::Sender<Decision>,
    ) {
        if let Some(decision) = self.upload.answer_for_all.get() {
            let _ = answer.send(decision);
            return;
        }
        let modified = conflict
            .existing_modified
            .map_or_else(String::new, |time| format!(", {}", locale::date_time(time)));
        let message = format!(
            "In the bucket: {}{modified}\nYour file: {}, {}",
            format::size(conflict.existing_size),
            format::size(conflict.file.size),
            locale::date_time(conflict.file.modified),
        );
        let dialog = Dialog::new("This object already exists", message)
            .subject(conflict.key)
            .option("Do the same for all other files in this upload")
            .buttons(&[
                ("Keep both", ButtonKind::Primary),
                ("Skip", ButtonKind::Normal),
                ("Overwrite", ButtonKind::Danger),
                ("Cancel all uploads", ButtonKind::Normal),
            ]);
        // The upload may be cancelled while the question is open.
        let reply = self.ask_until(dialog, answer.closed()).await;
        let decision = match reply.as_ref().map(|reply| reply.button) {
            Some(0) => Decision::Rename,
            Some(1) => Decision::Skip,
            Some(2) => Decision::Overwrite,
            _ => Decision::CancelAll,
        };
        if reply.is_some_and(|reply| reply.option) {
            self.upload.answer_for_all.set(Some(decision));
        }
        let _ = answer.send(decision);
    }

    pub fn pause_or_resume(&self) {
        let queue = &self.upload.queue;
        if queue.is_paused() {
            queue.resume();
        } else {
            queue.pause();
        }
    }

    fn cancel_uploads(self: &Rc<Self>) {
        let app = self.clone();
        self.spawn(async move {
            if let Some(keep_parts) = app.ask_keep_parts().await {
                app.upload.queue.stop(keep_parts);
            }
        });
    }

    fn cancel_upload(self: &Rc<Self>, id: ItemId) {
        let app = self.clone();
        self.spawn(async move {
            let item = app.upload.queue.item(id);
            let has_parts = item.is_some_and(|item| item.parts > 1);
            let keep_parts = if has_parts {
                app.ask_about_parts("Cancel this upload?", 1).await
            } else {
                Some(true)
            };
            if let Some(keep_parts) = keep_parts {
                app.upload.queue.cancel(id, keep_parts);
            }
        });
    }

    /// Asks only if a large file is being uploaded. Nothing means that the user changed their mind.
    pub async fn ask_keep_parts(self: &Rc<Self>) -> Option<bool> {
        let large = self.large_uploads();
        if large == 0 {
            return Some(true);
        }
        self.ask_about_parts("Cancel the uploads?", large).await
    }

    /// Exiting always asks while files are uploaded, because the queue is not kept.
    pub async fn ask_before_exit(self: &Rc<Self>) -> Option<bool> {
        if self.large_uploads() > 0 {
            return self.ask_keep_parts().await;
        }
        let dialog = Dialog::new(
            "Exit while files are being uploaded?",
            "The files that are not finished will not be uploaded.",
        )
        .buttons(&[
            ("Go back", ButtonKind::Primary),
            ("Exit", ButtonKind::Danger),
        ]);
        (self.ask(dialog).await?.button == 1).then_some(true)
    }

    /// How many large files are partly uploaded.
    fn large_uploads(&self) -> usize {
        let rows = self.upload.rows.iter();
        let items = rows.filter_map(|row| self.upload.queue.item(row.id as ItemId));
        items
            .filter(|item| item.status.is_active() && item.parts > 1)
            .count()
    }

    async fn ask_about_parts(self: &Rc<Self>, title: &str, files: usize) -> Option<bool> {
        let message = format!(
            "{} partly uploaded. Keep the finished parts to continue where it stopped the next time \
             you add the same file, or remove them from the bucket now.",
            count(files, "large file is", "large files are")
        );
        let dialog = Dialog::new(title, message).buttons(&[
            ("Keep parts", ButtonKind::Primary),
            ("Discard parts", ButtonKind::Danger),
            ("Go back", ButtonKind::Normal),
        ]);
        match self.ask(dialog).await?.button {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }

    fn show_upload_error(self: &Rc<Self>, id: ItemId) {
        let Some(item) = self.upload.queue.item(id) else {
            return;
        };
        let mut dialog = Dialog::message("The upload failed", item.error).subject(item.key);
        dialog.data.is_error = true;
        dialog.data.details = item.technical.into();
        let app = self.clone();
        self.spawn(async move {
            app.ask(dialog).await;
        });
    }

    pub fn copy_text(self: &Rc<Self>, text: &str, message: &str) {
        if clipboard::set_text(text) {
            self.show_success(message);
        } else {
            self.show_error("The clipboard is used by another program. Try again.");
        }
    }

    // Drawing

    pub fn upload_summary(&self) -> String {
        let queue = &self.upload.queue;
        summary(&queue.totals(), queue.is_running(), queue.is_paused())
    }

    /// Draws what changed since the last call.
    fn refresh_queue(self: &Rc<Self>) {
        let queue = &self.upload.queue;
        let rows = &self.upload.rows;
        let run = Run::of(queue);
        let was_running = self.upload.was_running.replace(run.is_running);
        if was_running && !run.is_running {
            // Files that were added for another bucket go where the page says from now on.
            self.apply_destination();
            if queue.has_waiting_retries() {
                // They were tried again during the run, for another bucket.
                self.start_uploads();
            }
        }
        let changes = queue.take_changes();
        let is_reordered = changes.order.is_some();
        if let Some(order) = changes.order {
            let items = order.iter().filter_map(|id| queue.item(*id));
            rows.set_vec(items.map(|item| row(&item, &run)).collect::<Vec<_>>());
        } else {
            // Files are uploaded one after another, so there are only a few changes.
            for item in &changes.items {
                let new = row(item, &run);
                if let Some(index) = rows.iter().position(|row| row.id == new.id)
                    && rows.row_data(index).as_ref() != Some(&new)
                {
                    rows.set_row_data(index, new);
                }
            }
        }
        if let Some(window) = self.window() {
            self.push_totals(&window);
            if is_reordered || rows.row_count() == 1 {
                self.push_destination(&window);
            }
        }
        self.refresh_tray();
    }

    fn push_totals(&self, window: &MainWindow) {
        let page = window.global::<Upload>();
        let queue = &self.upload.queue;
        let totals = queue.totals();
        let is_running = queue.is_running();
        page.set_count(self.upload.rows.row_count() as i32);
        page.set_running(is_running);
        page.set_paused(is_running && queue.is_paused());
        page.set_can_upload(!is_running && totals.queued > 0);
        page.set_can_retry(totals.failed + totals.cancelled > 0);
        page.set_can_clear(totals.completed + totals.skipped > 0);
        page.set_fraction(totals.fraction() as f32);
        page.set_percent(format!("{}%", format::percent(totals.fraction())).into());
        page.set_amount(format::progress(totals.done, totals.total).into());
        let is_moving = is_running && !queue.is_paused() && totals.bytes_per_second > 0.0;
        let when_moving = |text: String| if is_moving { text } else { String::new() };
        page.set_speed(when_moving(format::speed(totals.bytes_per_second)).into());
        let left = format::time_left(totals.remaining(), totals.bytes_per_second);
        page.set_left(when_moving(format!("{left} left")).into());
        // Counts of zero are left out.
        let number = |number: usize, word: &str| match number {
            0 => String::new(),
            _ => format!("{number} {word}"),
        };
        page.set_done(number(totals.completed, "done").into());
        page.set_failed(number(totals.failed, "failed").into());
        page.set_active(number(totals.active, "active").into());
        page.set_waiting(number(totals.queued, "queued").into());
        page.set_skipped(number(totals.skipped, "skipped").into());
        page.set_cancelled(number(totals.cancelled, "cancelled").into());
    }
}

#[cfg(test)]
mod tests {
    use uploader_core::time;
    use uploader_r2::upload::LocalFile;

    use super::*;

    fn item(status: Status) -> Item {
        Item {
            id: 7,
            file: LocalFile {
                path: "C:/files/app-1.7.5-win-x64.zip".into(),
                size: 100 << 20,
                modified: time::now(),
            },
            relative: "app-1.7.5-win-x64.zip".to_owned(),
            key: "builds/app-1.7.5-win-x64.zip".to_owned(),
            status,
            detail: String::new(),
            done: 25 << 20,
            bytes_per_second: 0.0,
            parts_done: 3,
            parts: 13,
            retries: 0,
            error: String::new(),
            error_code: String::new(),
            technical: String::new(),
            public_url: None,
            bucket: "bucket".to_owned(),
            profile: "profile".to_owned(),
            is_retry: false,
            elapsed: Duration::from_secs(3),
        }
    }

    #[test]
    fn names_keep_their_end() {
        assert_eq!(
            split_name("app-1.7.5-win-x64.zip"),
            ("app-1.7.5-win", "-x64.zip")
        );
        assert_eq!(split_name("a.txt"), ("a", ".txt"));
        assert_eq!(split_name("报告最终版.txt"), ("报告最终版", ".txt"));
        assert_eq!(split_name("README"), ("README", ""));
        assert_eq!(split_name(".gitignore"), (".gitignore", ""));
        assert_eq!(split_name("تقرير.txt"), ("تقرير.txt", ""));
        assert_eq!(
            split_name("x.a very long ending"),
            ("x.a very long ending", "")
        );
        assert_eq!(split_name(""), ("", ""));
    }

    #[test]
    fn long_names_lose_their_middle() {
        let (stem, tail) = ("a very long name of a file, version", " 1.7.tar.gz");
        let short = shorten(stem, tail, 0.6);
        assert_eq!(short, "a very long nam… 1.7.tar.gz");
        assert_eq!(shorten(stem, tail, 1.0), format!("{stem}{tail}"));
        // Too narrow even for the end: the text element cuts the name.
        assert_eq!(shorten(stem, tail, 0.1), format!("{stem}{tail}"));
        assert_eq!(shorten("报告报告报告", ".txt", 0.8), "报告….txt");
    }

    #[test]
    fn a_row_offers_only_what_is_possible() {
        let buttons = |status, is_running, is_paused| {
            let run = Run {
                is_running,
                is_paused,
                profile: None,
            };
            let row = row(&item(status), &run);
            let all = [
                (row.can_pause, "pause"),
                (row.can_resume, "resume"),
                (row.can_cancel, "cancel"),
                (row.can_retry, "retry"),
                (row.can_remove, "remove"),
                (row.has_error, "error"),
            ];
            let shown = all.iter().filter(|(shown, _)| *shown);
            shown.map(|(_, name)| *name).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(buttons(Status::Queued, false, false), "remove");
        assert_eq!(buttons(Status::Queued, true, false), "remove");
        assert_eq!(buttons(Status::Uploading, true, false), "pause cancel");
        assert_eq!(buttons(Status::Paused, true, true), "resume cancel");
        // The queue is paused, but this file still finishes.
        assert_eq!(buttons(Status::Uploading, true, true), "resume cancel");
        assert_eq!(buttons(Status::Verifying, true, false), "cancel");
        assert_eq!(buttons(Status::Completed, false, false), "remove");
        assert_eq!(buttons(Status::Failed, false, false), "retry remove error");
        assert_eq!(buttons(Status::Skipped, false, false), "retry remove");
    }

    #[test]
    fn a_row_describes_its_progress() {
        let mut item = item(Status::Uploading);
        item.bytes_per_second = 5.0 * 1024.0 * 1024.0;
        item.retries = 2;
        let shown = row(&item, &Run::default());
        assert_eq!(shown.detail, "part 4/13, 2 retries");
        assert_eq!(shown.left, "0:15");
        assert!((shown.fraction - 0.25).abs() < 0.001);

        item.status = Status::Failed;
        item.error = "The bucket was not found.".to_owned();
        let shown = row(&item, &Run::default());
        assert_eq!(
            (shown.detail.as_str(), shown.speed.as_str()),
            (item.error.as_str(), "")
        );

        item.status = Status::Queued;
        assert_eq!(row(&item, &Run::default()).detail, item.key);
        item.key = "app-1.7.5-win-x64.zip".to_owned();
        assert_eq!(row(&item, &Run::default()).detail, "");
    }

    #[test]
    fn files_for_another_bucket_say_so() {
        let run = |profile: &str| Run {
            is_running: true,
            is_paused: false,
            profile: Some(profile.to_owned()),
        };
        let item = item(Status::Queued);
        assert_eq!(row(&item, &run("profile")).detail, item.key);
        let waiting = row(&item, &run("other"));
        assert_eq!(waiting.detail, "for bucket, starts with the next upload");
    }

    #[test]
    fn only_successful_uploads_count_as_transferred() {
        let mut item = item(Status::Completed);
        let entry = record(&item);
        assert_eq!(
            (entry.outcome, entry.size),
            (Outcome::Success, Some(100 << 20))
        );
        assert_eq!(
            (entry.target.as_str(), entry.bucket.as_str()),
            (item.key.as_str(), "bucket")
        );
        item.status = Status::Failed;
        item.error_code = "SlowDown".to_owned();
        let entry = record(&item);
        assert_eq!((entry.outcome, entry.size), (Outcome::Failed, None));
        assert_eq!(entry.error_code, "SlowDown");
        item.status = Status::Cancelled;
        assert_eq!(record(&item).outcome, Outcome::Cancelled);
    }

    #[test]
    fn the_destination_names_the_bucket_and_the_key() {
        let mut to = Destination::from(&Settings::default());
        assert_eq!(destination_text("", &to, None), "no bucket yet");
        assert_eq!(destination_text("b", &to, None), "b/");
        to.prefix = "/x/y".to_owned();
        assert_eq!(destination_text("b", &to, None), "b/x/y/");
        // The key and the bucket of the file belong together.
        let only = item(Status::Completed);
        assert_eq!(
            destination_text("b", &to, Some(&only)),
            "bucket/builds/app-1.7.5-win-x64.zip"
        );
    }
}
