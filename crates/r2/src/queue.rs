//! The upload queue: which files wait, what each one is doing, and pause, cancel and retry.
//!
//! The user interface reads changes with `take_changes`. It is told that there are some through one
//! callback, so it decides itself how often it looks.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use uploader_core::{
    logging::Log,
    object_key, paths,
    settings::{OverwriteBehavior, Settings},
    text, time,
    upload_state::UploadStateStore,
};

use crate::{
    client::Connection,
    error::Error,
    upload::{Ask, Control, Event, LocalFile, Options, Outcome, Report, Uploader},
};

pub type ItemId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Queued,
    Preparing,
    Uploading,
    Paused,
    Verifying,
    Completed,
    Failed,
    Cancelled,
    Skipped,
}

impl Status {
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Skipped
        )
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Uploading | Self::Paused | Self::Verifying
        )
    }
}

const BROKEN: &str =
    "Something went wrong in the app. The log has more about it. Try the upload again.";

/// Everything the user interface shows about one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: ItemId,
    pub file: LocalFile,
    /// The path below the added folder, with forward slashes, or the file name.
    pub relative: String,
    pub key: String,
    pub status: Status,
    /// A short addition to the status.
    pub detail: String,
    pub done: u64,
    pub bytes_per_second: f64,
    pub parts_done: u32,
    pub parts: u32,
    pub retries: u32,
    /// Why it failed, for the user, and lines for a support report.
    pub error: String,
    pub error_code: String,
    pub technical: String,
    pub public_url: Option<String>,
    /// The bucket the file went to, or is going to, and its profile.
    pub bucket: String,
    pub profile: String,
    /// Tried again, so it goes where it was meant to go at first. New destination settings do not apply.
    pub is_retry: bool,
    pub elapsed: Duration,
}

impl Item {
    pub fn file_name(&self) -> &str {
        self.relative.rsplit('/').next().unwrap_or(&self.relative)
    }

    pub fn fraction(&self) -> f64 {
        match self.status {
            Status::Completed | Status::Skipped => 1.0,
            _ if self.file.size == 0 => 0.0,
            _ => (self.done as f64 / self.file.size as f64).min(1.0),
        }
    }
}

struct Entry {
    item: Item,
    /// Only while the file is being uploaded.
    cancel: Option<CancellationToken>,
    keep_parts: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub done: u64,
    pub total: u64,
    pub bytes_per_second: f64,
    pub elapsed: Duration,
    pub completed: usize,
    pub failed: usize,
    pub queued: usize,
    pub active: usize,
    pub skipped: usize,
    pub cancelled: usize,
}

impl Totals {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.done as f64 / self.total as f64).min(1.0)
        }
    }

    pub fn remaining(&self) -> u64 {
        self.total.saturating_sub(self.done)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub items: Vec<Item>,
    /// All ids in order, if files were added or removed.
    pub order: Option<Vec<ItemId>>,
}

/// Files found below the added paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub files: Vec<(LocalFile, String)>,
    /// Files and folders that could not be read.
    pub unreadable: Vec<PathBuf>,
}

impl Scan {
    /// Looks into folders, so it may take a while. Files of an added folder keep its name in their path.
    pub fn of(paths: &[PathBuf]) -> Self {
        let mut scan = Self::default();
        for path in paths {
            if path.is_dir() {
                let (files, unreadable) = paths::files_below(path);
                scan.unreadable.extend(unreadable);
                let base = path.parent().unwrap_or(path);
                for file in files {
                    let relative = paths::relative_path(base, &file);
                    scan.add(&file, relative);
                }
            } else {
                scan.add(path, paths::relative_path(Path::new(""), path));
            }
        }
        scan
    }

