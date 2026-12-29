//! Downloads objects to local files. A file appears under its name only when it is complete, and an
//! existing file is replaced only if the user chose that.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use uploader_core::{bulk, progress::Throttle, text, time};

use crate::{
    client::Connection,
    error::{Error, Result, chain, from_transport},
    operations::{Entry, Failure, Plan, Progress},
};

const WORKERS: usize = 3;
const SUFFIX: &str = ".r2partial";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Existing {
    Ask,
    Overwrite,
    Skip,
    Rename,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub action: Existing,
    pub apply_to_all: bool,
}

/// Asks the user about a file that exists already.
pub type Ask = Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Answer> + Send>> + Send + Sync>;
pub type Report = Arc<dyn Fn(Progress) + Send + Sync>;
type IsPlanned = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Downloaded {
    pub count: usize,
    pub skipped: usize,
    pub renamed: usize,
    pub bytes: u64,
    pub failures: Vec<Failure>,
    pub cancelled: bool,
}

/// A file being written. It is deleted unless it is published.
struct Partial {
    path: PathBuf,
    file: Option<File>,
}

impl Partial {
    /// Creates a new file next to `target`. It never opens one that exists, and never takes a name that
    /// another object of the same download will get.
    fn create(target: &Path, is_planned: &IsPlanned) -> io::Result<Self> {
        for index in 0..1000 {
            let mut name = target.as_os_str().to_owned();
            if index > 0 {
                name.push(format!(".{index}"));
            }
            name.push(SUFFIX);
            let path = PathBuf::from(name);
            if is_planned(&path) {
                continue;
            }
            match File::create_new(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Gives the complete file its name. Fails with `AlreadyExists` instead of replacing a file, unless
    /// `overwrite` is set.
    fn publish(mut self, target: &Path, entry: &Entry, overwrite: bool) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            if let Some(modified) = entry.modified {
                // Not every file system stores this, and the contents matter more.
                let _ = file.set_modified(modified.into());
            }
            file.sync_all()?;
        }
        if overwrite {
            fs::rename(&self.path, target)?;
        } else {
            rename_without_replacing(&self.path, target)?;
        }
        self.path.clear();
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        self.file = None;
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(windows)]
fn rename_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    use windows::{
        Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
        core::HSTRING,
    };
    // Canonical paths have no length limit.
    let directory = fs::canonicalize(from.parent().unwrap_or(Path::new(".")))?;
    let full = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        HSTRING::from(directory.join(name).as_os_str())
    };
    // SAFETY: both strings outlive the call. Without a flag, an existing file is an error.
    unsafe { MoveFileExW(&full(from), &full(to), MOVE_FILE_FLAGS(0)) }
        .map_err(|_| io::Error::last_os_error())
}

#[cfg(not(windows))]
fn rename_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

/// Shared by the workers of one download.
struct Job {
    connection: Connection,
    /// For each entry of `plan`: whether a file was there when the download began.
    existed: Vec<bool>,
    plan: Vec<(Entry, PathBuf)>,
    next: AtomicUsize,
    done: AtomicUsize,
    bytes: AtomicU64,
    total_bytes: u64,
    /// The names of all planned files and folders, so that neither a renamed file nor a partial one takes
    /// the place of another.
    names: Arc<Mutex<HashSet<String>>>,
    /// Locked while the user is asked, so that there is one question at a time.
    policy: tokio::sync::Mutex<Existing>,
    ask: Ask,
    report: Report,
    throttle: Throttle,
    result: Mutex<Downloaded>,
    cancel: CancellationToken,
}

enum Saved {
    Done { renamed: bool },
    Skipped,
}

impl Connection {
    /// Downloads one object to a path the user chose, and replaces what is there.
    pub async fn download_file(
        &self,
        entry: &Entry,
        target: &Path,
        report: Report,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let total = entry.size;
        let on_bytes = |bytes| {
            report(Progress {
                bytes,
                total_bytes: total,
                current: entry.key.clone(),
                total: 1,
                done: 0,
            });
        };
        let is_planned: IsPlanned = Arc::new(|_| false);
        let partial = self
            .fetch(entry, target, &is_planned, &on_bytes, cancel)
            .await?;
        let (target, entry) = (target.to_owned(), entry.clone());
        blocking(move || partial.publish(&target, &entry, true)).await?;
        Ok(())
    }

