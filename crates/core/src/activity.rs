//! The activity history in `activity.jsonl`, one JSON object per line.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::{LazyLock, Mutex, MutexGuard},
};

use chrono::{
    DateTime, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeDelta, TimeZone, Utc,
};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};

use crate::{
    atomic_file,
    logging::{self, Log},
    settings::{new_id, stored_enum},
    text, time,
};

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 5000;
const MAX_LINE: usize = 8 * 1024;

stored_enum!(Action {
    Upload = 0,
    Download = 1,
    Delete = 2,
    Rename = 3,
    Move = 4,
    Copy = 5,
    NewFolder = 6,
    PublicLink = 7,
    TemporaryLink = 8,
    Connection = 9,
    Update = 10,
});
stored_enum!(Outcome {
    Success = 0,
    Failed = 1,
    Cancelled = 2,
    Skipped = 3,
    Copied = 4,
    Created = 5,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Uploads,
    Downloads,
    Changes,
    Other,
}

impl Action {
    pub fn category(self) -> Category {
        match self {
            Self::Upload => Category::Uploads,
            Self::Download => Category::Downloads,
            Self::Delete | Self::Rename | Self::Move | Self::Copy | Self::NewFolder => {
                Category::Changes
            }
            Self::PublicLink | Self::TemporaryLink | Self::Connection | Self::Update => {
                Category::Other
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: String,
    pub time: DateTime<Utc>,
    pub action: Action,
    pub outcome: Outcome,
    pub target: String,
    pub secondary_target: String,
    pub bucket: String,
    pub profile_id: String,
    pub size: Option<u64>,
    pub duration_ms: Option<u64>,
    pub error_code: String,
    pub error_message: String,
    pub correlation_id: String,
}

impl Record {
    pub fn new(action: Action, outcome: Outcome, target: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            time: time::now(),
            action,
            outcome,
            target: target.into(),
            secondary_target: String::new(),
            bucket: String::new(),
            profile_id: String::new(),
            size: None,
            duration_ms: None,
            error_code: String::new(),
            error_message: String::new(),
            correlation_id: String::new(),
        }
    }

    /// Removes secrets and limits every field. Nothing is stored without this.
    fn sanitized(self) -> Self {
        let id = clean(&self.id, 64);
        Self {
            id: if id.is_empty() { new_id() } else { id },
            target: clean_target(&self.target),
            secondary_target: clean_target(&self.secondary_target),
            bucket: clean(&self.bucket, 128),
            profile_id: clean(&self.profile_id, 64),
            error_code: clean(&self.error_code, 64),
            error_message: clean(&self.error_message, 400),
            correlation_id: clean(&self.correlation_id, 64),
            ..self
        }
    }
}

/// The JSON fields, in the order the .NET app writes them.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct Line {
    id: Option<String>,
    timestamp_utc: Option<String>,
    action: i32,
    result: i32,
    target: Option<String>,
    secondary_target: Option<String>,
    bucket: Option<String>,
    profile_id: Option<String>,
    size_bytes: Option<i64>,
    duration_ms: Option<i64>,
    error_code: Option<String>,
    error_message: Option<String>,
    correlation_id: Option<String>,
}

impl From<&Record> for Line {
    fn from(record: &Record) -> Self {
        Self {
            id: Some(record.id.clone()),
            timestamp_utc: Some(time::format_utc(record.time)),
            action: record.action.stored(),
            result: record.outcome.stored(),
            target: Some(record.target.clone()),
            secondary_target: Some(record.secondary_target.clone()),
            bucket: Some(record.bucket.clone()),
            profile_id: Some(record.profile_id.clone()),
            size_bytes: record.size.and_then(|size| size.try_into().ok()),
            duration_ms: record.duration_ms.and_then(|ms| ms.try_into().ok()),
            error_code: Some(record.error_code.clone()),
            error_message: Some(record.error_message.clone()),
            correlation_id: Some(record.correlation_id.clone()),
        }
    }
}

fn parse_line(line: &str) -> Option<Record> {
    if text::utf16_len(line) > MAX_LINE {
        return None;
    }
    let line: Line = serde_json::from_str(line).ok()?;
    Some(Record {
        id: line.id.filter(|id| !id.is_empty())?,
        time: time::parse_utc(&line.timestamp_utc?)?,
        action: Action::from_stored(line.action)?,
        outcome: Outcome::from_stored(line.result)?,
        target: line.target.unwrap_or_default(),
        secondary_target: line.secondary_target.unwrap_or_default(),
        bucket: line.bucket.unwrap_or_default(),
        profile_id: line.profile_id.unwrap_or_default(),
        size: line.size_bytes.and_then(|size| size.try_into().ok()),
        duration_ms: line.duration_ms.and_then(|ms| ms.try_into().ok()),
        error_code: line.error_code.unwrap_or_default(),
        error_message: line.error_message.unwrap_or_default(),
        correlation_id: line.correlation_id.unwrap_or_default(),
    })
}

static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bcredential\s*=\s*[^\s,;&"']+"#).expect("the pattern is valid")
});
static ALGORITHM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bAWS4-HMAC-SHA256\b").expect("the pattern is valid"));

/// Drops the query and fragment of links, which may hold a signature.
fn clean_target(value: &str) -> String {
    let lower = value.get(..8).unwrap_or(value).to_ascii_lowercase();
    let is_link = lower.starts_with("http://") || lower.starts_with("https://");
    let end = if is_link {
        value.find(['?', '#'])
    } else {
        None
    };
    clean(&value[..end.unwrap_or(value.len())], 512)
}

fn clean(value: &str, max: usize) -> String {
    let value = logging::sanitize(value);
    let value = CREDENTIAL.replace_all(&value, "Credential=<redacted>");
    let value = ALGORITHM.replace_all(&value, "<redacted>");
    let mut result = String::new();
    for c in value.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if c != ' ' || !(result.is_empty() || result.ends_with(' ')) {
            result.push(c);
        }
    }
    text::truncate_utf16(&result, max).trim_end().to_owned()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub category: Option<Category>,
    /// Takes the place of `category`.
    pub errors_only: bool,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub search: String,
}

