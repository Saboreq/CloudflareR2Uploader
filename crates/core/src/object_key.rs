//! Object keys, folder prefixes and public links.

use std::fmt::Write;

pub const MAX_KEY_BYTES: usize = 1024;

/// Unifies separators, trims segments and resolves "." and "..", which can never climb above the start.
pub fn normalize(value: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in value.split(['/', '\\']).map(str::trim) {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            _ => segments.push(segment),
        }
    }
    segments.join("/")
}

pub fn combine(prefix: &str, relative: &str) -> String {
    let (left, right) = (normalize(prefix), normalize(relative));
    match (left.is_empty(), right.is_empty()) {
        (true, _) => right,
        (_, true) => left,
        _ => format!("{left}/{right}"),
    }
}

/// Explains in user terms why a key cannot be used.
pub fn validate(key: &str) -> Result<(), String> {
    let problem = if key.is_empty() {
        "The object key is empty.".to_owned()
    } else if key.starts_with('/') {
        "The object key must not start with '/'.".to_owned()
    } else if key.ends_with('/') {
        "The object key must not end with '/'.".to_owned()
    } else if key.contains("//") {
        "The object key must not contain an empty path segment ('//').".to_owned()
    } else if key.contains('\\') {
        "The object key must use '/' as its separator, not '\\'.".to_owned()
    } else if key.contains(is_ascii_control) {
        "The object key contains a control character.".to_owned()
    } else if key.len() > MAX_KEY_BYTES {
        format!(
            "The object key is {} bytes; the maximum is {MAX_KEY_BYTES} bytes.",
            key.len()
        )
    } else {
        return Ok(());
    };
    Err(problem)
}

fn is_ascii_control(c: char) -> bool {
    c < ' ' || c == '\u{7F}'
}

/// Splits a path into its folder with the slash, the stem, and the extension with the dot.
fn split_name(path: &str) -> (&str, &str, &str) {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    let (directory, name) = path.split_at(name_start);
    match name.rfind('.') {
        Some(dot) if dot > 0 => (directory, &name[..dot], &name[dot..]),
        _ => (directory, name, ""),
    }
}

/// "a/b.txt" becomes "a/b (1).txt".
pub fn with_duplicate_suffix(key: &str, index: u32) -> String {
    let (directory, stem, extension) = split_name(key);
    format!("{directory}{stem} ({index}){extension}")
}

/// "a/b.txt" becomes "a/b - Copy.txt", then "a/b - Copy (2).txt".
pub fn with_copy_suffix(destination: &str, is_folder: bool, index: u32) -> String {
    let suffix = if index == 1 {
        " - Copy".to_owned()
    } else {
        format!(" - Copy ({index})")
    };
    if is_folder {
        let folder = normalize_prefix(destination);
        return format!("{}{suffix}/", folder.trim_end_matches('/'));
    }
    let (directory, stem, extension) = split_name(destination);
    format!("{directory}{stem}{suffix}{extension}")
}

pub fn encode_for_url(key: &str) -> String {
    let mut encoded = String::with_capacity(key.len() + 16);
    for byte in key.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub fn public_url(base: &str, key: &str) -> Option<String> {
    let base = base.trim();
    if base.is_empty() || key.is_empty() {
        return None;
    }
    let scheme = if base.contains("://") { "" } else { "https://" };
    let base = base.trim_end_matches('/');
    Some(format!("{scheme}{base}/{}", encode_for_url(key)))
}

/// A folder prefix without leading slashes and with exactly one trailing slash. The root is empty.
/// Unlike `normalize`, this keeps spaces and empty segments, because existing keys may have them.
pub fn normalize_prefix(prefix: &str) -> String {
    let body = prefix.trim_matches('/');
    if body.is_empty() {
        String::new()
    } else {
        format!("{body}/")
    }
}

pub fn parent_prefix(prefix: &str) -> String {
    let body = prefix.strip_suffix('/').unwrap_or(prefix);
    body.rfind('/')
        .map_or(String::new(), |slash| body[..=slash].to_owned())
}

/// The name and prefix of every folder on the way to `prefix`, starting with the root.
pub fn breadcrumbs(prefix: &str) -> Vec<(String, String)> {
    let mut result = vec![("Bucket root".to_owned(), String::new())];
    let mut current = String::new();
    // Every part counts, also an empty one, because "/x/" and "x/" are different folders.
    for part in prefix.split_inclusive('/') {
        current.push_str(part);
        let name = part.trim_end_matches('/');
        let name = if name.is_empty() { "/" } else { name };
        result.push((name.to_owned(), current.clone()));
    }
    result
}

/// The last part of an object key or folder prefix.
pub fn leaf_name(key_or_prefix: &str, is_folder: bool) -> &str {
    let value = if is_folder {
        key_or_prefix.trim_end_matches('/')
    } else {
        key_or_prefix
    };
    value.rsplit('/').next().unwrap_or(value)
}

pub fn child_of(prefix: &str, leaf: &str, is_folder: bool) -> String {
    let combined = format!("{}{leaf}", normalize_prefix(prefix));
    if is_folder {
        normalize_prefix(&combined)
    } else {
        combined
    }
}

pub fn validate_leaf_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        Err("Enter a name.")
    } else if matches!(name, "." | "..") {
        Err("The name cannot be '.' or '..'.")
    } else if name.contains(['/', '\\']) {
        Err("Use a single name without '/' or '\\'.")
    } else if name.contains(is_ascii_control) {
        Err("The name contains a control character.")
    } else {
        Ok(())
    }
}

