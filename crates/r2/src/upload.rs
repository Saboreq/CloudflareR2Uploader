//! Uploads one file: overwrite check, transfer in one or many parts, and the check afterwards.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart as SdkPart};
use chrono::{DateTime, Utc};
use md5::{Digest, Md5};
use tokio::{sync::watch, task::JoinSet};
use tokio_util::sync::CancellationToken;
use uploader_core::{
    format, mime, multipart, object_key,
    progress::{SpeedEstimator, Throttle},
    settings::{OverwriteBehavior, Settings},
    time,
    upload_state::{self, CompletedPart, Target, UploadState, UploadStateStore},
};

use crate::{
    body::{self, ReadError},
    browse::{bare_etag, to_utc},
    client::Connection,
    error::{Error, Result},
    retry::retry,
};

/// How often a key may turn out to be taken during one upload.
const MAX_ROUNDS: u32 = 5;
const MAX_RENAMES: u32 = 999;
const REPORT_INTERVAL: Duration = Duration::from_millis(100);

/// A file as it was when it was added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    /// Absolute, and on Windows with backslashes and without "." or "..", as the .NET app stores it. So the
    /// same file always has the same path.
    pub path: PathBuf,
    pub size: u64,
    pub modified: DateTime<Utc>,
}

impl LocalFile {
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(std::io::ErrorKind::IsADirectory.into());
        }
        Ok(Self {
            path: std::path::absolute(path)?,
            size: metadata.len(),
            modified: time::from_system(metadata.modified()?),
        })
    }

    /// Fails if the file is not the one that was added any more.
    fn check_unchanged(&self) -> Result<()> {
        let current = Self::read(&self.path)?;
        if current == *self {
            return Ok(());
        }
        Err(Error::File(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "The file changed on disk after it was added. Retry to upload its current contents.",
        )))
    }
}

/// Keeps other programs from changing the file on Windows, for as long as it is uploaded. A paused upload
/// lets go of it, because a pause can last for hours.
struct Hold<'a> {
    file: &'a LocalFile,
    handle: Option<fs::File>,
}

impl Hold<'_> {
    async fn hold(&mut self) -> Result<()> {
        if self.handle.is_none() {
            self.file.check_unchanged()?;
            self.handle = Some(open_checked(self.file).await?);
        }
        Ok(())
    }

    fn release(&mut self) {
        self.handle = None;
    }
}

/// The settings that apply to an upload. They stay the same for a whole queue run.
#[derive(Clone, Debug)]
pub struct Options {
    pub multipart_threshold: u64,
    pub parallel_parts: usize,
    pub overwrite: OverwriteBehavior,
    pub verify_etag: bool,
}

impl From<&Settings> for Options {
    fn from(settings: &Settings) -> Self {
        Self {
            multipart_threshold: settings.multipart_threshold(),
            parallel_parts: settings.parallel_parts.clamp(1, 8) as usize,
            overwrite: settings.overwrite_behavior(),
            verify_etag: settings.verify_etag_after_upload,
        }
    }
}

/// An object that is already at the destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub file: LocalFile,
    pub key: String,
    pub existing_size: u64,
    pub existing_modified: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Overwrite,
    Skip,
    Rename,
    /// Stops the whole queue.
    CancelAll,
}

/// Asks the user what to do about an existing object.
pub type Ask =
    Arc<dyn Fn(Conflict) -> Pin<Box<dyn Future<Output = Decision> + Send>> + Send + Sync>;

/// What happens during an upload.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The destination changed, because the name was taken.
    Key(String),
    Uploading,
    Verifying,
    Progress {
        done: u64,
        bytes_per_second: f64,
        parts_done: u32,
        /// Zero for an upload in a single request.
        parts: u32,
    },
    /// Nothing is being sent, because the queue is paused.
    Idle,
    Retry,
    /// Saved progress could not be used.
    StartedOver(String),
}

pub type Report = Arc<dyn Fn(Event) + Send + Sync>;

