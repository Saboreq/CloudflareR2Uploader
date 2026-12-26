//! Buckets, objects and unfinished uploads, all in memory.

use std::collections::BTreeMap;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use md5::{Digest, Md5};

use crate::signature::hex;

#[derive(Clone, Debug)]
pub struct Object {
    pub data: Bytes,
    pub etag: String,
    pub modified: DateTime<Utc>,
    /// Content type, cache control and `x-amz-meta-` headers.
    pub headers: BTreeMap<String, String>,
}

impl Object {
    pub fn new(data: Bytes, headers: BTreeMap<String, String>) -> Self {
        Self {
            etag: etag(&data),
            data,
            modified: Utc::now(),
            headers,
        }
    }
}

pub fn etag(data: &[u8]) -> String {
    format!("\"{}\"", hex(&Md5::digest(data)))
}

#[derive(Debug)]
pub struct Upload {
    pub key: String,
    pub headers: BTreeMap<String, String>,
    pub parts: BTreeMap<u32, (Bytes, String)>,
}

#[derive(Debug, Default)]
pub struct Store {
    pub objects: BTreeMap<String, Object>,
    pub uploads: BTreeMap<String, Upload>,
    next_upload: u32,
}

impl Store {
    pub fn begin(&mut self, key: String, headers: BTreeMap<String, String>) -> String {
        self.next_upload += 1;
        let id = format!("fake-upload/{}+==", self.next_upload);
        let upload = Upload {
            key,
            headers,
            parts: BTreeMap::new(),
        };
        self.uploads.insert(id.clone(), upload);
        id
    }

    /// Joins the listed parts. Every part but the last needs at least 5 MiB, as on R2.
    pub fn complete(&mut self, id: &str, list: &[(u32, String)]) -> Result<String, &'static str> {
        let upload = self.uploads.get(id).ok_or("NoSuchUpload")?;
        if list.is_empty() {
            return Err("MalformedXML");
        }
        if !list.windows(2).all(|pair| pair[0].0 < pair[1].0) {
            return Err("InvalidPartOrder");
        }
        let mut data = Vec::new();
        let mut digests = Vec::new();
        for (index, (number, etag)) in list.iter().enumerate() {
            let (part, stored) = upload.parts.get(number).ok_or("InvalidPart")?;
            if stored.trim_matches('"') != etag.trim_matches('"') {
                return Err("InvalidPart");
            }
            if index + 1 < list.len() && part.len() < 5 * 1024 * 1024 {
                return Err("EntityTooSmall");
            }
            data.extend_from_slice(part);
            digests.extend_from_slice(&Md5::digest(part));
        }
        let upload = self.uploads.remove(id).expect("it was found above");
        let mut object = Object::new(data.into(), upload.headers);
        object.etag = format!("\"{}-{}\"", hex(&Md5::digest(&digests)), list.len());
        let etag = object.etag.clone();
        self.objects.insert(upload.key, object);
        Ok(etag)
    }
}