impl Query {
    pub fn matches(&self, record: &Record) -> bool {
        let in_category = if self.errors_only {
            record.outcome == Outcome::Failed
        } else {
            self.category
                .is_none_or(|category| record.action.category() == category)
        };
        let needle = self.search.trim();
        in_category
            && self.from.is_none_or(|from| record.time >= from)
            && self.to.is_none_or(|to| record.time <= to)
            && (needle.is_empty()
                || [
                    &record.target,
                    &record.secondary_target,
                    &record.bucket,
                    &record.error_code,
                    &record.error_message,
                ]
                .iter()
                .any(|field| text::contains_ignore_case(field, needle)))
    }
}

/// The start of the first of the last `days` days in this time zone. One day means today.
pub fn start_of_days(days: u32) -> DateTime<Utc> {
    start_of_days_at(&Local::now(), days)
}

fn start_of_days_at<Z: TimeZone>(now: &DateTime<Z>, days: u32) -> DateTime<Utc> {
    let today = now.date_naive();
    let first = today.checked_sub_days(Days::new(u64::from(days.saturating_sub(1))));
    let midnight = first.unwrap_or(today).and_time(NaiveTime::MIN);
    // Where the clocks change at midnight, that time does not exist, and the day starts an hour later.
    let start = [midnight, midnight + TimeDelta::hours(1)]
        .iter()
        .find_map(|time| now.timezone().from_local_datetime(time).earliest());
    start.map_or_else(|| midnight.and_utc(), |start| start.with_timezone(&Utc))
}

/// The records of one day in this time zone.
#[derive(Debug, PartialEq)]
pub struct Day {
    pub date: NaiveDate,
    /// 0 is today, 1 is yesterday.
    pub days_ago: i64,
    /// With their local times.
    pub records: Vec<(NaiveDateTime, Record)>,
}

/// Splits sorted records into days, in the same order.
pub fn by_day(records: Vec<Record>) -> Vec<Day> {
    by_day_at(records, &Local::now())
}

fn by_day_at<Z: TimeZone>(records: Vec<Record>, now: &DateTime<Z>) -> Vec<Day> {
    let zone = now.timezone();
    let today = now.date_naive();
    let mut days: Vec<Day> = Vec::new();
    // Windows takes long to look up the time zone. It changes at most every quarter of an hour, and most
    // records are close together.
    let mut known = None;
    for record in records {
        let quarter = record.time.timestamp().div_euclid(15 * 60);
        let offset = match known {
            Some((known, offset)) if known == quarter => offset,
            _ => zone
                .offset_from_utc_datetime(&record.time.naive_utc())
                .fix(),
        };
        known = Some((quarter, offset));
        let time = record.time.naive_utc() + offset;
        match days.last_mut() {
            Some(day) if day.date == time.date() => day.records.push((time, record)),
            _ => days.push(Day {
                date: time.date(),
                days_ago: (today - time.date()).num_days(),
                records: vec![(time, record)],
            }),
        }
    }
    days
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub events: usize,
    /// Everything that did not fail, as in 1.x.
    pub succeeded: usize,
    pub failed: usize,
    pub transferred: u64,
}

