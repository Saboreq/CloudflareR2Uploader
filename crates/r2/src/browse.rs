//! Lists objects, reads their properties and checks the connection.

use std::{collections::BTreeMap, time::Duration};

use aws_sdk_s3::primitives::DateTime as SdkDateTime;
use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;
use uploader_core::browser::Item;

use crate::{
    client::Connection,
    error::{Error, Result},
};

const PAGE_SIZE: i32 = 250;
/// The most that R2 sends at once.
const LARGE_PAGE_SIZE: i32 = 1000;
const TEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub items: Vec<Item>,
    pub next: Option<String>,
}

/// What R2 stores about one object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub etag: String,
    pub content_type: String,
    pub cache_control: String,
    pub content_disposition: String,
    pub content_encoding: String,
    pub content_language: String,
    pub expires: String,
    pub version_id: String,
    pub storage_class: String,
    pub checksums: Vec<(&'static str, String)>,
    /// Metadata the uploader added, by name.
    pub custom: BTreeMap<String, String>,
}

pub(crate) fn to_utc(time: Option<&SdkDateTime>) -> Option<DateTime<Utc>> {
    let time = time?;
    DateTime::from_timestamp(time.secs(), time.subsec_nanos())
}

pub(crate) fn bare_etag(etag: Option<&str>) -> String {
    etag.unwrap_or_default().trim().trim_matches('"').to_owned()
}

impl Connection {
    /// Reads one page of a folder. `prefix` is used exactly as given, because keys may contain spaces
    /// and empty segments.
    pub async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Page> {
        self.list_page(prefix, token, PAGE_SIZE, cancel).await
    }

    /// Like `list`, with large pages for callers that read all of them.
    pub async fn list_many(
        &self,
        prefix: &str,
        token: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Page> {
        self.list_page(prefix, token, LARGE_PAGE_SIZE, cancel).await
    }

    async fn list_page(
        &self,
        prefix: &str,
        token: Option<&str>,
        size: i32,
        cancel: &CancellationToken,
    ) -> Result<Page> {
        let response = self
            .retry("Browser.List", cancel, async || {
                let request = self
                    .client
                    .list_objects_v2()
                    .bucket(self.bucket())
                    .prefix(prefix)
                    .delimiter("/")
                    .max_keys(size)
                    .set_continuation_token(token.map(str::to_owned));
                Ok(request.send().await?)
            })
            .await?;

        // A folder whose name is empty shows as a slash, so that it can still be opened.
        let name = |key: &str| {
            let name = key.strip_prefix(prefix).unwrap_or(key);
            let name = name.strip_suffix('/').unwrap_or(name);
            if name.is_empty() { "/" } else { name }.to_owned()
        };
        let folders = response
            .common_prefixes()
            .iter()
            .filter_map(|folder| folder.prefix())
            .map(|key| Item {
                key: key.to_owned(),
                name: name(key),
                is_folder: true,
                ..Item::default()
            });
        let files = response.contents().iter().filter_map(|object| {
            // The object named like the folder itself only marks that the folder exists.
            let key = object.key().filter(|key| *key != prefix)?;
            Some(Item {
                key: key.to_owned(),
                name: name(key),
                is_folder: false,
                size: object.size().unwrap_or(0).max(0) as u64,
                modified: to_utc(object.last_modified()),
                etag: bare_etag(object.e_tag()),
            })
        });
        Ok(Page {
            items: folders.chain(files).collect(),
            next: response
                .next_continuation_token()
                .filter(|_| response.is_truncated() == Some(true))
                .map(str::to_owned),
        })
    }

    pub async fn details(&self, key: &str, cancel: &CancellationToken) -> Result<Details> {
        let head = self
            .retry("Browser.Details", cancel, async || {
                let request = self.client.head_object().bucket(self.bucket()).key(key);
                Ok(request.send().await?)
            })
            .await?;
        let text = |value: Option<&str>| value.unwrap_or_default().to_owned();
        let checksums = [
            ("CRC32", head.checksum_crc32()),
            ("CRC32C", head.checksum_crc32_c()),
            ("CRC64NVME", head.checksum_crc64_nvme()),
            ("SHA1", head.checksum_sha1()),
            ("SHA256", head.checksum_sha256()),
        ];
        Ok(Details {
            size: head.content_length().unwrap_or(0).max(0) as u64,
            modified: to_utc(head.last_modified()),
            etag: bare_etag(head.e_tag()),
            content_type: text(head.content_type()),
            cache_control: text(head.cache_control()),
            content_disposition: text(head.content_disposition()),
            content_encoding: text(head.content_encoding()),
            content_language: text(head.content_language()),
            expires: text(head.expires_string()),
            version_id: text(head.version_id()),
            storage_class: text(head.storage_class().map(|class| class.as_str())),
            checksums: checksums
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?.to_owned())))
                .collect(),
            custom: head
                .metadata()
                .into_iter()
                .flatten()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        })
    }

    /// Reads one entry to prove that the bucket exists and the credentials work.
    pub async fn test(&self, cancel: &CancellationToken) -> Result<()> {
        let request = self
            .client
            .list_objects_v2()
            .bucket(self.bucket())
            .max_keys(1);
        let result = tokio::select! {
            () = cancel.cancelled() => return Err(Error::Cancelled),
            result = tokio::time::timeout(TEST_TIMEOUT, request.send()) => result,
        };
        let result = match result {
            Ok(result) => result.map(|_| ()).map_err(Error::from),
            Err(_) => Err(Error::Timeout(
                "The connection test took too long.".to_owned(),
            )),
        };
        match &result {
            Ok(()) => self.log.info(
                "Connection.Test",
                &format!(
                    "Connected to bucket '{}' at {}.",
                    self.bucket(),
                    self.host()
                ),
            ),
            Err(error) => self.log.warning("Connection.Test", &error.to_string()),
        }
        result
    }
}