    /// Downloads everything in the plan below `destination`, a few objects at a time.
    pub async fn download(
        &self,
        plan: &Plan,
        destination: &Path,
        existing: Existing,
        ask: Ask,
        report: Report,
        cancel: &CancellationToken,
    ) -> Downloaded {
        let mut paths = bulk::PathPlan::new(destination);
        let is_marker = Entry::is_folder_marker;
        // Folders first, so that a file with the same name as a folder gets another name.
        for entry in &plan.entries {
            paths.reserve_folders(&entry.relative);
        }
        let files: Vec<(Entry, PathBuf)> = plan
            .entries
            .iter()
            .map(|entry| {
                let path = if is_marker(entry) {
                    paths.folder(&entry.relative)
                } else {
                    paths.file(&entry.relative)
                };
                (entry.clone(), path)
            })
            .collect();
        let below = |path: &&Path| path.starts_with(destination) && *path != destination;
        let names = files
            .iter()
            .flat_map(|(_, path)| path.ancestors().take_while(below))
            .map(comparable)
            .collect();
        let planned: Vec<PathBuf> = files.iter().map(|(_, path)| path.clone()).collect();
        let is_there = |path: &PathBuf| path.symlink_metadata().is_ok();
        let existed = blocking(move || Ok(planned.iter().map(is_there).collect())).await;
        let job = Arc::new(Job {
            connection: self.clone(),
            existed: existed.unwrap_or_default(),
            plan: files,
            next: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            total_bytes: plan.total_bytes,
            names: Arc::new(Mutex::new(names)),
            policy: tokio::sync::Mutex::new(existing),
            ask,
            report,
            throttle: Throttle::new(Duration::from_millis(100)),
            result: Mutex::default(),
            cancel: cancel.clone(),
        });
        let mut workers = JoinSet::new();
        for _ in 0..WORKERS {
            workers.spawn(job.clone().work());
        }
        while workers.join_next().await.is_some() {}
        let result = job.result.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.log.info(
            "Bulk.Download",
            &format!(
                "bucket={} downloaded={} skipped={} failed={} cancelled={}",
                self.bucket(),
                result.count,
                result.skipped,
                result.failures.len(),
                result.cancelled
            ),
        );
        result
    }

    /// Reads an object into a new partial file next to `target`, and checks its length.
    async fn fetch(
        &self,
        entry: &Entry,
        target: &Path,
        is_planned: &IsPlanned,
        on_bytes: &(dyn Fn(u64) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Partial> {
        self.retry("GetObject", cancel, async || {
            on_bytes(0);
            let request = self.client.get_object().bucket(self.bucket());
            let response = request.key(&entry.key).send().await?;
            let expected = response.content_length().unwrap_or(-1);
            let (path, is_planned) = (target.to_owned(), is_planned.clone());
            let mut partial = blocking(move || Partial::create(&path, &is_planned)).await?;
            let mut body = response.body;
            let mut received = 0;
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|error| from_transport(chain(&error)))?;
                received += chunk.len() as u64;
                partial = blocking(move || {
                    if let Some(file) = &mut partial.file {
                        file.write_all(&chunk)?;
                    }
                    Ok(partial)
                })
                .await?;
                on_bytes(received);
            }
            if expected >= 0 && received != expected as u64 {
                return Err(Error::Network(format!(
                    "Only {received} of {expected} bytes arrived."
                )));
            }
            Ok(partial)
        })
        .await
    }
}

/// Runs file work away from the network threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(Error::Cancelled),
    }
}

fn comparable(path: &Path) -> String {
    text::upper_invariant(&path.to_string_lossy())
}

