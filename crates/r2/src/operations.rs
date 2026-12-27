//! Changes objects on R2: delete, copy, move and new folders. Large jobs are planned first, so that the
//! user can be asked with true numbers.

use std::collections::{HashMap, HashSet};

use aws_sdk_s3::{
    primitives::ByteStream,
    types::{CompletedMultipartUpload, CompletedPart, Delete, ObjectIdentifier},
};
use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;
use uploader_core::{browser::Item, logging, multipart, object_key};

use crate::{
    browse::{bare_etag, to_utc},
    client::Connection,
    error::{Error, Result},
};

const PAGE_SIZE: i32 = 1000;
/// Up to this many selected objects are looked at again before something is done with them.
const MOST_CHECKED: usize = 100;
const DELETE_BATCH: usize = 1000;
/// Larger objects have to be copied in parts.
const SINGLE_COPY_LIMIT: u64 = 5 * multipart::GIB - 5 * multipart::MIB;
const MAX_COPY_NAMES: u32 = 999;

/// One object that a job will handle.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub etag: String,
    /// The path for a download: the name of the selected folder and everything below it.
    pub relative: String,
}

impl Entry {
    /// An empty object that only marks a folder.
    pub fn is_folder_marker(&self) -> bool {
        self.key.ends_with('/') && self.size == 0
    }
}

/// Everything a selection really contains.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Sorted by key.
    pub entries: Vec<Entry>,
    pub selected_folders: usize,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub done: usize,
    /// Zero while it is not known.
    pub total: usize,
    pub bytes: u64,
    pub total_bytes: u64,
    /// The object being handled.
    pub current: String,
}

pub type Report<'a> = &'a (dyn Fn(Progress) + Send + Sync);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub key: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deleted {
    pub count: usize,
    pub failures: Vec<Failure>,
    pub cancelled: bool,
}

