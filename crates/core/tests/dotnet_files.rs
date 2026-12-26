//! Reads files the released .NET app wrote, and writes files for it to read.
//!
//! `tests/dotnet` creates the fixtures (`write`) and checks the files written here (`verify`). CI runs
//! that check; it needs `DOTNET_CHECK_DIR`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use uploader_core::{
    activity::{self, Action, History, Outcome, Query},
    credentials::CredentialSet,
    logging::Log,
    manifest::Manifest,
    settings::{OverwriteBehavior, SettingsStore, SortColumn, SortDirection, Source, Theme},
    time,
    upload_state::{self, Target, UploadStateStore},
};

const FIRST_PROFILE: &str = "7f1c2b3a4d5e6f708192a3b4c5d6e7f8";
const SECOND_PROFILE: &str = "8e2d3c4b5a6f70819243b5c6d7e8f901";
const STATE_ID: &str = "200678ac57c51b883eaa94cf03c78f43";

fn fixture(name: &str) -> PathBuf {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    // The compiled test may run on another PC, with the fixtures next to it.
    let folder = std::env::var_os("FIXTURES_DIR").map_or(PathBuf::from(folder), PathBuf::from);
    folder.join(name)
}

fn log() -> (tempfile::TempDir, Log) {
    let directory = tempfile::tempdir().unwrap();
    let log = Log::new(directory.path(), 1);
    (directory, log)
}

/// The JSON as data, so that spacing and escaping do not matter.
fn json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn settings_keep_every_value() {
    let (directory, log) = log();
    let store = SettingsStore::new(directory.path().join("settings.json"));
    fs::copy(fixture("settings-v2.json"), store.path()).unwrap();
    let (mut settings, source) = store.load(&log);
    assert_eq!(source, Source::File);

    assert_eq!(settings.active_profile().id, SECOND_PROFILE);
    assert_eq!(
        settings.active_profile().custom_endpoint,
        "https://s3.example.com"
    );
    assert_eq!(settings.key_prefix, "assets/ścieżka");
    assert_eq!(
        settings.sort(),
        (SortColumn::Size, SortDirection::Descending)
    );
    assert_eq!(settings.overwrite_behavior(), OverwriteBehavior::Rename);
    assert_eq!(settings.theme(), Theme::System);
    assert!(!settings.verify_etag_after_upload);

    // Loading and saving changes nothing at all.
    store.save(&mut settings).unwrap();
    assert_eq!(json(store.path()), json(&fixture("settings-v2.json")));
}

#[test]
fn state_ids_are_the_same() {
    for line in fs::read_to_string(fixture("state-ids.txt"))
        .unwrap()
        .lines()
    {
        let (path, expected) = line.trim_start_matches('\u{FEFF}').split_once('|').unwrap();
        let target = Target {
            file: Path::new(path),
            bucket: "storage",
            key: "assets/Źródło.bin",
        };
        assert_eq!(upload_state::state_id(target), expected, "{path}");
    }
}

#[test]
fn upload_progress_keeps_every_value() {
    let (directory, log) = log();
    let name = format!("{STATE_ID}.json");
    fs::copy(fixture("state").join(&name), directory.path().join(&name)).unwrap();
    let store = UploadStateStore::new(directory.path());
    let state = store.load(STATE_ID, &log).unwrap();
    assert_eq!(state.completed_bytes(), 16 * 1024 * 1024);
    assert_eq!(state.parts()[1].e_tag.as_deref(), Some("\"etag-2\""));
    store.save(&state).unwrap();
    assert_eq!(
        json(&directory.path().join(&name)),
        json(&fixture("state").join(&name))
    );
}

#[test]
fn activity_keeps_every_value() {
    let (directory, log) = log();
    let path = directory.path().join("activity.jsonl");
    let records = History::new(fixture("activity.jsonl"))
        .query(&Query::default())
        .unwrap();
    assert_eq!(records.len(), 11);
    let upload = records.last().unwrap();
    assert_eq!(
        (upload.action, upload.outcome),
        (Action::Upload, Outcome::Success)
    );
    assert_eq!(upload.size, Some(5_000_000_000));
    assert_eq!(
        upload.time,
        time::parse_utc("2026-08-04T13:15:04.1234567Z").unwrap()
    );

    let history = History::new(&path);
    for record in records.iter().rev() {
        history.record(record.clone(), &log);
    }
    let lines = |path: &Path| -> Vec<serde_json::Value> {
        let text = fs::read_to_string(path).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    assert_eq!(lines(&path), lines(&fixture("activity.jsonl")));

    let oldest_first: Vec<_> = records.into_iter().rev().collect();
    let expected = fs::read_to_string(fixture("activity.csv")).unwrap();
    assert_eq!(
        activity::to_csv(&oldest_first),
        expected.trim_start_matches('\u{FEFF}')
    );
}

#[test]
fn credential_layouts_are_the_same() {
    let bytes = fs::read(fixture("credentials-profiles.plain")).unwrap();
    let set = CredentialSet::decode(&bytes, "").unwrap();
    assert_eq!(
        set.get(FIRST_PROFILE).unwrap().secret_access_key,
        "made-up-secret-zażółć"
    );
    assert_eq!(
        set.get(SECOND_PROFILE).unwrap().access_key_id,
        "made-up-id-2"
    );
    assert_eq!(set.encode().as_slice(), bytes);

    let single = fs::read(fixture("credentials-single.plain")).unwrap();
    let single = CredentialSet::decode(&single, FIRST_PROFILE).unwrap();
    assert_eq!(single.get(FIRST_PROFILE), set.get(FIRST_PROFILE));
}

#[test]
fn the_signed_manifest_bytes_are_the_same() {
    let manifest = Manifest::parse(&fs::read(fixture("manifest.json")).unwrap()).unwrap();
    let expected = fs::read(fixture("manifest.payload")).unwrap();
    assert_eq!(manifest.payload().unwrap(), expected);
    assert_eq!(manifest.signature_bytes().unwrap().len(), 384);
}

/// Loads each fixture and writes it back with this code, for the .NET app to check.
#[test]
fn files_for_dotnet_are_written() {
    let Some(folder) = std::env::var_os("DOTNET_CHECK_DIR").map(PathBuf::from) else {
        return;
    };
    let (_directory, log) = log();
    let (mut settings, _) = SettingsStore::new(fixture("settings-v2.json")).load(&log);
    let store = SettingsStore::new(folder.join("settings.json"));
    store.save(&mut settings).unwrap();

    let state = UploadStateStore::new(fixture("state"))
        .load(STATE_ID, &log)
        .unwrap();
    UploadStateStore::new(folder.join("state"))
        .save(&state)
        .unwrap();

    let _ = fs::remove_file(folder.join("activity.jsonl"));
    let history = History::new(folder.join("activity.jsonl"));
    for record in History::new(fixture("activity.jsonl"))
        .query(&Query::default())
        .unwrap()
    {
        history.record(record, &log);
    }
}