/// Lets the user influence a running upload.
#[derive(Clone)]
pub struct Control {
    pub cancel: CancellationToken,
    /// If cancelled, keep the parts that are already on R2, to resume later.
    pub keep_parts: Arc<AtomicBool>,
    pub paused: watch::Receiver<bool>,
}

impl Control {
    async fn wait_while_paused(&mut self) -> Result<()> {
        tokio::select! {
            () = self.cancel.cancelled() => Err(Error::Cancelled),
            // An error means that the queue is gone.
            result = self.paused.wait_for(|paused| !paused) => {
                result.map(|_| ()).map_err(|_| Error::Cancelled)
            }
        }
    }

    fn is_paused(&self) -> bool {
        *self.paused.borrow()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The object was read back and matches.
    Completed {
        etag: String,
    },
    Skipped,
    Cancelled {
        parts_kept: bool,
    },
    /// The user stopped everything at the overwrite question.
    CancelledAll,
}

pub struct Uploader {
    pub connection: Connection,
    pub options: Options,
    pub states: Arc<UploadStateStore>,
    pub ask: Ask,
}

impl Uploader {
    /// Uploads `file` to `key`. On an error, parts that are already on R2 stay there for a retry.
    pub async fn upload(
        &self,
        file: &LocalFile,
        key: &str,
        mut control: Control,
        report: Report,
    ) -> Result<Outcome> {
        object_key::validate(key).map_err(Error::Invalid)?;
        let mut hold = Hold { file, handle: None };
        let mut rounds = 0;
        // The large upload that found its key taken. Its parts are complete.
        let mut taken: Option<String> = None;
        let (key, etag) = loop {
            if control.is_paused() {
                hold.release();
            }
            if control.wait_while_paused().await.is_err() {
                return Ok(self.cancelled(file, taken, &control).await);
            }
            hold.hold().await?;
            let (key, must_be_new) = match self.resolve_conflict(file, key, &control.cancel).await {
                Ok(Destination::Key { key, must_be_new }) => (key, must_be_new),
                Ok(Destination::Skip) => {
                    if let Some(taken) = taken {
                        self.discard(file, &taken).await;
                    }
                    return Ok(Outcome::Skipped);
                }
                Ok(Destination::CancelAll) => return Ok(Outcome::CancelledAll),
                Err(Error::Cancelled) => return Ok(self.cancelled(file, taken, &control).await),
                Err(error) => return Err(error),
            };
            // After a pause, the answer about the destination may be out of date.
            if control.is_paused() {
                continue;
            }
            if let Some(taken) = taken.take_if(|taken| *taken != key) {
                self.discard(file, &taken).await;
            }
            report(Event::Key(key.clone()));
            report(Event::Uploading);
            match self
                .send(&mut hold, &key, must_be_new, &control, &report)
                .await?
            {
                Sent::Done(etag) => break (key, etag),
                Sent::Cancelled { parts_kept } => return Ok(Outcome::Cancelled { parts_kept }),
                Sent::Taken => taken = Some(key),
            }
            rounds += 1;
            if rounds == MAX_ROUNDS {
                return Err(Error::invalid(
                    "Other programs keep creating an object with this name.",
                ));
            }
        };

        report(Event::Verifying);
        self.verify(file, &key, &etag, &control.cancel).await
    }

    async fn send(
        &self,
        hold: &mut Hold<'_>,
        key: &str,
        must_be_new: bool,
        control: &Control,
        report: &Report,
    ) -> Result<Sent> {
        let file = hold.file;
        if file.size >= self.options.multipart_threshold {
            let upload = Multipart {
                uploader: self,
                file,
                key,
                must_be_new,
                hold,
                content_type: mime::content_type(&key_or_file_name(key, file)),
                control: control.clone(),
                report: report.clone(),
            };
            return upload.run().await;
        }
        let attempts = AtomicU32::new(0);
        let put = self.put(file, key, must_be_new, control, report, &attempts);
        match put.await {
            Ok(etag) => Ok(Sent::Done(etag)),
            Err(Error::Cancelled) => Ok(Sent::Cancelled { parts_kept: false }),
            Err(error) if error.status() == 412 => {
                // An earlier attempt may have worked although its answer was lost.
                if attempts.load(Ordering::Relaxed) > 1
                    && let Some(stored) = self.head(key, &control.cancel).await?
                    && stored.etag == md5_of(file.path.clone()).await?
                {
                    return Ok(Sent::Done(stored.etag));
                }
                Ok(Sent::Taken)
            }
            Err(error) => Err(error),
        }
    }