    fn add(&mut self, path: &Path, relative: String) {
        match LocalFile::read(path) {
            Ok(file) => self.files.push((file, relative)),
            Err(_) => self.unreadable.push(path.to_owned()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Added {
    pub added: usize,
    pub duplicates: usize,
}

struct Run {
    /// Tells runs apart, so that the end of one never affects the next.
    number: u64,
    cancel: CancellationToken,
    stopping: bool,
    /// A run uploads only files for this profile. Others wait for a run of their own.
    profile: String,
    /// May change during a run, and then applies to the files that follow.
    overwrite: OverwriteBehavior,
}

struct State {
    entries: Vec<Entry>,
    /// Removed from the list, but their upload has not ended yet.
    leaving: Vec<Entry>,
    runs: u64,
    next_id: ItemId,
    changed: BTreeSet<ItemId>,
    order_changed: bool,
    run: Option<Run>,
    run_time: Duration,
    run_started: Option<Instant>,
}

struct Inner {
    state: Mutex<State>,
    paused: watch::Sender<bool>,
    running: watch::Sender<bool>,
    states: Arc<UploadStateStore>,
    log: Arc<Log>,
    runtime: Handle,
    on_change: Box<dyn Fn() + Send + Sync>,
    on_finished: Box<dyn Fn(Item) + Send + Sync>,
}

/// Cheap to clone. All clones are the same queue.
#[derive(Clone)]
pub struct Queue(Arc<Inner>);

impl Queue {
    /// `on_change` may be called often and from any thread. `on_finished` gets every file that reached a
    /// final status.
    pub fn new(
        runtime: Handle,
        states: Arc<UploadStateStore>,
        log: Arc<Log>,
        on_change: impl Fn() + Send + Sync + 'static,
        on_finished: impl Fn(Item) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                entries: Vec::new(),
                leaving: Vec::new(),
                runs: 0,
                next_id: 1,
                changed: BTreeSet::new(),
                order_changed: false,
                run: None,
                run_time: Duration::ZERO,
                run_started: None,
            }),
            paused: watch::Sender::new(false),
            running: watch::Sender::new(false),
            states,
            log,
            runtime,
            on_change: Box::new(on_change),
            on_finished: Box::new(on_finished),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes one file and tells the user interface.
    fn update(&self, id: ItemId, change: impl FnOnce(&mut Item)) {
        let mut state = self.lock();
        let State {
            entries, leaving, ..
        } = &mut *state;
        let mut all = entries.iter_mut().chain(leaving);
        if let Some(entry) = all.find(|entry| entry.item.id == id) {
            change(&mut entry.item);
            state.changed.insert(id);
        }
        drop(state);
        (self.0.on_change)();
    }

    /// Adds files that are not in the queue yet.
    pub fn add(&self, scan: Scan, settings: &Settings) -> Added {
        let mut result = Added::default();
        let mut state = self.lock();
        let mut known: std::collections::HashSet<String> = state
            .entries
            .iter()
            .map(|entry| text::upper_invariant(&entry.item.file.path.to_string_lossy()))
            .collect();
        for (file, relative) in scan.files {
            if !known.insert(text::upper_invariant(&file.path.to_string_lossy())) {
                result.duplicates += 1;
                continue;
            }
            let id = state.next_id;
            state.next_id += 1;
            let key = destination(&relative, settings);
            state.entries.push(Entry {
                item: Item {
                    id,
                    file,
                    relative,
                    key,
                    status: Status::Queued,
                    detail: String::new(),
                    done: 0,
                    bytes_per_second: 0.0,
                    parts_done: 0,
                    parts: 0,
                    retries: 0,
                    error: String::new(),
                    error_code: String::new(),
                    technical: String::new(),
                    public_url: None,
                    bucket: settings.active_profile().bucket_name.clone(),
                    profile: settings.active_profile().id.clone(),
                    is_retry: false,
                    elapsed: Duration::ZERO,
                },
                cancel: None,
                keep_parts: Arc::default(),
            });
            state.changed.insert(id);
            result.added += 1;
        }
        state.order_changed |= result.added > 0;
        drop(state);
        (self.0.on_change)();
        result
    }

    /// Applies new destination settings to files that were never started. `name` replaces the file name if
    /// there is only one file.
    pub fn set_destination(&self, settings: &Settings, name: Option<&str>) {
        let mut state = self.lock();
        let name = name
            .map(object_key::normalize)
            .filter(|name| !name.is_empty() && state.entries.len() == 1);
        let State {
            entries,
            changed,
            run,
            ..
        } = &mut *state;
        let profile = settings.active_profile();
        if let Some(run) = run
            && run.profile == profile.id
        {
            run.overwrite = settings.overwrite_behavior();
        }
        for entry in entries {
            let item = &mut entry.item;
            // While uploads are running, another bucket must not take over files that were queued for the
            // first one.
            let is_elsewhere = run.is_some() && item.profile != profile.id;
            if item.status != Status::Queued {
                continue;
            }
            if item.is_retry {
                // Its profile stays, but the name of the bucket may have been corrected. A run that is
                // going on keeps the bucket it was started with.
                let is_running = run.as_ref().is_some_and(|run| run.profile == item.profile);
                if !is_running
                    && let Some(own) = settings.profile(&item.profile)
                    && own.bucket_name != item.bucket
                {
                    item.bucket = own.bucket_name.clone();
                    changed.insert(item.id);
                }
                continue;
            }
            if is_elsewhere {
                continue;
            }
            item.key = match &name {
                Some(name) => object_key::combine(&settings.key_prefix, name),
                None => destination(&item.relative, settings),
            };
            item.bucket = profile.bucket_name.clone();
            item.profile = profile.id.clone();
            changed.insert(item.id);
        }
        drop(state);
        (self.0.on_change)();
    }

    /// What changed since the last call.
    pub fn take_changes(&self) -> Changes {
        let mut state = self.lock();
        let changed = std::mem::take(&mut state.changed);
        let order_changed = std::mem::take(&mut state.order_changed);
        let items = state.entries.iter().map(|entry| &entry.item);
        Changes {
            order: order_changed.then(|| items.clone().map(|item| item.id).collect()),
            items: items
                .filter(|item| changed.contains(&item.id))
                .cloned()
                .collect(),
        }
    }

    pub fn item(&self, id: ItemId) -> Option<Item> {
        let state = self.lock();
        let entry = state.entries.iter().find(|entry| entry.item.id == id);
        entry.map(|entry| entry.item.clone())
    }

    pub fn totals(&self) -> Totals {
        let state = self.lock();
        let mut totals = Totals {
            elapsed: state.run_time + state.run_started.map_or(Duration::ZERO, |t| t.elapsed()),
            ..Totals::default()
        };
        for Entry { item, .. } in &state.entries {
            totals.total += item.file.size;
            totals.done += match item.status {
                Status::Completed | Status::Skipped => item.file.size,
                _ => item.done.min(item.file.size),
            };
            match item.status {
                Status::Completed => totals.completed += 1,
                Status::Failed => totals.failed += 1,
                Status::Skipped => totals.skipped += 1,
                Status::Cancelled => totals.cancelled += 1,
                Status::Queued => totals.queued += 1,
                _ => {
                    totals.active += 1;
                    // Not an average of the run, because that would include the time spent on questions.
                    totals.bytes_per_second += item.bytes_per_second;
                }
            }
        }
        if state.run.is_none() || self.is_paused() {
            totals.bytes_per_second = 0.0;
        }
        totals
    }

    pub fn is_running(&self) -> bool {
        self.lock().run.is_some()
    }

    /// The profile whose files are being uploaded.
    pub fn running_profile(&self) -> Option<String> {
        self.lock().run.as_ref().map(|run| run.profile.clone())
    }

    /// The profile the next run should be for: the preferred one if files wait for it, or else that of the
    /// first file that waits.
    pub fn next_profile(&self, preferred: &str) -> Option<String> {
        let state = self.lock();
        let items = state.entries.iter().map(|entry| &entry.item);
        let mut waiting = items.filter(|item| item.status == Status::Queued);
        let first = waiting.next()?;
        let is_wanted = first.profile == preferred || waiting.any(|item| item.profile == preferred);
        Some(if is_wanted {
            preferred.to_owned()
        } else {
            first.profile.clone()
        })
    }

    /// Whether files that were tried again still wait, for example for the end of a run for another bucket.
    pub fn has_waiting_retries(&self) -> bool {
        let state = self.lock();
        let mut items = state.entries.iter().map(|entry| &entry.item);
        items.any(|item| item.is_retry && item.status == Status::Queued)
    }

    pub fn is_paused(&self) -> bool {
        *self.0.paused.borrow()
    }

    /// Uploads everything that is queued, one file after another. Files added meanwhile are included.
    /// Returns false if a run is still going on.
    pub fn start(&self, connection: Connection, settings: &Settings, ask: Ask) -> bool {
        let cancel = CancellationToken::new();
        let number;
        {
            let mut state = self.lock();
            if state.run.is_some() {
                return false;
            }
            state.runs += 1;
            number = state.runs;
            state.run = Some(Run {
                number,
                cancel: cancel.clone(),
                stopping: false,
                profile: settings.active_profile().id.clone(),
                overwrite: settings.overwrite_behavior(),
            });
            state.run_time = Duration::ZERO;
            state.run_started = Some(Instant::now());
            // Changed together with `run`, so that a run that just ended cannot undo it.
            self.0.paused.send_replace(false);
            self.0.running.send_replace(true);
        }
        let mut uploader = Uploader {
            connection,
            options: Options::from(settings),
            states: self.0.states.clone(),
            ask,
        };
        let queue = self.clone();
        self.0.runtime.spawn(async move {
            // Ends the run even after a panic.
            let _guard = RunGuard(queue.clone(), number);
            loop {
                queue.wait_while_paused(&cancel).await;
                let Some((id, file, key, control)) = queue.take_next(&cancel, &mut uploader) else {
                    break;
                };
                queue.upload_one(&uploader, id, file, key, control).await;
            }
        });
        (self.0.on_change)();
        true
    }

    fn take_next(
        &self,
        cancel: &CancellationToken,
        uploader: &mut Uploader,
    ) -> Option<(ItemId, LocalFile, String, Control)> {
        let mut state = self.lock();
        let run = state.run.as_ref()?;
        uploader.options.overwrite = run.overwrite;
        let profile = run.profile.clone();
        let next = |entry: &&mut Entry| {
            entry.item.status == Status::Queued && entry.item.profile == profile
        };
        let entry = match state.entries.iter_mut().find(next) {
            Some(entry) if !cancel.is_cancelled() => entry,
            // In the same step as the search, so that a file added now finds the queue stopped.
            _ => {
                self.end_run(&mut state);
                return None;
            }
        };
        let token = cancel.child_token();
        entry.cancel = Some(token.clone());
        entry.item.status = Status::Preparing;
        entry.item.detail.clear();
        let id = entry.item.id;
        let result = (
            id,
            entry.item.file.clone(),
            entry.item.key.clone(),
            Control {
                cancel: token,
                keep_parts: entry.keep_parts.clone(),
                paused: self.0.paused.subscribe(),
            },
        );
        state.changed.insert(id);
        drop(state);
        (self.0.on_change)();
        Some(result)
    }

    fn end_run(&self, state: &mut State) {
        state.run = None;
        if let Some(started) = state.run_started.take() {
            state.run_time += started.elapsed();
        }
        self.0.paused.send_replace(false);
        self.0.running.send_replace(false);
    }

    async fn wait_while_paused(&self, cancel: &CancellationToken) {
        let mut paused = self.0.paused.subscribe();
        tokio::select! {
            () = cancel.cancelled() => {}
            _ = paused.wait_for(|paused| !paused) => {}
        }
    }

    async fn upload_one(
        &self,
        uploader: &Uploader,
        id: ItemId,
        file: LocalFile,
        key: String,
        control: Control,
    ) {
        let started = Instant::now();
        let queue = self.clone();
        let report: Report = Arc::new(move |event| queue.on_event(id, event));
        let bucket = uploader.connection.bucket().to_owned();
        self.update(id, |item| item.bucket = bucket);
        let result = uploader.upload(&file, &key, control, report).await;
        let stop_all = matches!(result, Ok(Outcome::CancelledAll));

        let mut finished = None;
        self.update(id, |item| {
            item.bytes_per_second = 0.0;
            item.elapsed = started.elapsed();
            item.detail.clear();
            match result {
                Ok(Outcome::Completed { .. }) => {
                    item.status = Status::Completed;
                    item.done = item.file.size;
                    item.public_url = uploader.connection.public_url(&item.key);
                }
                Ok(Outcome::Skipped) => {
                    item.status = Status::Skipped;
                    item.detail = "Already in the bucket".to_owned();
                }
                Ok(Outcome::Cancelled { parts_kept }) => {
                    item.status = Status::Cancelled;
                    if parts_kept {
                        item.detail = "Uploaded parts were kept".to_owned();
                    } else {
                        item.done = 0;
                        item.parts_done = 0;
                    }
                }
                Ok(Outcome::CancelledAll) => {
                    item.status = Status::Cancelled;
                    item.done = 0;
                }
                Err(error) => fail(item, &error, uploader),
            }
            finished = Some(item.clone());
        });
        {
            let mut state = self.lock();
            if let Some(entry) = state.entries.iter_mut().find(|entry| entry.item.id == id) {
                entry.cancel = None;
            }
            state.leaving.retain(|entry| entry.item.id != id);
        }
        if stop_all {
            self.stop(true);
        }
        if let Some(item) = finished {
            (self.0.on_finished)(item);
        }
    }

    fn on_event(&self, id: ItemId, event: Event) {
        self.update(id, |item| match event {
            Event::Key(key) => item.key = key,
            Event::Uploading => {
                item.status = Status::Uploading;
                item.detail.clear();
            }
            Event::Verifying => {
                item.status = Status::Verifying;
                item.bytes_per_second = 0.0;
            }
            Event::Progress {
                done,
                bytes_per_second,
                parts_done,
                parts,
            } => {
                item.done = done;
                item.bytes_per_second = bytes_per_second;
                item.parts_done = parts_done;
                item.parts = parts;
            }
            Event::Idle => {
                item.status = Status::Paused;
                item.bytes_per_second = 0.0;
                item.detail.clear();
            }
            Event::Retry => item.retries += 1,
            Event::StartedOver(reason) => item.detail = reason,
        });
    }

    /// Starts no new parts or files. Parts that are being sent still finish, and so does a small file.
    pub fn pause(&self) {
        let mut state = self.lock();
        if state.run.is_none() || self.0.paused.send_replace(true) {
            return;
        }
        let State {
            entries, changed, ..
        } = &mut *state;
        for Entry { item, .. } in entries {
            if item.status == Status::Uploading {
                item.detail = if item.parts > 0 {
                    "Finishing the parts being sent".to_owned()
                } else {
                    "This file will finish first".to_owned()
                };
            }
            if item.status.is_active() {
                changed.insert(item.id);
            }
        }
        drop(state);
        self.0.log.info("Queue.Pause", "Paused.");
        (self.0.on_change)();
    }

    pub fn resume(&self) {
        let mut state = self.lock();
        if !self.0.paused.send_replace(false) {
            return;
        }
        let State {
            entries, changed, ..
        } = &mut *state;
        for Entry { item, .. } in entries {
            if item.status.is_active() {
                item.detail.clear();
                changed.insert(item.id);
            }
        }
        drop(state);
        self.0.log.info("Queue.Resume", "Resumed.");
        (self.0.on_change)();
    }

    /// Cancels everything that is queued or being uploaded. `keep_parts` leaves the parts of large files
    /// on R2 to continue later.
    pub fn stop(&self, keep_parts: bool) {
        let mut state = self.lock();
        let State {
            entries,
            changed,
            run,
            ..
        } = &mut *state;
        if run.as_ref().is_some_and(|run| run.stopping) {
            return;
        }
        for entry in entries {
            entry.keep_parts.store(keep_parts, Ordering::Relaxed);
            if entry.item.status == Status::Queued {
                entry.item.status = Status::Cancelled;
                changed.insert(entry.item.id);
            }
        }
        if let Some(run) = run {
            run.stopping = true;
            run.cancel.cancel();
        }
        drop(state);
        self.0
            .log
            .info("Queue.Stop", &format!("Stopped; parts kept: {keep_parts}."));
        (self.0.on_change)();
    }

    /// Waits until no upload is running, including the clean-up after `stop`.
    pub async fn wait_until_idle(&self) {
        let mut running = self.0.running.subscribe();
        let _ = running.wait_for(|running| !running).await;
    }

    pub fn cancel(&self, id: ItemId, keep_parts: bool) {
        let mut state = self.lock();
        let Some(entry) = state.entries.iter_mut().find(|entry| entry.item.id == id) else {
            return;
        };
        entry.keep_parts.store(keep_parts, Ordering::Relaxed);
        if let Some(cancel) = &entry.cancel {
            cancel.cancel();
        } else if entry.item.status == Status::Queued {
            entry.item.status = Status::Cancelled;
            state.changed.insert(id);
        }
        drop(state);
        (self.0.on_change)();
    }

    /// Puts failed, cancelled or skipped files back in the queue, with their current size and date. Their
    /// key and profile stay the same, so that parts which are on R2 already are used.
    pub fn retry(&self, ids: &[ItemId]) -> usize {
        let mut count = 0;
        for id in ids {
            let Some(item) = self.item(*id) else {
                continue;
            };
            if !item.status.is_finished() || item.status == Status::Completed {
                continue;
            }
            // A missing file keeps its old data and fails again with a clear message.
            let file = LocalFile::read(&item.file.path).unwrap_or(item.file);
            self.update(*id, |item| {
                item.file = file;
                item.status = Status::Queued;
                item.is_retry = true;
                item.detail.clear();
                item.error.clear();
                item.error_code.clear();
                item.technical.clear();
                item.retries = 0;
                item.done = 0;
                item.parts_done = 0;
            });
            count += 1;
        }
        count
    }

    pub fn retry_failed(&self) -> usize {
        let failed: Vec<ItemId> = {
            let state = self.lock();
            let items = state.entries.iter().map(|entry| &entry.item);
            items
                .filter(|item| matches!(item.status, Status::Failed | Status::Cancelled))
                .map(|item| item.id)
                .collect()
        };
        self.retry(&failed)
    }

    /// Removes a file from the list, and stops it first if needed.
    pub fn remove(&self, id: ItemId, keep_parts: bool) {
        self.cancel(id, keep_parts);
        self.remove_where(|item| item.id == id);
    }

    pub fn clear_completed(&self) {
        self.remove_where(|item| matches!(item.status, Status::Completed | Status::Skipped));
    }

    fn remove_where(&self, matches: impl Fn(&Item) -> bool) {
        let mut state = self.lock();
        let (removed, kept) = std::mem::take(&mut state.entries)
            .into_iter()
            .partition::<Vec<_>, _>(|entry| matches(&entry.item));
        state.entries = kept;
        state.order_changed |= !removed.is_empty();
        // What is still being uploaded has to be followed to its end, for the history.
        let active = removed.into_iter().filter(|entry| entry.cancel.is_some());
        state.leaving.extend(active);
        drop(state);
        (self.0.on_change)();
    }
}

struct RunGuard(Queue, u64);

impl Drop for RunGuard {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if state.run.as_ref().is_some_and(|run| run.number == self.1) {
            // Only a panic gets here with a run that has not ended.
            self.0.end_run(&mut state);
            state.leaving.clear();
            let State {
                entries, changed, ..
            } = &mut *state;
            for entry in entries {
                if entry.cancel.take().is_some() {
                    entry.item.status = Status::Failed;
                    entry.item.bytes_per_second = 0.0;
                    entry.item.error = BROKEN.to_owned();
                    changed.insert(entry.item.id);
                }
            }
        }
        drop(state);
        (self.0.0.on_change)();
    }
}

fn destination(relative: &str, settings: &Settings) -> String {
    let name = if settings.preserve_folder_structure {
        relative
    } else {
        relative.rsplit('/').next().unwrap_or(relative)
    };
    object_key::combine(&settings.key_prefix, name)
}

fn fail(item: &mut Item, error: &Error, uploader: &Uploader) {
    item.status = Status::Failed;
    item.error = match error {
        // These are complete sentences already.
        Error::Invalid(text) => text.clone(),
        error => error.explain().to_string(),
    };
    item.error_code = error.code().to_owned();
    item.technical = format!(
        "Cloudflare R2 Uploader\nTime (UTC): {}\nEndpoint: {}\nBucket: {}\nObject key: {}\nFile size: {}\nParts: {}/{}\nRetries: {}\n{}\nNo credentials are included.",
        time::now().format("%Y-%m-%d %H:%M:%S"),
        uploader.connection.host(),
        uploader.connection.bucket(),
        item.key,
        item.file.size,
        item.parts_done,
        item.parts,
        item.retries,
        error.technical()
    );
}
