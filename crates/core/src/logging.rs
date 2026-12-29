//! The daily log file, and removal of secrets from anything written to it.

use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, SystemTime},
};

use chrono::{NaiveDate, Utc};
use regex_lite::Regex;

static SECRETS: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
    [
        (r"(?i)\bauthorization\s*[:=]\s*\S+", "Authorization: <redacted>"),
        (r"(?i)https?://\S*[?&]x-amz-\S*", "<presigned-url-redacted>"),
        (
            r#"(?i)\bx-amz-(signature|security-token|credential)=[^&\s"]+"#,
            "<signed-query-redacted>",
        ),
        (r"(?i)\bsignature\s*=\s*[0-9a-f]{16,}", "Signature=<redacted>"),
        (
            r#"(?i)\b(secret[_\-]?access[_\-]?key|secretkey|aws_secret_access_key|password|pwd)\b\s*[:=]\s*"?[^\s",;}]+"?"#,
            "$1=<redacted>",
        ),
        (r"\b[0-9a-fA-F]{40,}\b", "<redacted>"),
    ]
    .map(|(pattern, replacement)| {
        (Regex::new(pattern).expect("the pattern is valid"), replacement)
    })
});

/// Removes signatures, keys and signed links, and keeps the text on one line.
pub fn sanitize(text: &str) -> String {
    let mut result = text.to_owned();
    for (pattern, replacement) in SECRETS.iter() {
        result = pattern.replace_all(&result, *replacement).into_owned();
    }
    result.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// Writes one file per day and removes old ones. Logging never fails the operation it describes.
#[derive(Debug)]
pub struct Log {
    directory: PathBuf,
    retention_days: u32,
    file: Mutex<Option<(NaiveDate, File)>>,
}

impl Log {
    pub fn new(directory: impl Into<PathBuf>, retention_days: u32) -> Self {
        let log = Self {
            directory: directory.into(),
            retention_days: retention_days.max(1),
            file: Mutex::new(None),
        };
        log.remove_old_files();
        log
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn info(&self, operation: &str, message: &str) {
        self.write(Level::Info, operation, message);
    }

    pub fn warning(&self, operation: &str, message: &str) {
        self.write(Level::Warning, operation, message);
    }

    pub fn error(&self, operation: &str, message: &str) {
        self.write(Level::Error, operation, message);
    }

    pub fn write(&self, level: Level, operation: &str, message: &str) {
        let now = Utc::now();
        let level = match level {
            Level::Info => "INFO ",
            Level::Warning => "WARN ",
            Level::Error => "ERROR",
        };
        let line = format!(
            "{}Z [{level}] {operation} | {}\r\n",
            now.format("%Y-%m-%d %H:%M:%S%.3f"),
            sanitize(message)
        );

        let mut current = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let today = now.date_naive();
        if current.as_ref().is_none_or(|(date, _)| *date != today) {
            *current = self.open(today).map(|file| (today, file));
            self.remove_old_files();
        }
        if let Some((_, file)) = current.as_mut()
            && file.write_all(line.as_bytes()).is_err()
        {
            // Try again with a new handle next time.
            *current = None;
        }
    }

    fn open(&self, date: NaiveDate) -> Option<File> {
        fs::create_dir_all(&self.directory).ok()?;
        let path = self
            .directory
            .join(format!("r2uploader-{}.log", date.format("%Y-%m-%d")));
        OpenOptions::new().create(true).append(true).open(path).ok()
    }

    fn remove_old_files(&self) {
        let age = Duration::from_secs(u64::from(self.retention_days) * 24 * 60 * 60);
        let (Some(cutoff), Ok(entries)) = (
            SystemTime::now().checked_sub(age),
            fs::read_dir(&self.directory),
        ) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is_log = name.starts_with("r2uploader-") && name.ends_with(".log");
            let is_old = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|modified| modified < cutoff);
            if is_log && is_old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_removed() {
        for (text, secret) in [
            ("Authorization: AWS4-abc", "AWS4-abc"),
            ("GET https://h/b/k?X-Amz-Signature=abc&x=1 failed", "abc"),
            ("X-Amz-Credential=AKIA123 rest", "AKIA123"),
            ("signature = 0123456789abcdef0123", "0123456789abcdef"),
            ("secret_access_key: \"hunter2\"", "hunter2"),
            ("password=hunter2;", "hunter2"),
            (
                "token aaaaaaaaaabbbbbbbbbbccccccccccdddddddddd!",
                "aaaaaaaaaabbbbbbbbbb",
            ),
        ] {
            let clean = sanitize(text);
            assert!(!clean.contains(secret), "{clean}");
        }
        assert_eq!(sanitize("one\r\ntwo\nthree"), "one two three");
        assert_eq!(sanitize("etag 0123456789abcdef"), "etag 0123456789abcdef");
    }

    #[test]
    fn lines_are_appended_to_a_daily_file() {
        let directory = tempfile::tempdir().unwrap();
        let log = Log::new(directory.path().join("Logs"), 14);
        log.info("Test.Run", "hello");
        log.error("Test.Run", "password=x");
        let files: Vec<_> = fs::read_dir(log.directory()).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let text = fs::read_to_string(files[0].path()).unwrap();
        assert!(text.contains("[INFO ] Test.Run | hello\r\n"));
        assert!(text.contains("[ERROR] Test.Run | password=<redacted>\r\n"));
    }

    #[test]
    fn only_old_log_files_are_removed() {
        let directory = tempfile::tempdir().unwrap();
        for name in [
            "r2uploader-2020-01-01.log",
            "r2uploader-2020-01-02.log",
            "notes.txt",
        ] {
            let file = File::create(directory.path().join(name)).unwrap();
            if name != "r2uploader-2020-01-02.log" {
                file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
            }
        }
        Log::new(directory.path(), 14);
        let mut left: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "r2uploader-2020-01-02.log"]);
    }
}