    /// Ends an upload that is cancelled while its key is taken.
    async fn cancelled(
        &self,
        file: &LocalFile,
        taken: Option<String>,
        control: &Control,
    ) -> Outcome {
        let parts_kept = control.keep_parts.load(Ordering::Relaxed);
        match taken {
            Some(key) if !parts_kept => self.discard(file, &key).await,
            Some(_) => return Outcome::Cancelled { parts_kept },
            None => {}
        }
        Outcome::Cancelled { parts_kept: false }
    }

    /// Removes the saved parts of a large file that will not be continued under this key.
    async fn discard(&self, file: &LocalFile, key: &str) {
        let connection = &self.connection;
        let id = upload_state::state_id(Target {
            file: &file.path,
            bucket: connection.bucket(),
            key,
        });
        if let Some(state) = self.states.load(&id, &connection.log) {
            let upload_id = state.upload_id.unwrap_or_default();
            connection.abort_multipart(key, &upload_id).await;
            self.states.delete(&id);
        }
    }

    async fn head(&self, key: &str, cancel: &CancellationToken) -> Result<Option<Existing>> {
        let connection = &self.connection;
        let result = connection
            .retry("HeadObject", cancel, async || {
                let request = connection.client.head_object();
                Ok(request.bucket(connection.bucket()).key(key).send().await?)
            })
            .await;
        match result {
            Ok(head) => Ok(Some(Existing {
                size: head.content_length().unwrap_or(-1),
                modified: to_utc(head.last_modified()),
                etag: bare_etag(head.e_tag()),
            })),
            // A missing bucket gives the same answer here, and the upload then names it.
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn resolve_conflict(
        &self,
        file: &LocalFile,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Destination> {
        if self.options.overwrite == OverwriteBehavior::Overwrite {
            return Ok(Destination::overwrite(key));
        }
        let Some(existing) = self.head(key, cancel).await? else {
            return Ok(Destination::new(key.to_owned()));
        };
        let decision = match self.options.overwrite {
            OverwriteBehavior::Overwrite => Decision::Overwrite,
            OverwriteBehavior::Skip => Decision::Skip,
            OverwriteBehavior::Rename => Decision::Rename,
            OverwriteBehavior::Ask => {
                let conflict = Conflict {
                    file: file.clone(),
                    key: key.to_owned(),
                    existing_size: existing.size.max(0) as u64,
                    existing_modified: existing.modified,
                };
                tokio::select! {
                    () = cancel.cancelled() => return Err(Error::Cancelled),
                    decision = (self.ask)(conflict) => decision,
                }
            }
        };
        match decision {
            Decision::Overwrite => Ok(Destination::overwrite(key)),
            Decision::Skip => Ok(Destination::Skip),
            Decision::CancelAll => Ok(Destination::CancelAll),
            Decision::Rename => {
                for index in 1..=MAX_RENAMES {
                    let candidate = object_key::with_duplicate_suffix(key, index);
                    if self.head(&candidate, cancel).await?.is_none() {
                        return Ok(Destination::new(candidate));
                    }
                }
                Err(Error::invalid(format!(
                    "No free name was found for \"{key}\"."
                )))
            }
        }
    }

    /// Uploads a small file in one request and returns the ETag from the answer.
    async fn put(
        &self,
        file: &LocalFile,
        key: &str,
        must_be_new: bool,
        control: &Control,
        report: &Report,
        attempts: &AtomicU32,
    ) -> Result<String> {
        let content_type = mime::content_type(&key_or_file_name(key, file));
        let connection = &self.connection;
        let tracker = Arc::new(Tracker::new(report.clone(), 0, 0, 0));
        let etag = retry(
            "PutObject",
            connection.attempts,
            &connection.log,
            &control.cancel,
            || report(Event::Retry),
            async || {
                attempts.fetch_add(1, Ordering::Relaxed);
                let source = open_checked(file).await?;
                let errors = ReadError::default();
                let progress = tracker.clone();
                progress.set_part(1, 0);
                let body = body::file_section(source, 0, file.size, errors.clone(), move |sent| {
                    progress.set_part(1, sent);
                });
                let request = connection.client.put_object();
                let response = request
                    .bucket(connection.bucket())
                    .key(key)
                    .content_type(content_type)
                    .content_length(file.size as i64)
                    .set_if_none_match(must_be_new.then(|| "*".to_owned()))
                    .body(body)
                    .customize()
                    .disable_payload_signing()
                    .send()
                    .await
                    .map_err(|error| errors.or(error.into()))?;
                Ok(bare_etag(response.e_tag()))
            },
        )
        .await?;
        file.check_unchanged()?;
        tracker.report(true);
        Ok(etag)
    }

    /// Reads the object's size and ETag back. Only this makes an upload complete.
    async fn verify(
        &self,
        file: &LocalFile,
        key: &str,
        etag: &str,
        cancel: &CancellationToken,
    ) -> Result<Outcome> {
        let log = &self.connection.log;
        let stored = match self.head(key, cancel).await {
            Ok(Some(stored)) => stored,
            Ok(None) => {
                return Err(unverified("R2 does not have the object after the upload."));
            }
            Err(Error::Cancelled) => {
                return Err(unverified("The check was cancelled before it finished."));
            }
            Err(error) => {
                log.error("Upload.Verify", &format!("key={key}: {error}"));
                return Err(unverified(&error.explain().to_string()));
            }
        };
        if stored.size != file.size as i64 {
            log.error(
                "Upload.Verify",
                &format!(
                    "key={key}: {} bytes stored, {} expected",
                    stored.size, file.size
                ),
            );
            return Err(unverified(&format!(
                "R2 stored {} but the local file is {}.",
                format::size(stored.size.max(0) as u64),
                format::size(file.size)
            )));
        }
        let matches = !etag.is_empty() && etag.eq_ignore_ascii_case(&stored.etag);
        if self.options.verify_etag && !matches {
            log.error(
                "Upload.Verify",
                &format!("key={key}: the ETag does not match"),
            );
            return Err(unverified(
                "The ETag returned by the upload does not match the one read back from R2.",
            ));
        }
        log.info(
            "Upload.Verify",
            &format!("Verified key={key} size={}", file.size),
        );
        Ok(Outcome::Completed { etag: stored.etag })
    }
}

async fn md5_of(path: PathBuf) -> Result<String> {
    let hash = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(path)?;
        let mut hash = Md5::new();
        let mut buffer = vec![0; 256 * 1024];
        loop {
            match std::io::Read::read(&mut file, &mut buffer)? {
                0 => return Ok(hex(&hash.finalize())),
                read => hash.update(&buffer[..read]),
            }
        }
    });
    match hash.await {
        Ok(result) => result.map_err(|error: std::io::Error| error.into()),
        Err(_) => Err(Error::Cancelled),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The ETag of an object made from these parts: the MD5 of their MD5s, and their number.
fn combined_etag(parts: &[CompletedPart]) -> Option<String> {
    let mut digest = Md5::new();
    for part in parts {
        let etag = part.e_tag.as_deref()?.trim_matches('"');
        if etag.len() != 32 || !etag.is_ascii() {
            return None;
        }
        for index in (0..32).step_by(2) {
            digest.update([u8::from_str_radix(&etag[index..index + 2], 16).ok()?]);
        }
    }
    Some(format!("{}-{}", hex(&digest.finalize()), parts.len()))
}

fn unverified(reason: &str) -> Error {
    Error::Invalid(format!(
        "The upload could not be verified. {reason} Do not treat the object as a good copy."
    ))
}

struct Existing {
    size: i64,
    modified: Option<DateTime<Utc>>,
    etag: String,
}

enum Destination {
    Key {
        key: String,
        /// The user has not agreed to replace an object, so there must not be one.
        must_be_new: bool,
    },
    Skip,
    CancelAll,
}

impl Destination {
    fn new(key: String) -> Self {
        Self::Key {
            key,
            must_be_new: true,
        }
    }

    fn overwrite(key: &str) -> Self {
        Self::Key {
            key: key.to_owned(),
            must_be_new: false,
        }
    }
}

/// The type comes from the file, as before, or from the key if the file has no extension.
fn key_or_file_name(key: &str, file: &LocalFile) -> String {
    let name = file.path.to_string_lossy();
    if uploader_core::text::extension(&name).is_empty() {
        key.to_owned()
    } else {
        name.into_owned()
    }
}

/// Opens the file and checks that it still has the expected size.
async fn open_checked(file: &LocalFile) -> Result<fs::File> {
    let file = file.clone();
    let result = tokio::task::spawn_blocking(move || {
        let opened = body::open(&file.path)?;
        if opened.metadata()?.len() != file.size {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "The file changed size after it was added.",
            ));
        }
        Ok(opened)
    });
    match result.await {
        Ok(result) => Ok(result?),
        Err(_) => Err(Error::Cancelled),
    }
}

/// Adds up the progress of all parts.
struct Tracker {
    report: Report,
    parts: u32,
    throttle: Throttle,
    state: Mutex<TrackerState>,
}

struct TrackerState {
    confirmed: u64,
    parts_done: u32,
    in_flight: HashMap<u32, u64>,
    speed: SpeedEstimator,
}

impl Tracker {
    fn new(report: Report, confirmed: u64, parts_done: u32, parts: u32) -> Self {
        Self {
            report,
            parts,
            throttle: Throttle::new(REPORT_INTERVAL),
            state: Mutex::new(TrackerState {
                confirmed,
                parts_done,
                in_flight: HashMap::new(),
                speed: SpeedEstimator::new(confirmed, Instant::now()),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TrackerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_part(&self, number: u32, sent: u64) {
        self.lock().in_flight.insert(number, sent);
        self.report(false);
    }

    fn finish_part(&self, number: u32, size: u64) {
        let mut state = self.lock();
        state.in_flight.remove(&number);
        state.confirmed += size;
        state.parts_done += 1;
        drop(state);
        self.report(true);
    }

    fn idle(&self) {
        self.lock().speed.mark_idle(Instant::now());
        (self.report)(Event::Idle);
    }

    fn report(&self, force: bool) {
        let now = Instant::now();
        if !self.throttle.allow(now, force) {
            return;
        }
        let mut state = self.lock();
        let done = state.confirmed + state.in_flight.values().sum::<u64>();
        state.speed.report(done, now);
        let event = Event::Progress {
            done,
            bytes_per_second: state.speed.bytes_per_second(),
            parts_done: state.parts_done,
            parts: self.parts,
        };
        drop(state);
        (self.report)(event);
    }
}

enum Sent {
    /// With the ETag R2 reported.
    Done(String),
    Cancelled {
        parts_kept: bool,
    },
    /// Somebody else created the object meanwhile.
    Taken,
}

struct Multipart<'a, 'b> {
    uploader: &'a Uploader,
    file: &'a LocalFile,
    key: &'a str,
    must_be_new: bool,
    hold: &'a mut Hold<'b>,
    content_type: &'a str,
    control: Control,
    report: Report,
}

impl Multipart<'_, '_> {
    fn connection(&self) -> &Connection {
        &self.uploader.connection
    }

    async fn run(mut self) -> Result<Sent> {
        let state = match self.prepare().await {
            Err(Error::Cancelled) => return Ok(Sent::Cancelled { parts_kept: false }),
            result => result?,
        };
        let part_size = state.part_size as u64;
        let total = multipart::part_count(self.file.size, part_size) as u32;
        let done = state.parts().len() as u32;
        let tracker = Tracker::new(self.report.clone(), state.completed_bytes(), done, total);
        let tracker = Arc::new(tracker);
        tracker.report(true);
        self.connection().log.info(
            "Multipart.Start",
            &format!(
                "key={} size={} partSize={part_size} parts={done}/{total}",
                self.key, self.file.size
            ),
        );

        let mut state = state;
        match self.send_parts(&mut state, total, &tracker).await {
            Ok(()) => {}
            Err(Error::Cancelled) => return Ok(self.stop(state).await),
            Err(error) => return Err(error),
        }
        self.file.check_unchanged()?;
        // If the condition fails at the end, R2 drops all parts. Looking first keeps them in nearly every
        // case, so that the user can still decide to overwrite.
        if self.must_be_new {
            match self.uploader.head(self.key, &self.control.cancel).await {
                Ok(None) => {}
                Ok(Some(_)) => {
                    self.save(&state);
                    return Ok(Sent::Taken);
                }
                Err(Error::Cancelled) => return Ok(self.stop(state).await),
                Err(error) => return Err(error),
            }
        }
        let result = match self.complete(&state).await {
            Ok(etag) => Sent::Done(etag),
            Err(error) if error.status() == 412 => Sent::Taken,
            Err(Error::Cancelled) => return Ok(self.stop(state).await),
            Err(error) => return Err(error),
        };
        if let Some(id) = &state.state_id {
            self.uploader.states.delete(id);
        }
        Ok(result)
    }

    /// Continues a saved upload if possible, else starts a new one.
    async fn prepare(&self) -> Result<UploadState> {
        let states = &self.uploader.states;
        let target = Target {
            file: &self.file.path,
            bucket: self.connection().bucket(),
            key: self.key,
        };
        let id = upload_state::state_id(target);
        if let Some(saved) = states.load(&id, &self.connection().log) {
            let started_over = match upload_state::check_resumable(&saved, target) {
                Ok(()) => match self.reconcile(saved).await? {
                    Some(state) => return Ok(state),
                    None => "R2 no longer has the interrupted upload.".to_owned(),
                },
                Err(reason) => {
                    self.abort(saved.upload_id.as_deref().unwrap_or_default())
                        .await;
                    reason
                }
            };
            self.connection().log.warning(
                "Multipart.Resume",
                &format!("key={} starts over: {started_over}", self.key),
            );
            states.delete(&id);
            (self.report)(Event::StartedOver(started_over));
        }

        let part_size = multipart::part_size(self.file.size, self.connection().part_size)
            .map_err(|error| Error::Invalid(error.to_string()))?;
        let connection = self.connection();
        let upload_id = connection
            .retry("CreateMultipartUpload", &self.control.cancel, async || {
                let request = connection.client.create_multipart_upload();
                let response = request
                    .bucket(connection.bucket())
                    .key(self.key)
                    .content_type(self.content_type)
                    .send()
                    .await?;
                let id = response.upload_id().map(str::to_owned);
                id.ok_or_else(|| Error::Network("R2 returned no upload id.".to_owned()))
            })
            .await?;
        let state = UploadState {
            state_id: Some(id),
            local_file_path: Some(upload_state::stored_path(&self.file.path)),
            file_size: self.file.size as i64,
            last_write_utc: Some(time::format_utc(self.file.modified)),
            bucket_name: Some(connection.bucket().to_owned()),
            object_key: Some(self.key.to_owned()),
            upload_id: Some(upload_id),
            part_size: part_size as i64,
            content_type: Some(self.content_type.to_owned()),
            created_utc: Some(time::format_utc(time::now())),
            parts: Some(Vec::new()),
        };
        self.save(&state);
        Ok(state)
    }

    /// Replaces the saved list of parts with what R2 really has. Returns nothing if it has dropped the
    /// upload.
    async fn reconcile(&self, mut state: UploadState) -> Result<Option<UploadState>> {
        let connection = self.connection();
        let upload_id = state.upload_id.clone().unwrap_or_default();
        let (part_size, size) = (state.part_size as u64, state.file_size as u64);
        let total = multipart::part_count(size, part_size) as i32;
        let mut parts = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let page = connection
                .retry("ListParts", &self.control.cancel, async || {
                    let request = connection.client.list_parts();
                    let request = request
                        .bucket(connection.bucket())
                        .key(self.key)
                        .upload_id(&upload_id)
                        .set_part_number_marker(marker.clone());
                    Ok(request.send().await?)
                })
                .await;
            let page = match page {
                Err(error) if error.is_not_found() => return Ok(None),
                page => page?,
            };
            for part in page.parts() {
                let number = part.part_number().unwrap_or(0);
                if !(1..=total).contains(&number) {
                    continue;
                }
                let (_, expected) = multipart::part_range(number as u32, part_size, size);
                if part.size() == Some(expected as i64) && part.e_tag().is_some() {
                    parts.push(CompletedPart {
                        part_number: number,
                        e_tag: part.e_tag().map(str::to_owned),
                        size: expected as i64,
                    });
                }
            }
            let next = page.next_part_number_marker().map(str::to_owned);
            if page.is_truncated() != Some(true) || next.is_none() || next == marker {
                break;
            }
            marker = next;
        }
        state.parts = Some(Vec::new());
        for part in parts {
            state.set_part(part);
        }
        self.save(&state);
        Ok(Some(state))
    }

    /// Uploads the missing parts, several at a time. When one fails, the others still finish, so that a
    /// retry does not have to send them again.
    async fn send_parts(
        &mut self,
        state: &mut UploadState,
        total: u32,
        tracker: &Arc<Tracker>,
    ) -> Result<()> {
        let have: Vec<i32> = state.parts().iter().map(|part| part.part_number).collect();
        let mut missing = (1..=total).filter(|number| !have.contains(&(*number as i32)));
        let mut running = JoinSet::new();
        let mut failure = None;
        let mut has_more = true;
        loop {
            while failure.is_none()
                && has_more
                && running.len() < self.uploader.options.parallel_parts
            {
                if self.control.is_paused() {
                    if !running.is_empty() {
                        break;
                    }
                    tracker.idle();
                    self.hold.release();
                    let mut result = self.control.wait_while_paused().await;
                    if result.is_ok() {
                        result = self.hold.hold().await;
                    }
                    if let Err(error) = result {
                        failure = Some(error);
                        break;
                    }
                    (self.report)(Event::Uploading);
                }
                match missing.next() {
                    Some(number) => {
                        running.spawn(self.send_part(state, number, tracker.clone()));
                    }
                    None => has_more = false,
                }
            }
            let Some(result) = running.join_next().await else {
                break;
            };
            match result {
                Ok(Ok(part)) => {
                    tracker.finish_part(part.part_number as u32, part.size as u64);
                    state.set_part(part);
                    self.save(state);
                }
                Ok(Err(error)) => {
                    failure.get_or_insert(error);
                }
                Err(_) => {
                    failure
                        .get_or_insert(Error::Network("A part stopped unexpectedly.".to_owned()));
                }
            }
        }
        match failure {
            Some(_) if self.control.cancel.is_cancelled() => Err(Error::Cancelled),
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn send_part(
        &self,
        state: &UploadState,
        number: u32,
        tracker: Arc<Tracker>,
    ) -> impl Future<Output = Result<CompletedPart>> + Send + use<> {
        let connection = self.connection().clone();
        let file = self.file.clone();
        let key = self.key.to_owned();
        let upload_id = state.upload_id.clone();
        let (offset, length) = multipart::part_range(number, state.part_size as u64, file.size);
        let cancel = self.control.cancel.clone();
        let report = self.report.clone();
        async move {
            retry(
                "UploadPart",
                connection.attempts,
                &connection.log,
                &cancel,
                || report(Event::Retry),
                async || {
                    let source = open_checked(&file).await?;
                    let errors = ReadError::default();
                    let progress = tracker.clone();
                    progress.set_part(number, 0);
                    let body =
                        body::file_section(source, offset, length, errors.clone(), move |sent| {
                            progress.set_part(number, sent);
                        });
                    let request = connection.client.upload_part();
                    let response = request
                        .bucket(connection.bucket())
                        .key(&key)
                        .set_upload_id(upload_id.clone())
                        .part_number(number as i32)
                        .content_length(length as i64)
                        .body(body)
                        .customize()
                        .disable_payload_signing()
                        .send()
                        .await
                        .map_err(|error| errors.or(error.into()))?;
                    let etag = response.e_tag().filter(|etag| !etag.is_empty());
                    let etag = etag.ok_or_else(|| {
                        Error::Network(format!("R2 returned no ETag for part {number}."))
                    })?;
                    Ok(CompletedPart {
                        part_number: number as i32,
                        e_tag: Some(etag.to_owned()),
                        size: length as i64,
                    })
                },
            )
            .await
        }
    }

    async fn complete(&self, state: &UploadState) -> Result<String> {
        let connection = self.connection();
        let parts = state.parts().iter().map(|part| {
            SdkPart::builder()
                .part_number(part.part_number)
                .set_e_tag(part.e_tag.clone())
                .build()
        });
        let parts = CompletedMultipartUpload::builder()
            .set_parts(Some(parts.collect()))
            .build();
        let result = connection
            .retry(
                "CompleteMultipartUpload",
                &self.control.cancel,
                async || {
                    let request = connection.client.complete_multipart_upload();
                    let response = request
                        .bucket(connection.bucket())
                        .key(self.key)
                        .set_upload_id(state.upload_id.clone())
                        .multipart_upload(parts.clone())
                        .set_if_none_match(self.must_be_new.then(|| "*".to_owned()))
                        .send()
                        .await?;
                    Ok(bare_etag(response.e_tag()))
                },
            )
            .await;
        match result {
            // R2 may have finished although its answer was lost. Then the object has the ETag that
            // follows from the parts, and nothing else can have it.
            Err(error) if error.code() == "NoSuchUpload" || error.status() == 412 => {
                let expected = combined_etag(state.parts());
                let stored = self.uploader.head(self.key, &self.control.cancel).await?;
                match (expected, stored) {
                    (Some(expected), Some(stored)) if stored.etag == expected => Ok(expected),
                    _ => Err(error),
                }
            }
            result => result,
        }
    }

    /// Ends a cancelled upload: either its parts stay for later, or they are removed from R2.
    async fn stop(&self, state: UploadState) -> Sent {
        if self.control.keep_parts.load(Ordering::Relaxed) && self.save(&state) {
            return Sent::Cancelled { parts_kept: true };
        }
        self.abort(state.upload_id.as_deref().unwrap_or_default())
            .await;
        if let Some(id) = &state.state_id {
            self.uploader.states.delete(id);
        }
        Sent::Cancelled { parts_kept: false }
    }

    fn save(&self, state: &UploadState) -> bool {
        let result = self.uploader.states.save(state);
        if let Err(error) = &result {
            let log = &self.connection().log;
            log.error(
                "UploadState.Save",
                &format!("Progress was not saved: {error}"),
            );
        }
        result.is_ok()
    }

    async fn abort(&self, upload_id: &str) {
        self.connection().abort_multipart(self.key, upload_id).await;
    }
}

impl Connection {
    /// Removes the parts of an unfinished upload. If that fails, the bucket removes them itself later.
    pub(crate) async fn abort_multipart(&self, key: &str, upload_id: &str) {
        let request = self.client.abort_multipart_upload();
        let request = request.bucket(self.bucket()).key(key).upload_id(upload_id);
        let result = tokio::time::timeout(Duration::from_secs(30), request.send()).await;
        if !matches!(result, Ok(Ok(_))) {
            self.log.warning(
                "Multipart.Abort",
                &format!("key={key}: unfinished parts may remain until the bucket removes them."),
            );
        }
    }
}