pub fn summarize<'a>(records: impl IntoIterator<Item = &'a Record>) -> Summary {
    let mut summary = Summary::default();
    for record in records {
        summary.events += 1;
        if record.outcome == Outcome::Failed {
            summary.failed += 1;
        } else {
            summary.succeeded += 1;
        }
        if matches!(record.action, Action::Upload | Action::Download) {
            summary.transferred += record.size.unwrap_or(0);
        }
    }
    summary
}

pub struct History {
    path: PathBuf,
    lock: Mutex<()>,
}

impl History {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Appends a record and returns it as stored. A failure is logged and never stops the work it
    /// describes.
    pub fn record(&self, record: Record, log: &Log) -> Record {
        let record = record.sanitized();
        let _guard = self.lock();
        if let Err(error) = self.append(&record) {
            log.warning(
                "Activity.Record",
                &format!("An entry was not written: {error}"),
            );
        } else if let Err(error) = self.compact() {
            log.warning(
                "Activity.Compact",
                &format!("The history was not shortened: {error}"),
            );
        }
        record
    }

    fn append(&self, record: &Record) -> io::Result<()> {
        if let Some(directory) = self.path.parent() {
            fs::create_dir_all(directory)?;
        }
        let mut line = serde_json::to_string(&Line::from(record))?;
        line.push_str("\r\n");
        // One write, so that a crash cannot leave half a line behind another one.
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())
    }

    fn compact(&self) -> io::Result<()> {
        if fs::metadata(&self.path)?.len() <= MAX_FILE_BYTES {
            return Ok(());
        }
        let mut records = self.read()?;
        keep_newest(&mut records, MAX_RECORDS);
        while encoded_len(&records) > MAX_FILE_BYTES as usize {
            let half = records.len() / 2;
            keep_newest(&mut records, half);
        }
        self.rewrite(records)
    }

    /// Damaged lines are skipped.
    fn read(&self) -> io::Result<Vec<Record>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{FEFF}');
        Ok(text.lines().filter_map(parse_line).collect())
    }

    fn rewrite(&self, mut records: Vec<Record>) -> io::Result<()> {
        records.sort_by_key(|record| record.time);
        let mut lines = String::new();
        for record in &records {
            lines.push_str(&serde_json::to_string(&Line::from(record))?);
            lines.push_str("\r\n");
        }
        atomic_file::write(&self.path, lines.as_bytes())
    }

    /// Matching records, newest first.
    pub fn query(&self, query: &Query) -> io::Result<Vec<Record>> {
        let _guard = self.lock();
        let mut records = self.read()?;
        records.retain(|record| query.matches(record));
        records.sort_by_key(|record| std::cmp::Reverse(record.time));
        Ok(records)
    }

    pub fn clear(&self) -> io::Result<()> {
        let _guard = self.lock();
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Removes records older than `days` and returns how many were removed.
    pub fn prune(&self, days: u32) -> io::Result<usize> {
        let _guard = self.lock();
        let cutoff = time::now() - TimeDelta::days(i64::from(days.clamp(1, 365)));
        let mut records = self.read()?;
        let before = records.len();
        records.retain(|record| record.time >= cutoff);
        keep_newest(&mut records, MAX_RECORDS);
        let removed = before - records.len();
        if removed > 0 {
            self.rewrite(records)?;
        }
        Ok(removed)
    }
}

fn keep_newest(records: &mut Vec<Record>, count: usize) {
    records.sort_by_key(|record| record.time);
    let excess = records.len().saturating_sub(count);
    records.drain(..excess);
}

fn encoded_len(records: &[Record]) -> usize {
    records
        .iter()
        .filter_map(|record| serde_json::to_string(&Line::from(record)).ok())
        .map(|line| line.len() + 2)
        .sum()
}