/// True if copying `source` to `destination` would put a folder inside itself.
pub fn is_same_or_inside(source: &str, destination: &str) -> bool {
    let source = normalize_prefix(source);
    !source.is_empty() && normalize_prefix(destination).starts_with(&source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_collapses_separators_and_dots() {
        assert_eq!(
            normalize(r"//releases\preview\..\final//./file.zip/"),
            "releases/final/file.zip"
        );
        assert_eq!(normalize("../../a"), "a");
        assert_eq!(combine("a/", "/b"), "a/b");
        assert_eq!(combine("", "b"), "b");
        assert_eq!(combine("a", ""), "a");
    }

    #[test]
    fn duplicate_suffix_keeps_the_folder_and_last_extension() {
        assert_eq!(
            with_duplicate_suffix("archives/build.tar.gz", 2),
            "archives/build.tar (2).gz"
        );
        assert_eq!(with_duplicate_suffix(".gitignore", 1), ".gitignore (1)");
    }

    #[test]
    fn copy_suffix_keeps_extension_and_folder_slash() {
        assert_eq!(
            with_copy_suffix("photos/image.png", false, 1),
            "photos/image - Copy.png"
        );
        assert_eq!(
            with_copy_suffix("photos/image.png", false, 2),
            "photos/image - Copy (2).png"
        );
        assert_eq!(
            with_copy_suffix("archive/photos/", true, 1),
            "archive/photos - Copy/"
        );
    }

    #[test]
    fn validation_counts_bytes_and_rejects_malformed_keys() {
        for bad in ["", "/a", "a/", "a//b", r"a\b", "a\u{1}b"] {
            assert!(validate(bad).is_err(), "{bad:?}");
        }
        assert!(validate(&"a".repeat(1024)).is_ok());
        assert!(
            validate(&"é".repeat(513))
                .unwrap_err()
                .contains("1026 bytes")
        );
    }

    #[test]
    fn public_links_encode_everything_but_slashes() {
        assert_eq!(
            public_url("files.example.com/", "folder/hello \u{2603}.txt").as_deref(),
            Some("https://files.example.com/folder/hello%20%E2%98%83.txt")
        );
        assert_eq!(public_url(" ", "a"), None);
    }

    #[test]
    fn prefixes_have_one_trailing_slash() {
        for (input, expected) in [
            ("", ""),
            ("///", ""),
            ("photos", "photos/"),
            ("/photos///", "photos/"),
        ] {
            assert_eq!(normalize_prefix(input), expected);
        }
        assert_eq!(parent_prefix("photos/2026/"), "photos/");
        assert_eq!(parent_prefix("photos/"), "");
        assert_eq!(parent_prefix(""), "");
    }

    #[test]
    fn breadcrumbs_lead_to_each_folder() {
        let crumbs = breadcrumbs("photos/2026/");
        let prefixes: Vec<&str> = crumbs.iter().map(|(_, prefix)| prefix.as_str()).collect();
        assert_eq!(prefixes, ["", "photos/", "photos/2026/"]);
    }

    #[test]
    fn leaf_names_cover_files_and_folders() {
        assert_eq!(leaf_name("photos/image.png", false), "image.png");
        assert_eq!(leaf_name("photos/2026/", true), "2026");
        assert_eq!(child_of("archive", "photos", true), "archive/photos/");
        assert_eq!(
            child_of("archive/", " file.txt", false),
            "archive/ file.txt"
        );
    }

    #[test]
    fn leaf_names_must_be_single_names() {
        assert!(validate_leaf_name("New folder").is_ok());
        assert!(validate_leaf_name(" file ").is_ok());
        for bad in ["", "..", "nested/folder", r"nested\folder", "bad\u{1}name"] {
            assert!(validate_leaf_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn folders_cannot_be_copied_into_themselves() {
        assert!(is_same_or_inside("photos/", "photos/"));
        assert!(is_same_or_inside("photos/", "photos/2026/"));
        assert!(!is_same_or_inside("photos/", "archive/photos/"));
        assert!(!is_same_or_inside("photos/", "photos2/"));
    }

    #[test]
    fn folders_with_unusual_names_have_their_own_parents() {
        assert_eq!(parent_prefix("/x/y/"), "/x/");
        assert_eq!(parent_prefix("/x/"), "/");
        assert_eq!(parent_prefix("/"), "");
        assert_eq!(parent_prefix("a//b/"), "a//");
        let crumbs = breadcrumbs("/x/");
        let prefixes: Vec<_> = crumbs.iter().map(|(_, prefix)| prefix.as_str()).collect();
        assert_eq!(prefixes, ["", "/", "/x/"]);
    }
}
