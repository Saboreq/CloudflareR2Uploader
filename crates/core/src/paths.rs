//! Where the app keeps its data, and helpers for local paths.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::text;

pub const FOLDER_NAME: &str = "CloudflareR2Uploader";

/// The data folder, normally `%LocalAppData%\CloudflareR2Uploader`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn credentials_file(&self) -> PathBuf {
        self.root.join("credentials.bin")
    }

    pub fn upload_state_dir(&self) -> PathBuf {
        self.root.join("UploadState")
    }

    pub fn activity_file(&self) -> PathBuf {
        self.root.join("activity.jsonl")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("Logs")
    }

    pub fn preview_cache_dir(&self) -> PathBuf {
        self.root.join("PreviewCache")
    }

    pub fn update_dir(&self) -> PathBuf {
        self.root.join("Updates")
    }
}

/// The part of `file` below `base`, with forward slashes, or just the file name.
pub fn relative_path(base: &Path, file: &Path) -> String {
    let base = base.to_string_lossy();
    let full = file.to_string_lossy();
    let base = base.trim_end_matches(['/', '\\']);
    let name = || {
        let leaf = full.rsplit(['/', '\\']).next().unwrap_or(&full);
        leaf.to_owned()
    };
    if base.is_empty() {
        return name();
    }
    match full.get(..base.len()) {
        Some(start) if text::eq_ignore_case(start, base) => {
            let rest = &full[base.len()..];
            match rest.strip_prefix(['/', '\\']) {
                Some(rest) => rest.replace('\\', "/"),
                None => name(),
            }
        }
        _ => name(),
    }
}

/// Every file below `directory`, sorted, and the folders that could not be read. Links and junctions
/// are not followed, so a loop cannot occur.
pub fn files_below(directory: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut unreadable = Vec::new();
    let mut pending = vec![directory.to_owned()];
    while let Some(current) = pending.pop() {
        let result = (|| -> io::Result<()> {
            for entry in fs::read_dir(&current)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = entry.path();
                if kind.is_dir() {
                    pending.push(path);
                    continue;
                }
                // A link may lead to a drive that is not connected.
                match fs::metadata(&path) {
                    Ok(target) if target.is_file() => files.push(path),
                    Ok(_) => {}
                    Err(_) => unreadable.push(path),
                }
            }
            Ok(())
        })();
        if result.is_err() {
            unreadable.push(current);
        }
    }
    files.sort_by(|a, b| text::compare_ignore_case(&a.to_string_lossy(), &b.to_string_lossy()));
    (files, unreadable)
}

/// Characters Windows does not allow in file names.
pub fn is_invalid_in_file_name(c: char) -> bool {
    c < ' ' || matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/')
}

/// A name of at most 80 characters that Windows accepts.
pub fn sanitize_file_name(value: &str) -> String {
    if value.is_empty() {
        return "_".to_owned();
    }
    let clean: String = value
        .chars()
        .map(|c| if is_invalid_in_file_name(c) { '_' } else { c })
        .collect();
    text::truncate_utf16(&clean, 80).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_use_forward_slashes() {
        let relative = |base: &str, file: &str| relative_path(Path::new(base), Path::new(file));
        assert_eq!(relative(r"C:\Up", r"c:\up\nested\a.txt"), "nested/a.txt");
        assert_eq!(relative("/up/", "/up/nested/a.txt"), "nested/a.txt");
        assert_eq!(relative(r"C:\Up", r"C:\Upper\a.txt"), "a.txt");
        assert_eq!(relative("", r"C:\Upper\a.txt"), "a.txt");
    }

    #[test]
    fn file_names_are_cleaned_and_limited() {
        let name = sanitize_file_name(&format!(":{}", "x".repeat(100)));
        assert_eq!(name.len(), 80);
        assert!(name.starts_with("_x"));
    }

    #[test]
    fn folders_are_walked_without_following_links() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("b/c")).unwrap();
        for name in ["z.txt", "A.txt", "b/c/deep.txt"] {
            fs::write(root.join(name), b"").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("b/loop")).unwrap();
        let (files, unreadable) = files_below(root);
        let names: Vec<String> = files.iter().map(|f| relative_path(root, f)).collect();
        assert_eq!(names, ["A.txt", "b/c/deep.txt", "z.txt"]);
        assert!(unreadable.is_empty());
        #[cfg(unix)]
        {
            let broken = root.join("disconnected.txt");
            std::os::unix::fs::symlink("/not/there", &broken).unwrap();
            assert_eq!(files_below(root).1, [broken]);
        }
        assert_eq!(files_below(&root.join("missing")).1.len(), 1);
    }
}