impl Job {
    async fn work(self: Arc<Self>) {
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            let Some((entry, target)) = self.plan.get(index) else {
                return;
            };
            let outcome = if self.cancel.is_cancelled() {
                Err(Error::Cancelled)
            } else {
                let existed = self.existed.get(index) == Some(&true);
                self.save(entry, target, existed).await
            };
            let mut result = self.result.lock().unwrap_or_else(|e| e.into_inner());
            match outcome {
                Ok(Saved::Done { renamed }) => {
                    result.count += 1;
                    result.renamed += usize::from(renamed);
                    result.bytes += entry.size;
                }
                Ok(Saved::Skipped) => result.skipped += 1,
                Err(Error::Cancelled) => {
                    result.cancelled = true;
                    return;
                }
                Err(error) => result.failures.push(Failure {
                    key: entry.key.clone(),
                    message: error.explain().to_string(),
                }),
            }
            drop(result);
            self.done.fetch_add(1, Ordering::Relaxed);
            self.progress(&entry.key, true);
        }
    }

    fn progress(&self, current: &str, force: bool) {
        if self.throttle.allow(Instant::now(), force) {
            (self.report)(Progress {
                done: self.done.load(Ordering::Relaxed),
                total: self.plan.len(),
                bytes: self.bytes.load(Ordering::Relaxed),
                total_bytes: self.total_bytes,
                current: current.to_owned(),
            });
        }
    }

    /// `existed` tells whether there was a file at `planned` when the download began. A standing order to
    /// overwrite covers only those files.
    async fn save(&self, entry: &Entry, planned: &Path, existed: bool) -> Result<Saved> {
        if entry.is_folder_marker() {
            let path = planned.to_owned();
            blocking(move || fs::create_dir_all(path)).await?;
            return Ok(Saved::Done { renamed: false });
        }
        let mut target = planned.to_owned();
        let mut overwrite = false;
        if target.symlink_metadata().is_ok() {
            match self.decide(&target, existed).await? {
                Existing::Skip | Existing::Ask => return Ok(Saved::Skipped),
                Existing::Rename => target = self.free_name(planned),
                Existing::Overwrite => overwrite = true,
            }
        }
        if let Some(folder) = target.parent().map(Path::to_owned) {
            blocking(move || fs::create_dir_all(folder)).await?;
        }

        // Each attempt reports its bytes from zero, so only the difference is added.
        let last = AtomicU64::new(0);
        let on_bytes = |bytes: u64| {
            let before = last.swap(bytes, Ordering::Relaxed);
            self.bytes
                .fetch_add(bytes.wrapping_sub(before), Ordering::Relaxed);
            self.progress(&entry.key, false);
        };
        let names = self.names.clone();
        let is_planned: IsPlanned = Arc::new(move |path| {
            let names = names.lock().unwrap_or_else(|e| e.into_inner());
            names.contains(&comparable(path))
        });
        let mut partial = self
            .connection
            .fetch(entry, &target, &is_planned, &on_bytes, &self.cancel)
            .await?;
        // Something may have created the file during the download.
        loop {
            let (path, entry) = (target.clone(), entry.clone());
            let published = blocking(move || {
                if !overwrite && path.symlink_metadata().is_ok() {
                    return Ok(Err(partial));
                }
                partial.publish(&path, &entry, overwrite).map(Ok)
            });
            match published.await? {
                Ok(()) => {
                    return Ok(Saved::Done {
                        renamed: target != planned,
                    });
                }
                Err(unpublished) => partial = unpublished,
            }
            match self.decide(&target, false).await? {
                Existing::Skip | Existing::Ask => return Ok(Saved::Skipped),
                Existing::Rename => target = self.free_name(planned),
                Existing::Overwrite => overwrite = true,
            }
        }
    }

    async fn decide(&self, target: &Path, existed: bool) -> Result<Existing> {
        let mut policy = self.policy.lock().await;
        match *policy {
            Existing::Ask => {}
            Existing::Overwrite if !existed => {
                return Err(Error::invalid(
                    "An unexpected local file appeared and was not overwritten.",
                ));
            }
            policy => return Ok(policy),
        }
        let answer = tokio::select! {
            () = self.cancel.cancelled() => return Err(Error::Cancelled),
            answer = (self.ask)(target.to_owned()) => answer,
        };
        if answer.apply_to_all {
            *policy = answer.action;
        }
        Ok(answer.action)
    }

    fn free_name(&self, planned: &Path) -> PathBuf {
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        let path = bulk::available_path(planned, |path| {
            path.symlink_metadata().is_ok() || names.contains(&comparable(path))
        });
        names.insert(comparable(&path));
        path
    }
}

/// The time an object was changed, for display next to a local file.
pub fn modified(path: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
    Some(time::from_system(fs::metadata(path).ok()?.modified().ok()?))
}