/// A table for spreadsheet programs.
pub fn to_csv(records: &[Record]) -> String {
    let mut csv = "Timestamp (UTC),Action,Result,Object,Destination,Bucket,Size (bytes),\
                   Duration (ms),Error code,Error message\r\n"
        .to_owned();
    let number = |value: Option<u64>| value.map(|v| v.to_string()).unwrap_or_default();
    for record in records {
        let fields = [
            time::format_utc(record.time),
            format!("{:?}", record.action),
            format!("{:?}", record.outcome),
            record.target.clone(),
            record.secondary_target.clone(),
            record.bucket.clone(),
            number(record.size),
            number(record.duration_ms),
            record.error_code.clone(),
            record.error_message.clone(),
        ];
        csv.push_str(&fields.map(|field| csv_field(&field)).join(","));
        csv.push_str("\r\n");
    }
    csv
}

/// Also stops spreadsheet programs from running a field as a formula.
fn csv_field(value: &str) -> String {
    let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    if value.contains([',', '"', '\n', '\r']) || value.starts_with(' ') || value.ends_with(' ') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        history: History,
        log: Log,
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        Fixture {
            history: History::new(directory.path().join("activity.jsonl")),
            log: Log::new(directory.path().join("Logs"), 1),
            _directory: directory,
        }
    }

    fn upload(target: &str, days_ago: i64) -> Record {
        Record {
            time: time::now() - TimeDelta::days(days_ago),
            size: Some(10),
            ..Record::new(Action::Upload, Outcome::Success, target)
        }
    }

    impl Fixture {
        fn targets(&self, query: &Query) -> Vec<String> {
            let records = self.history.query(query).unwrap();
            records.into_iter().map(|r| r.target).collect()
        }
    }

    #[test]
    fn records_round_trip_newest_first() {
        let f = fixture();
        let old = f.history.record(upload("old", 2), &f.log);
        let new = f.history.record(upload("new", 1), &f.log);
        assert_eq!(f.history.query(&Query::default()).unwrap(), [new, old]);
    }

    #[test]
    fn queries_filter_by_kind_text_and_time() {
        let f = fixture();
        f.history.record(upload("builds/App.zip", 5), &f.log);
        f.history.record(upload("photo.png", 1), &f.log);
        let mut failed = Record::new(Action::Delete, Outcome::Failed, "gone.txt");
        failed.error_message = "Access denied".to_owned();
        f.history.record(failed, &f.log);

        let search = |search: &str| Query {
            search: search.to_owned(),
            ..Query::default()
        };
        assert_eq!(f.targets(&search(" app.ZIP ")), ["builds/App.zip"]);
        assert_eq!(f.targets(&search("denied")), ["gone.txt"]);
        let category = Query {
            category: Some(Category::Uploads),
            ..Query::default()
        };
        assert_eq!(f.targets(&category), ["photo.png", "builds/App.zip"]);
        let errors = Query {
            errors_only: true,
            ..category.clone()
        };
        assert_eq!(f.targets(&errors), ["gone.txt"]);
        let recent = Query {
            from: Some(time::now() - TimeDelta::days(2)),
            ..category
        };
        assert_eq!(f.targets(&recent), ["photo.png"]);

        let summary = summarize(&f.history.query(&Query::default()).unwrap());
        assert_eq!(
            (summary.events, summary.failed, summary.transferred),
            (3, 1, 20)
        );
    }

    #[test]
    fn days_follow_the_local_time_zone() {
        let at = |text: &str| Record {
            time: time::parse_utc(text).unwrap(),
            ..upload(text, 0)
        };
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let now = time::parse_utc("2026-08-04T22:30:00Z").unwrap();
        // It is already 0:30 on the 5th there.
        let now = now.with_timezone(&zone);
        let records = [
            at("2026-08-04T22:10:00Z"),
            at("2026-08-04T21:50:00Z"),
            at("2026-08-03T22:00:00Z"),
            at("2026-08-01T12:00:00Z"),
        ];
        let days: Vec<_> = by_day_at(records.to_vec(), &now)
            .iter()
            .map(|day| (day.date.to_string(), day.days_ago, day.records.len()))
            .collect();
        assert_eq!(
            days,
            [
                ("2026-08-05".to_owned(), 0, 1),
                ("2026-08-04".to_owned(), 1, 2),
                ("2026-08-01".to_owned(), 4, 1),
            ]
        );
        let times: Vec<_> = by_day_at(records.to_vec(), &now)
            .iter()
            .flat_map(|day| day.records.iter().map(|(time, _)| time.time().to_string()))
            .collect();
        assert_eq!(times, ["00:10:00", "23:50:00", "00:00:00", "14:00:00"]);
        let start = |days| time::format_utc(start_of_days_at(&now, days));
        assert_eq!(start(1), "2026-08-04T22:00:00.0000000Z");
        assert_eq!(start(7), "2026-07-29T22:00:00.0000000Z");
        assert!(by_day_at(Vec::new(), &now).is_empty());
    }

    #[test]
    fn damaged_lines_are_skipped() {
        let f = fixture();
        f.history.record(upload("good", 0), &f.log);
        let mut file = OpenOptions::new()
            .append(true)
            .open(&f.history.path)
            .unwrap();
        let long = format!(r#"{{"id":"{}"}}"#, "x".repeat(MAX_LINE));
        for line in [
            "{",
            r#"{"id":"x","timestampUtc":"bad"}"#,
            &long,
            r#"{"id":"x","timestampUtc":"2026-01-01T00:00:00Z","action":99}"#,
            "",
        ] {
            writeln!(file, "{line}").unwrap();
        }
        drop(file);
        f.history.record(upload("after", 0), &f.log);
        assert_eq!(f.targets(&Query::default()).len(), 2);
    }

    #[test]
    fn secrets_and_signed_links_are_never_stored() {
        let f = fixture();
        let mut record = Record::new(
            Action::TemporaryLink,
            Outcome::Created,
            "HTTPS://acct.example.com/b/a.zip?X-Amz-Signature=deadbeefdeadbeef#x",
        );
        record.error_message =
            "AWS4-HMAC-SHA256 Credential=AKIA/2026,\r\n\r\n  secretkey=abc \u{1}".to_owned();
        let stored = f.history.record(record, &f.log);
        assert_eq!(stored.target, "HTTPS://acct.example.com/b/a.zip");
        let file = fs::read_to_string(&f.history.path).unwrap();
        for secret in ["deadbeef", "AKIA", "abc", "AWS4"] {
            assert!(!file.contains(secret), "{secret} in {file}");
        }
        assert_eq!(clean(&"x".repeat(900), 512).len(), 512);
    }

    #[test]
    fn old_records_are_pruned() {
        let f = fixture();
        f.history.record(upload("old", 40), &f.log);
        f.history.record(upload("new", 1), &f.log);
        assert_eq!(f.history.prune(30).unwrap(), 1);
        assert_eq!(f.history.prune(30).unwrap(), 0);
        assert_eq!(f.targets(&Query::default()), ["new"]);
        f.history.clear().unwrap();
        f.history.clear().unwrap();
        assert!(f.targets(&Query::default()).is_empty());
    }

    #[test]
    fn a_huge_file_is_shortened_from_the_old_end() {
        let f = fixture();
        let mut lines = String::new();
        for i in 0..6000 {
            let mut record = upload(&format!("{i:0500}"), 0);
            record.time = time::now() - TimeDelta::seconds(10_000 - i);
            record.error_message = "e".repeat(300);
            lines += &serde_json::to_string(&Line::from(&record)).unwrap();
            lines += "\n";
        }
        fs::write(&f.history.path, lines).unwrap();
        f.history.record(upload("latest", 0), &f.log);
        let left = f.targets(&Query::default());
        assert_eq!(left[0], "latest");
        assert!(left.len() < 6000 && left.len() > 1000, "{}", left.len());
        assert!(fs::metadata(&f.history.path).unwrap().len() <= MAX_FILE_BYTES);
    }

    #[test]
    fn csv_fields_are_quoted_and_never_formulas() {
        for (value, expected) in [
            ("assets/app.zip", "assets/app.zip"),
            ("", ""),
            ("a,b", "\"a,b\""),
            ("say \"hi\"", "\"say \"\"hi\"\"\""),
            ("line\nbreak", "\"line\nbreak\""),
            (" leading", "\" leading\""),
            ("=cmd|'/c calc'!A1", "'=cmd|'/c calc'!A1"),
            ("+1", "'+1"),
            ("-1", "'-1"),
            ("@import", "'@import"),
        ] {
            assert_eq!(csv_field(value), expected);
        }
    }

    #[test]
    fn csv_leaves_unknown_numbers_empty() {
        let mut record = Record::new(Action::PublicLink, Outcome::Copied, "assets/a.png");
        record.bucket = "storage".to_owned();
        record.time = time::parse_utc("2026-08-04T13:15:04Z").unwrap();
        let csv = to_csv(&[record]);
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert!(lines[0].starts_with("Timestamp (UTC),Action,Result,Object,Destination,Bucket"));
        assert_eq!(
            lines[1],
            "2026-08-04T13:15:04.0000000Z,PublicLink,Copied,assets/a.png,,storage,,,,"
        );
    }
}
