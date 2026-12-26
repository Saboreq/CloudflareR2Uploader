//! Filtering, sorting and paging of the file list.

use std::cmp::Ordering;

use chrono::{DateTime, Utc};

use crate::{
    settings::{SortColumn, SortDirection},
    text,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// The object key, or the prefix with its trailing slash for a folder.
    pub key: String,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub etag: String,
}

impl Item {
    pub fn type_name(&self) -> String {
        if self.is_folder {
            return "Folder".to_owned();
        }
        let extension = text::extension(&self.name).trim_start_matches('.');
        match extension.to_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" => "Image".to_owned(),
            "mp4" | "mov" | "avi" | "mkv" | "webm" => "Video".to_owned(),
            "mp3" | "wav" | "ogg" | "flac" | "m4a" => "Audio".to_owned(),
            "zip" | "7z" | "rar" | "gz" | "tar" => "Archive".to_owned(),
            "txt" | "md" | "log" | "csv" => "Text".to_owned(),
            "pdf" => "PDF document".to_owned(),
            "exe" | "msi" => "Application".to_owned(),
            other if other.is_empty() || other.chars().count() > 10 => "File".to_owned(),
            other => format!("{} file", other.to_uppercase()),
        }
    }
}

/// Compares names. The app passes the rules of the Windows language settings.
pub type Compare<'a> = &'a dyn Fn(&str, &str) -> Ordering;

/// Items that match `filter`, folders first. Equal items keep a fixed order in both directions.
pub fn view(
    items: &[Item],
    filter: &str,
    (column, direction): (SortColumn, SortDirection),
    compare: Compare,
) -> Vec<Item> {
    let filter = filter.trim();
    let mut result: Vec<Item> = items
        .iter()
        .filter(|item| {
            filter.is_empty()
                || text::contains_ignore_case(&item.name, filter)
                || text::contains_ignore_case(&item.key, filter)
                || text::contains_ignore_case(&item.type_name(), filter)
        })
        .cloned()
        .collect();
    result.sort_by(|a, b| {
        let directed = |order: Ordering| match direction {
            SortDirection::Ascending => order,
            SortDirection::Descending => order.reverse(),
        };
        let by_column = match column {
            SortColumn::Name => directed(compare(&a.name, &b.name)),
            SortColumn::Type => directed(compare(&a.type_name(), &b.type_name())),
            SortColumn::Size if a.is_folder => Ordering::Equal,
            SortColumn::Size => directed(a.size.cmp(&b.size)),
            // Items without a date come last in both directions.
            SortColumn::Modified => match (a.modified, b.modified) {
                (Some(a), Some(b)) => directed(a.cmp(&b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            },
        };
        b.is_folder
            .cmp(&a.is_folder)
            .then(by_column)
            .then_with(|| compare(&a.name, &b.name))
            .then_with(|| a.key.cmp(&b.key))
    });
    result
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub files: usize,
    pub folders: usize,
    /// Files only. The contents of folders are not known from the list.
    pub size: u64,
}

pub fn summarize<'a>(items: impl IntoIterator<Item = &'a Item>) -> Selection {
    let mut selection = Selection::default();
    for item in items {
        if item.is_folder {
            selection.folders += 1;
        } else {
            selection.files += 1;
            selection.size += item.size;
        }
    }
    selection
}

/// Remembers how to get to earlier pages, because the server only gives a token for the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pages {
    /// The token of each page up to the current one. The first page has none.
    tokens: Vec<Option<String>>,
    next: Option<String>,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            tokens: vec![None],
            next: None,
        }
    }
}

impl Pages {
    pub fn index(&self) -> usize {
        self.tokens.len() - 1
    }

    pub fn current_token(&self) -> Option<&str> {
        self.tokens.last().and_then(Option::as_deref)
    }

    pub fn has_previous(&self) -> bool {
        self.tokens.len() > 1
    }

    pub fn has_next(&self) -> bool {
        self.next.is_some()
    }

    /// Call after a page was loaded.
    pub fn set_next(&mut self, token: Option<String>) {
        self.next = token.filter(|token| !token.is_empty());
    }

    pub fn move_next(&mut self) -> bool {
        let Some(token) = self.next.take() else {
            return false;
        };
        self.tokens.push(Some(token));
        true
    }

    pub fn move_previous(&mut self) -> bool {
        if !self.has_previous() {
            return false;
        }
        self.tokens.pop();
        self.next = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time;

    fn items() -> Vec<Item> {
        let item = |key: &str, name: &str, size, modified: Option<&str>| Item {
            key: key.to_owned(),
            name: name.to_owned(),
            is_folder: key.ends_with('/'),
            size,
            modified: modified.and_then(time::parse_utc),
            etag: String::new(),
        };
        vec![
            item("z/photo.JPG", "photo.JPG", 100, None),
            item("folder/", "Folder", 0, None),
            item("a.txt", "a.txt", 10, Some("2024-01-01")),
            item("b.txt", "b.txt", 10, Some("2025-01-01")),
        ]
    }

    fn keys(filter: &str, column: SortColumn, direction: SortDirection) -> Vec<String> {
        view(
            &items(),
            filter,
            (column, direction),
            &text::compare_ignore_case,
        )
        .into_iter()
        .map(|item| item.key)
        .collect()
    }

    #[test]
    fn the_filter_matches_name_key_and_type() {
        use {SortColumn::Name, SortDirection::Ascending};
        assert_eq!(keys("FOLDER", Name, Ascending), ["folder/"]);
        assert_eq!(keys("image", Name, Ascending), ["z/photo.JPG"]);
        assert_eq!(keys(" jpg ", Name, Ascending), ["z/photo.JPG"]);
        assert!(keys("absent", Name, Ascending).is_empty());
    }

    #[test]
    fn folders_stay_first_in_every_order() {
        use SortDirection::{Ascending, Descending};
        assert_eq!(
            keys("", SortColumn::Name, Descending),
            ["folder/", "z/photo.JPG", "b.txt", "a.txt"]
        );
        assert_eq!(
            keys("", SortColumn::Size, Descending),
            ["folder/", "z/photo.JPG", "a.txt", "b.txt"]
        );
        assert_eq!(
            keys("", SortColumn::Modified, Ascending),
            ["folder/", "a.txt", "b.txt", "z/photo.JPG"]
        );
        assert_eq!(
            keys("", SortColumn::Modified, Descending),
            ["folder/", "b.txt", "a.txt", "z/photo.JPG"]
        );
    }

    #[test]
    fn the_selection_does_not_count_folder_contents() {
        let expected = Selection {
            files: 3,
            folders: 1,
            size: 120,
        };
        assert_eq!(summarize(&items()), expected);
    }

    #[test]
    fn pages_can_be_walked_in_both_directions() {
        let mut pages = Pages::default();
        assert!(!pages.move_next());
        pages.set_next(Some("page-2".to_owned()));
        assert!(pages.move_next());
        pages.set_next(Some("page-3".to_owned()));
        assert!(pages.move_next());
        assert_eq!((pages.index(), pages.current_token()), (2, Some("page-3")));
        assert!(!pages.has_next());
        assert!(pages.move_previous());
        assert_eq!(pages.current_token(), Some("page-2"));
        assert!(pages.move_previous());
        assert_eq!(pages.current_token(), None);
        assert!(!pages.move_previous());
    }
}
