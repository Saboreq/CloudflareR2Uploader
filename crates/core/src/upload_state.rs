//! Saved progress of multipart uploads, one JSON file each under `UploadState`.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{atomic_file, format, logging::Log, multipart, paths, text, time};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompletedPart {
    pub part_number: i32,
    pub e_tag: Option<String>,
    pub size: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UploadState {
    pub state_id: Option<String>,
    pub local_file_path: Option<String>,
    pub file_size: i64,
    pub last_write_utc: Option<String>,
    pub bucket_name: Option<String>,
    pub object_key: Option<String>,
    pub upload_id: Option<String>,
    pub part_size: i64,
    pub content_type: Option<String>,
    pub created_utc: Option<String>,
    pub parts: Option<Vec<CompletedPart>>,
}

impl UploadState {
    pub fn is_valid(&self) -> bool {
        let filled = |field: &Option<String>| field.as_ref().is_some_and(|text| !text.is_empty());
        filled(&self.upload_id)
            && filled(&self.bucket_name)
            && filled(&self.object_key)
            && filled(&self.local_file_path)
            && self.part_size > 0
            && self.file_size >= 0
    }

    pub fn parts(&self) -> &[CompletedPart] {
        self.parts.as_deref().unwrap_or_default()
    }

    /// Adds a finished part, or replaces the one with the same number.
    pub fn set_part(&mut self, part: CompletedPart) {
        let parts = self.parts.get_or_insert_default();
        parts.retain(|p| p.part_number != part.part_number);
        parts.push(part);
        parts.sort_by_key(|p| p.part_number);
    }

    pub fn completed_bytes(&self) -> u64 {
        self.parts()
            .iter()
            .map(|part| part.size.max(0) as u64)
            .sum()
    }

    pub fn created(&self) -> Option<DateTime<Utc>> {
        time::parse_utc(self.created_utc.as_deref()?)
    }
}

/// The file and destination an upload is about to use.
#[derive(Clone, Copy, Debug)]
pub struct Target<'a> {
    pub file: &'a Path,
    pub bucket: &'a str,
    pub key: &'a str,
}

/// The path as the .NET app writes and hashes it: long ones get the prefix of extended paths. Never show
/// this to the user.
pub fn stored_path(file: &Path) -> String {
    let path = file.to_string_lossy().into_owned();
    if path.starts_with(r"\\?\") || text::utf16_len(&path) < 248 {
        return path;
    }
    if let Some(share) = path.strip_prefix(r"\\") {
        return format!(r"\\?\UNC\{share}");
    }
    match path.as_bytes() {
        [_, b':', b'\\' | b'/', ..] => format!(r"\\?\{path}"),
        _ => path,
    }
}

/// The name of the state file. The .NET app must arrive at the same one, or interrupted uploads would
/// start again.
pub fn state_id(target: Target) -> String {
    let composite = format!(
        "{}|{}|{}",
        text::upper_invariant(&stored_path(target.file)),
        target.bucket,
        target.key
    );
    let hash = Sha256::digest(composite.as_bytes());
    hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Explains why saved progress cannot be used for this upload.
pub fn check_resumable(state: &UploadState, target: Target) -> Result<(), String> {
    if !state.is_valid() {
        return Err("The saved upload state is incomplete.".to_owned());
    }
    let saved_file = state.local_file_path.as_deref().unwrap_or_default();
    let saved_file = stored_path(Path::new(saved_file));
    if !text::eq_ignore_case(&saved_file, &stored_path(target.file)) {
        return Err("The saved state refers to a different file.".to_owned());
    }
    if state.bucket_name.as_deref() != Some(target.bucket) {
        return Err("The saved state refers to a different bucket.".to_owned());
    }
    if state.object_key.as_deref() != Some(target.key) {
        return Err(
            "The destination object key changed since the upload was interrupted.".to_owned(),
        );
    }
    let metadata = fs::metadata(target.file).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "The local file no longer exists.".to_owned(),
        io::ErrorKind::PermissionDenied => "Access to the local file was denied.".to_owned(),
        _ => format!("The local file could not be read: {error}"),
    })?;
    let saved_size = state.file_size as u64;
    if metadata.len() != saved_size {
        return Err(format!(
            "The local file's size changed from {} to {}.",
            format::size(saved_size),
            format::size(metadata.len())
        ));
    }
    let modified = metadata.modified().ok().map(time::from_system);
    let saved_time = state.last_write_utc.as_deref().and_then(time::parse_utc);
    if modified.is_none() || modified != saved_time {
        return Err("The local file was modified after the upload was interrupted.".to_owned());
    }
    if (state.part_size as u64) < multipart::MIN_PART_SIZE {
        return Err("The saved part size is below the 5 MiB minimum.".to_owned());
    }
    Ok(())
}

pub struct UploadStateStore {
    directory: PathBuf,
    /// One writer at a time, because several parts of an upload finish at once.
    lock: Mutex<()>,
}