impl Connection {
    async fn everything_below(
        &self,
        prefix: &str,
        cancel: &CancellationToken,
        mut on_page: impl FnMut(usize),
    ) -> Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let page = self
                .retry("ListObjects", cancel, async || {
                    let request = self.client.list_objects_v2();
                    let request = request
                        .bucket(self.bucket())
                        .prefix(prefix)
                        .max_keys(PAGE_SIZE)
                        .set_continuation_token(token.clone());
                    Ok(request.send().await?)
                })
                .await?;
            entries.extend(page.contents().iter().filter_map(|object| {
                Some(Entry {
                    key: object.key()?.to_owned(),
                    size: object.size().unwrap_or(0).max(0) as u64,
                    modified: to_utc(object.last_modified()),
                    etag: bare_etag(object.e_tag()),
                    relative: String::new(),
                })
            }));
            on_page(entries.len());
            token = page.next_continuation_token().map(str::to_owned);
            if page.is_truncated() != Some(true) || token.is_none() {
                return Ok(entries);
            }
        }
    }

    /// Finds every object in the selection. Folder keys are used exactly as listed: shortening them
    /// could take in other objects.
    pub async fn plan(
        &self,
        selection: &[Item],
        report: Report<'_>,
        cancel: &CancellationToken,
    ) -> Result<Plan> {
        let is_small = selection.len() <= MOST_CHECKED;
        self.find(selection, is_small, report, cancel).await
    }

    async fn find(
        &self,
        selection: &[Item],
        look_again: bool,
        report: Report<'_>,
        cancel: &CancellationToken,
    ) -> Result<Plan> {
        let mut plan = Plan::default();
        let mut seen = HashSet::new();
        for item in selection {
            if !item.is_folder {
                if seen.insert(item.key.clone())
                    && let Some(entry) = self.current(item, look_again, cancel).await?
                {
                    plan.entries.push(entry);
                }
                continue;
            }
            if item.key.is_empty() {
                return Err(Error::invalid("The whole bucket cannot be selected."));
            }
            plan.selected_folders += 1;
            let before = plan.entries.len();
            let found = self
                .everything_below(&item.key, cancel, |count| {
                    report(Progress {
                        done: before + count,
                        current: item.key.clone(),
                        ..Progress::default()
                    });
                })
                .await?;
            for mut entry in found {
                if seen.insert(entry.key.clone()) {
                    entry.relative = format!("{}/{}", item.name, &entry.key[item.key.len()..]);
                    plan.entries.push(entry);
                }
            }
        }
        plan.entries.sort_by(|a, b| a.key.cmp(&b.key));
        plan.total_bytes = plan.entries.iter().map(|entry| entry.size).sum();
        Ok(plan)
    }

    /// A listed object as it is now. The list may be old, and an object may be gone. A large selection is
    /// taken as listed, because this needs a request for each object.
    async fn current(
        &self,
        item: &Item,
        ask: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Entry>> {
        let mut entry = Entry {
            key: item.key.clone(),
            size: item.size,
            modified: item.modified,
            etag: item.etag.clone(),
            relative: item.name.clone(),
        };
        if ask {
            match self.details(&item.key, cancel).await {
                Ok(details) => {
                    entry.size = details.size;
                    entry.modified = details.modified;
                    entry.etag = details.etag;
                }
                Err(error) if error.is_not_found() => return Ok(None),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                // The operation itself will tell what is wrong.
                Err(_) => {}
            }
        }
        Ok(Some(entry))
    }

    /// Deletes exactly the planned objects, not what was added since.
    pub async fn delete(
        &self,
        plan: &Plan,
        report: Report<'_>,
        cancel: &CancellationToken,
    ) -> Result<Deleted> {
        let mut result = Deleted::default();
        for batch in plan.entries.chunks(DELETE_BATCH) {
            let keys: Vec<&str> = batch.iter().map(|entry| entry.key.as_str()).collect();
            if cancel.is_cancelled() {
                result.cancelled = true;
                break;
            }
            // A batch that was sent is not interrupted, because nobody could tell what it deleted.
            let failures = match self.delete_keys(&keys, &CancellationToken::new()).await {
                // Earlier batches are gone already, so this must not hide their number.
                Err(error) => {
                    let message = error.explain().to_string();
                    let failure = |key: &&str| Failure {
                        key: (*key).to_owned(),
                        message: message.clone(),
                    };
                    keys.iter().map(failure).collect()
                }
                Ok(failures) => failures,
            };
            result.count += batch.len() - failures.len();
            result.failures.extend(failures);
            report(Progress {
                done: result.count + result.failures.len(),
                total: plan.entries.len(),
                current: batch
                    .last()
                    .map(|entry| entry.key.clone())
                    .unwrap_or_default(),
                ..Progress::default()
            });
        }
        self.log.info(
            "Browser.Delete",
            &format!(
                "bucket={} deleted={} failed={}",
                self.bucket(),
                result.count,
                result.failures.len()
            ),
        );
        Ok(result)
    }

    async fn delete_keys(&self, keys: &[&str], cancel: &CancellationToken) -> Result<Vec<Failure>> {
        let objects = keys
            .iter()
            .map(|key| ObjectIdentifier::builder().key(*key).build())
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| Error::invalid(error.to_string()))?;
        let delete = Delete::builder()
            .set_objects(Some(objects))
            .quiet(true)
            .build();
        let delete = delete.map_err(|error| Error::invalid(error.to_string()))?;
        let response = self
            .retry("DeleteObjects", cancel, async || {
                let request = self.client.delete_objects().bucket(self.bucket());
                Ok(request.delete(delete.clone()).send().await?)
            })
            .await?;
        Ok(response
            .errors()
            .iter()
            .map(|error| Failure {
                key: error.key().unwrap_or_default().to_owned(),
                message: logging::sanitize(
                    error
                        .message()
                        .or(error.code())
                        .unwrap_or("R2 gave no reason."),
                ),
            })
            .collect())
    }

    /// Copies an object or folder to `destination`, which is a full key or prefix. A move deletes the
    /// source only after every copy was checked and nothing in the source has changed.
    pub async fn copy(
        &self,
        item: &Item,
        destination: &str,
        delete_source: bool,
        report: Report<'_>,
        cancel: &CancellationToken,
    ) -> Result<usize> {
        if item.is_folder && object_key::is_same_or_inside(&item.key, destination) {
            return Err(Error::invalid(
                "A folder cannot be copied or moved into itself or a folder inside it.",
            ));
        }
        if item.key == destination {
            return Err(Error::invalid(
                "The source and the destination are the same.",
            ));
        }
        let plan = self
            // As listed, so that an object that changed meanwhile is noticed and not moved.
            .find(std::slice::from_ref(item), false, report, cancel)
            .await?;
        for (index, entry) in plan.entries.iter().enumerate() {
            report(Progress {
                done: index,
                total: plan.entries.len(),
                current: entry.key.clone(),
                total_bytes: plan.total_bytes,
                ..Progress::default()
            });
            let target = format!("{destination}{}", &entry.key[item.key.len()..]);
            self.copy_one(entry, &target, cancel).await?;
        }
        if delete_source {
            self.check_source_unchanged(item, &plan, cancel).await?;
            let deleted = self.delete(&plan, report, cancel).await?;
            if deleted.cancelled {
                return Err(Error::Cancelled);
            }
            if let Some(failure) = deleted.failures.first() {
                return Err(Error::invalid(format!(
                    "Everything was copied, but {} object(s) could not be removed from the old place. {}",
                    deleted.failures.len(),
                    failure.message
                )));
            }
        }
        self.log.info(
            if delete_source {
                "Browser.Move"
            } else {
                "Browser.Copy"
            },
            &format!(
                "bucket={} source={} destination={destination}",
                self.bucket(),
                item.key
            ),
        );
        Ok(plan.entries.len())
    }

    fn copy_source(&self, key: &str) -> String {
        object_key::encode_for_url(&format!("{}/{key}", self.bucket()))
    }

    async fn copy_one(
        &self,
        entry: &Entry,
        target: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if entry.size <= SINGLE_COPY_LIMIT {
            self.retry("CopyObject", cancel, async || {
                let request = self.client.copy_object().bucket(self.bucket());
                let request = request
                    .key(target)
                    .copy_source(self.copy_source(&entry.key))
                    .copy_source_if_match(format!("\"{}\"", entry.etag));
                request.send().await?;
                Ok(())
            })
            .await?;
        } else {
            self.copy_in_parts(entry, target, cancel).await?;
        }
        let copy = self.details(target, cancel).await?;
        if copy.size == entry.size {
            Ok(())
        } else {
            Err(Error::invalid(
                "The copy does not have the size of its source. The source was kept.",
            ))
        }
    }

    pub(crate) async fn copy_in_parts(
        &self,
        entry: &Entry,
        target: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let source = self.details(&entry.key, cancel).await?;
        let some = |text: String| Some(text).filter(|text| !text.is_empty());
        let request = self.client.create_multipart_upload();
        let created = request
            .bucket(self.bucket())
            .key(target)
            .set_content_type(some(source.content_type))
            .set_cache_control(some(source.cache_control))
            .set_content_disposition(some(source.content_disposition))
            .set_content_encoding(some(source.content_encoding))
            .set_content_language(some(source.content_language))
            .set_metadata(Some(source.custom.into_iter().collect::<HashMap<_, _>>()))
            .send()
            .await?;
        let upload_id = created.upload_id().unwrap_or_default().to_owned();
        let result = self.copy_parts(entry, target, &upload_id, cancel).await;
        if result.is_err() {
            self.abort_multipart(target, &upload_id).await;
        }
        result
    }

    async fn copy_parts(
        &self,
        entry: &Entry,
        target: &str,
        upload_id: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let part_size = multipart::part_size(entry.size, self.part_size)
            .map_err(|error| Error::invalid(error.to_string()))?;
        let mut parts = Vec::new();
        for number in 1..=multipart::part_count(entry.size, part_size) as u32 {
            let (offset, length) = multipart::part_range(number, part_size, entry.size);
            let etag = self
                .retry("UploadPartCopy", cancel, async || {
                    let request = self.client.upload_part_copy().bucket(self.bucket());
                    let response = request
                        .key(target)
                        .upload_id(upload_id)
                        .part_number(number as i32)
                        .copy_source(self.copy_source(&entry.key))
                        .copy_source_if_match(format!("\"{}\"", entry.etag))
                        .copy_source_range(format!("bytes={offset}-{}", offset + length - 1))
                        .send()
                        .await?;
                    let part = response.copy_part_result();
                    Ok(part.and_then(|part| part.e_tag()).map(str::to_owned))
                })
                .await?;
            let part = CompletedPart::builder()
                .part_number(number as i32)
                .set_e_tag(etag);
            parts.push(part.build());
        }
        let parts = CompletedMultipartUpload::builder()
            .set_parts(Some(parts))
            .build();
        self.retry("CompleteMultipartUpload", cancel, async || {
            let request = self
                .client
                .complete_multipart_upload()
                .bucket(self.bucket());
            let request = request.key(target).upload_id(upload_id);
            request.multipart_upload(parts.clone()).send().await?;
            Ok(())
        })
        .await
    }

    async fn check_source_unchanged(
        &self,
        item: &Item,
        plan: &Plan,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let current: Vec<(String, u64, String)> = if item.is_folder {
            let entries = self.everything_below(&item.key, cancel, |_| {}).await?;
            entries
                .into_iter()
                .map(|e| (e.key, e.size, e.etag))
                .collect()
        } else {
            let details = self.details(&item.key, cancel).await?;
            vec![(item.key.clone(), details.size, details.etag)]
        };
        let is_known = |(key, size, etag): &(String, u64, String)| {
            let index = plan.entries.binary_search_by(|entry| entry.key.cmp(key));
            index.is_ok_and(|index| {
                let entry = &plan.entries[index];
                entry.size == *size && entry.etag == *etag
            })
        };
        if current.len() == plan.entries.len() && current.iter().all(is_known) {
            Ok(())
        } else {
            Err(Error::invalid(
                "The source changed while it was being moved. The copy was kept, and nothing was deleted.",
            ))
        }
    }

    /// True if a file or a folder with this name exists.
    pub async fn name_exists(
        &self,
        key_or_prefix: &str,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let key = key_or_prefix.trim_end_matches('/');
        match self.details(key, cancel).await {
            Ok(_) => return Ok(true),
            Err(error) if error.is_not_found() => {}
            Err(error) => return Err(error),
        }
        let page = self
            .retry("ListObjects", cancel, async || {
                let request = self.client.list_objects_v2().bucket(self.bucket());
                Ok(request.prefix(format!("{key}/")).max_keys(1).send().await?)
            })
            .await?;
        Ok(!page.contents().is_empty())
    }

    /// The destination itself if it is free, else the first free "name - Copy".
    pub async fn free_copy_name(
        &self,
        destination: &str,
        is_folder: bool,
        cancel: &CancellationToken,
    ) -> Result<String> {
        if !self.name_exists(destination, cancel).await? {
            return Ok(destination.to_owned());
        }
        for index in 1..=MAX_COPY_NAMES {
            let candidate = object_key::with_copy_suffix(destination, is_folder, index);
            if !self.name_exists(&candidate, cancel).await? {
                return Ok(candidate);
            }
        }
        Err(Error::invalid("No free name was found for the copy."))
    }

    pub async fn create_folder(&self, prefix: &str, cancel: &CancellationToken) -> Result<()> {
        let folder = prefix.trim_end_matches('/');
        // A name that cannot be used is refused, because changing it would create the folder elsewhere.
        object_key::validate(folder).map_err(Error::Invalid)?;
        let key = format!("{folder}/");
        if self.name_exists(&key, cancel).await? {
            return Err(Error::invalid(
                "A file or folder with that name already exists here.",
            ));
        }
        self.retry("CreateFolder", cancel, async || {
            let request = self.client.put_object().bucket(self.bucket()).key(&key);
            let request = request
                .content_type("application/x-directory")
                .body(ByteStream::from_static(b""));
            request.send().await?;
            Ok(())
        })
        .await
    }
}
