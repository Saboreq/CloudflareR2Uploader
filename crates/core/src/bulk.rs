//! Safe local paths for downloaded objects.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{paths, text};

const MAX_SEGMENT: usize = 120;

/// Device names. Windows treats "con.txt" like "CON".
const RESERVED: [&str; 31] = [
    "CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4",
    "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// Turns the path of an object into folder and file names that are valid on Windows and stay below
/// the destination.
pub fn safe_segments(relative: &str) -> Vec<String> {
    relative
        .replace('\\', "/")
        .trim_start_matches('/')
        .split('/')
        .map(safe_segment)
        .collect()
}

fn safe_segment(segment: &str) -> String {
    if matches!(segment, "" | "." | "..") {
        return "_".to_owned();
    }
    let replaced: String = segment
        .chars()
        .map(|c| {
            if paths::is_invalid_in_file_name(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    // Windows drops trailing dots and spaces, which could make two names equal.
    let trimmed = replaced.trim_end_matches([' ', '.']);
    let mut segment = if trimmed.is_empty() { "_" } else { trimmed }.to_owned();
    let stem = segment.split('.').next().unwrap_or(&segment).trim_end();
    if RESERVED.iter().any(|name| text::eq_ignore_case(name, stem)) {
        segment.insert(0, '_');
    }
    if text::utf16_len(&segment) > MAX_SEGMENT {
        segment = shorten(&segment);
    }
    segment
}

/// Cuts a long name and adds a hash, so that different names stay different.
fn shorten(segment: &str) -> String {
    let extension = match text::extension(segment) {
        long if text::utf16_len(long) > 16 => "",
        extension => extension,
    };
    let stem = &segment[..segment.len() - text::extension(segment).len()];
    let hash = Sha256::digest(segment.as_bytes());
    let hash: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    let room = MAX_SEGMENT - text::utf16_len(extension) - hash.len() - 1;
    format!("{}-{hash}{extension}", text::truncate_utf16(stem, room))
}

/// Gives each object its own path below `root`. Names that differ only in case count as equal.
pub struct PathPlan {
    root: PathBuf,
    used: HashSet<String>,
}

impl PathPlan {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            used: HashSet::new(),
        }
    }

    /// Keeps the names of the folders `relative` is in, so that no file gets the same one. Call this for
    /// every object before the first `file`.
    pub fn reserve_folders(&mut self, relative: &str) {
        let segments = safe_segments(relative);
        for end in 1..segments.len() {
            self.used
                .insert(text::upper_invariant(&segments[..end].join("/")));
        }
    }

    pub fn file(&mut self, relative: &str) -> PathBuf {
        let segments = safe_segments(relative);
        let mut path = segments.join("/");
        let mut index = 0;
        while !self.used.insert(text::upper_invariant(&path)) {
            index += 1;
            path = crate::object_key::with_duplicate_suffix(&segments.join("/"), index);
        }
        self.join(&path)
    }

    /// Folders may repeat, because several objects can be in the same one.
    pub fn folder(&self, relative: &str) -> PathBuf {
        self.join(&safe_segments(relative.trim_end_matches('/')).join("/"))
    }

    fn join(&self, path: &str) -> PathBuf {
        path.split('/').fold(self.root.clone(), |mut full, part| {
            full.push(part);
            full
        })
    }
}

/// The first of "name.ext", "name (1).ext", and so on that is not taken.
pub fn available_path(path: &Path, is_taken: impl Fn(&Path) -> bool) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidate = path.to_owned();
    let mut index = 0;
    while is_taken(&candidate) {
        index += 1;
        candidate = path.with_file_name(crate::object_key::with_duplicate_suffix(&name, index));
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe_for_windows() {
        for (key, expected) in [
            ("../CON/file?.txt", "_/_CON/file_.txt"),
            ("con.tar.gz", "_con.tar.gz"),
            ("COM¹.txt", "_COM¹.txt"),
            ("console.txt", "console.txt"),
            ("資料/hello. ", "資料/hello"),
            ("a//b", "a/_/b"),
            (r"a\..\b:c", "a/_/b_c"),
            ("/lead", "lead"),
            ("...", "_"),
            ("tab\tname", "tab_name"),
        ] {
            assert_eq!(safe_segments(key).join("/"), expected, "{key}");
        }
    }

    #[test]
    fn long_names_are_shortened_but_stay_different() {
        let one = safe_segments(&format!("{}1.txt", "é".repeat(200)));
        let two = safe_segments(&format!("{}2.txt", "é".repeat(200)));
        assert_eq!(text::utf16_len(&one[0]), MAX_SEGMENT);
        assert!(one[0].ends_with(".txt"));
        assert_ne!(one, two);
    }

    #[test]
    fn no_two_objects_share_a_path() {
        let mut plan = PathPlan::new("root");
        let names: Vec<String> = ["a/f?.txt", "a/f*.txt", "A/F_.TXT", "a/f_ (1).txt"]
            .iter()
            .map(|key| plan.file(key).to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            names,
            [
                "root/a/f_.txt",
                "root/a/f_ (1).txt",
                "root/A/F_ (2).TXT",
                "root/a/f_ (1) (1).txt"
            ]
        );
    }

    #[test]
    fn a_file_never_takes_the_name_of_a_folder() {
        let mut plan = PathPlan::new("root");
        for key in ["data", "data/a.txt"] {
            plan.reserve_folders(key);
        }
        assert_eq!(plan.file("Data"), Path::new("root").join("Data (1)"));
        assert_eq!(
            plan.file("data/a.txt"),
            Path::new("root").join("data").join("a.txt")
        );
    }

    #[test]
    fn taken_names_get_a_number_before_the_extension() {
        let path = available_path(Path::new("x/file.tar.gz"), |path| {
            let path = path.to_string_lossy();
            path.ends_with("file.tar.gz") || path.ends_with("file.tar (1).gz")
        });
        assert!(path.ends_with("file.tar (2).gz"));
    }
}