impl UploadStateStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            lock: Mutex::new(()),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.directory
            .join(format!("{}.json", paths::sanitize_file_name(id)))
    }

    /// Returns saved progress. A damaged file is removed, because it can never be used.
    pub fn load(&self, id: &str, log: &Log) -> Option<UploadState> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path(id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    log.error(
                        "UploadState.Load",
                        &format!("Saved progress is unreadable: {error}"),
                    );
                }
                return None;
            }
        };
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        match serde_json::from_slice::<UploadState>(json) {
            Ok(state) if state.is_valid() => Some(state),
            _ => {
                log.warning("UploadState.Load", "Discarding damaged upload progress.");
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    pub fn save(&self, state: &UploadState) -> io::Result<()> {
        let id = state.state_id.as_deref().filter(|id| !id.is_empty());
        let id = id.ok_or_else(|| io::Error::other("the upload state has no id"))?;
        let json = serde_json::to_vec_pretty(state)?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        atomic_file::write(&self.path(id), &json)
    }

    pub fn delete(&self, id: &str) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = fs::remove_file(self.path(id));
    }

    /// Removes progress that was not touched for `days`. The bucket has dropped such uploads by then.
    pub fn remove_stale(&self, days: u64) -> usize {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let age = Duration::from_secs(days * 24 * 60 * 60);
        let (Some(cutoff), Ok(entries)) = (
            SystemTime::now().checked_sub(age),
            fs::read_dir(&self.directory),
        ) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
            .filter(|entry| {
                let modified = entry.metadata().and_then(|m| m.modified());
                modified.is_ok_and(|modified| modified < cutoff)
            })
            .filter(|entry| fs::remove_file(entry.path()).is_ok())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        directory: tempfile::TempDir,
        store: UploadStateStore,
        log: Log,
        file: PathBuf,
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("source.bin");
        fs::write(&file, [1, 2, 3, 4]).unwrap();
        Fixture {
            store: UploadStateStore::new(directory.path().join("state")),
            log: Log::new(directory.path().join("Logs"), 1),
            file,
            directory,
        }
    }

    impl Fixture {
        fn target(&self) -> Target<'_> {
            Target {
                file: &self.file,
                bucket: "bucket",
                key: "path/source.bin",
            }
        }

        fn state(&self) -> UploadState {
            let modified = fs::metadata(&self.file).unwrap().modified().unwrap();
            let mut state = UploadState {
                state_id: Some(state_id(self.target())),
                local_file_path: Some(self.file.to_string_lossy().into_owned()),
                file_size: 4,
                last_write_utc: Some(time::format_utc(time::from_system(modified))),
                bucket_name: Some("bucket".to_owned()),
                object_key: Some("path/source.bin".to_owned()),
                upload_id: Some("upload-id".to_owned()),
                part_size: multipart::MIN_PART_SIZE as i64,
                content_type: Some("application/octet-stream".to_owned()),
                created_utc: Some(time::format_utc(time::now())),
                parts: None,
            };
            state.set_part(CompletedPart {
                part_number: 1,
                e_tag: Some("\"etag\"".to_owned()),
                size: 4,
            });
            state
        }
    }

    #[test]
    fn progress_round_trips() {
        let f = fixture();
        let state = f.state();
        f.store.save(&state).unwrap();
        let id = state_id(f.target());
        assert_eq!(f.store.load(&id, &f.log), Some(state.clone()));
        assert_eq!(state.completed_bytes(), 4);
        f.store.delete(&id);
        assert_eq!(f.store.load(&id, &f.log), None);
    }

    #[test]
    fn parts_are_replaced_and_sorted() {
        let mut state = UploadState::default();
        for (part_number, size) in [(3, 1), (1, 1), (3, 5)] {
            state.set_part(CompletedPart {
                part_number,
                e_tag: None,
                size,
            });
        }
        let parts: Vec<_> = state
            .parts()
            .iter()
            .map(|p| (p.part_number, p.size))
            .collect();
        assert_eq!(parts, [(1, 1), (3, 5)]);
    }

    #[test]
    fn damaged_progress_is_removed() {
        let f = fixture();
        fs::create_dir_all(f.directory.path().join("state")).unwrap();
        let path = f.store.path("x");
        for text in ["{", "{}", r#"{"uploadId":"u"}"#] {
            fs::write(&path, text).unwrap();
            assert_eq!(f.store.load("x", &f.log), None);
            assert!(!path.exists());
        }
    }

    #[test]
    fn only_an_unchanged_file_can_be_resumed() {
        let f = fixture();
        let state = f.state();
        assert_eq!(check_resumable(&state, f.target()), Ok(()));

        let other = Target {
            key: "other",
            ..f.target()
        };
        assert!(
            check_resumable(&state, other)
                .unwrap_err()
                .contains("object key changed")
        );

        let file = fs::File::options().write(true).open(&f.file).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        drop(file);
        assert!(
            check_resumable(&state, f.target())
                .unwrap_err()
                .contains("was modified")
        );

        fs::write(&f.file, [0; 9]).unwrap();
        assert!(
            check_resumable(&state, f.target())
                .unwrap_err()
                .contains("size changed")
        );

        fs::remove_file(&f.file).unwrap();
        assert!(
            check_resumable(&state, f.target())
                .unwrap_err()
                .contains("no longer exists")
        );
    }

    #[test]
    fn stale_progress_is_removed() {
        let f = fixture();
        f.store.save(&f.state()).unwrap();
        assert_eq!(f.store.remove_stale(30), 0);
        let path = f.store.path(&state_id(f.target()));
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        drop(file);
        assert_eq!(f.store.remove_stale(30), 1);
    }
}
