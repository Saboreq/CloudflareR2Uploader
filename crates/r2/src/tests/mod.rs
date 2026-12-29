//! Behaviour against the local stand-in for R2.

mod browsing;
mod downloads;
mod proxy;
mod uploads;

use std::{path::PathBuf, sync::Arc};

use fake_r2::{ACCESS_KEY, BUCKET, FakeR2, SECRET_KEY};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uploader_core::{
    browser::Item,
    credentials::Credentials,
    logging::Log,
    settings::{BucketProfile, Settings},
};

use crate::{
    client::Connection,
    operations::{Plan, Progress},
};

const MIB: usize = 1024 * 1024;

struct Fixture {
    server: FakeR2,
    directory: TempDir,
    settings: Settings,
    log: Arc<Log>,
}

fn quiet(_: Progress) {}

fn never() -> CancellationToken {
    CancellationToken::new()
}

impl Fixture {
    async fn new() -> Self {
        let server = FakeR2::start(0).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut settings = Settings::fresh();
        settings.bucket_profiles = vec![BucketProfile {
            bucket_name: BUCKET.to_owned(),
            custom_endpoint: server.endpoint(),
            public_base_url: "https://cdn.example.com".to_owned(),
            ..BucketProfile::default()
        }];
        settings.multipart_threshold_mib = 8;
        settings.part_size_mib = 5;
        settings.retry_attempts = 3;
        settings.clean();
        let log = Arc::new(Log::new(directory.path().join("Logs"), 1));
        Self {
            server,
            directory,
            settings,
            log,
        }
    }

    fn connect(&self) -> Connection {
        self.connect_as(ACCESS_KEY, SECRET_KEY).unwrap()
    }

    fn connect_as(&self, id: &str, secret: &str) -> crate::error::Result<Connection> {
        let credentials = Credentials::new(id, secret);
        let profile = self.settings.active_profile();
        Connection::new(
            profile,
            &credentials,
            &self.settings,
            self.log.clone(),
            |_| None,
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// Names in a folder below the test directory, sorted.
    fn names(&self, folder: &str) -> Vec<String> {
        let (files, _) = uploader_core::paths::files_below(&self.path(folder));
        let relative =
            |file: &PathBuf| uploader_core::paths::relative_path(&self.path(folder), file);
        files.iter().map(relative).collect()
    }

    async fn plan(&self, items: &[Item]) -> Plan {
        self.connect().plan(items, &quiet, &never()).await.unwrap()
    }
}

fn folder(key: &str) -> Item {
    Item {
        key: key.to_owned(),
        name: key
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned(),
        is_folder: true,
        ..Item::default()
    }
}

impl Fixture {
    /// The object as the file list would show it.
    fn listed(&self, key: &str) -> Item {
        let object = self.server.object(key).unwrap();
        Item {
            key: key.to_owned(),
            name: key.rsplit('/').next().unwrap().to_owned(),
            is_folder: false,
            size: object.data.len() as u64,
            modified: Some(object.modified),
            etag: object.etag.trim_matches('"').to_owned(),
        }
    }
}

/// Contents that differ at every position, so that mixed-up parts are noticed.
fn pattern(length: usize) -> Vec<u8> {
    (0..length)
        .map(|i| (i ^ (i >> 8) ^ (i >> 16)) as u8)
        .collect()
}
