//! Sample rows for the list.

use std::path::Path;

use crate::RowData;

/// Names in every script the app has to draw. They come first, so they are visible without scrolling.
const NAMED: [(&str, &str, &str, &str); 6] = [
    ("zażółć-gęślą-jaźń.txt", "TXT", "4.2 KB", "2026-12-24 09:15"),
    ("отчёт-2026.pdf", "PDF", "1.8 MB", "2026-12-23 17:40"),
    ("报告-最终版.docx", "DOCX", "312.0 KB", "2026-12-23 11:02"),
    ("レポート.xlsx", "XLSX", "96.5 KB", "2026-12-22 08:30"),
    ("تقرير.pdf", "PDF", "740.1 KB", "2026-12-21 14:55"),
    (
        "app-1.7.5-win-x64.zip",
        "ZIP",
        "148.0 MB",
        "2026-12-20 20:11",
    ),
];

/// Returns `count` rows: the named ones, then generated ones.
pub fn sample_rows(count: usize) -> Vec<RowData> {
    let named = NAMED
        .iter()
        .map(|&(name, kind, size, modified)| row(name, kind, size, modified));
    let generated = (1..).map(|i: usize| {
        let (stem, extension) = [
            ("build", "zip"),
            ("photo", "jpg"),
            ("notes", "md"),
            ("invoice", "pdf"),
        ][i % 4];
        row(
            &format!("{stem}-{i:04}.{extension}"),
            &extension.to_uppercase(),
            &format!("{}.{} MB", i * 37 % 900 + 1, i % 10),
            &format!(
                "2026-{:02}-{:02} {:02}:{:02}",
                i % 12 + 1,
                i % 28 + 1,
                i % 24,
                i * 7 % 60
            ),
        )
    });
    named.chain(generated).take(count).collect()
}

/// Describes a dropped file or folder. Something that cannot be read still gets a row.
pub fn row_for_path(path: &Path) -> RowData {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let metadata = path.metadata().ok();
    let is_folder = metadata.as_ref().is_some_and(|m| m.is_dir());
    let kind = match path.extension() {
        _ if is_folder => "Folder".to_owned(),
        Some(extension) => extension.to_string_lossy().to_uppercase(),
        None => "File".to_owned(),
    };
    let size = match metadata {
        Some(m) if !is_folder => format!("{:.1} KB", m.len() as f64 / 1024.0),
        _ => "–".to_owned(),
    };
    row(&name.to_string_lossy(), &kind, &size, "–")
}

fn row(name: &str, kind: &str, size: &str, modified: &str) -> RowData {
    RowData {
        name: name.into(),
        kind: kind.into(),
        size: size.into(),
        modified: modified.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_rows_cover_every_script() {
        let rows = sample_rows(1000);
        assert_eq!(rows.len(), 1000);
        for name in [
            "zażółć-gęślą-jaźń.txt",
            "отчёт-2026.pdf",
            "报告-最终版.docx",
            "レポート.xlsx",
            "تقرير.pdf",
            "app-1.7.5-win-x64.zip",
        ] {
            assert!(rows.iter().any(|r| r.name == name), "missing {name}");
        }
    }
}
