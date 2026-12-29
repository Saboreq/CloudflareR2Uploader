//! String rules that must match .NET, because file names and comparisons depend on them.

use std::cmp::Ordering;

/// Upper-cases like .NET's `ToUpperInvariant`: one character stays one character, and the few
/// letters whose mapping differs from Rust's are listed here.
pub fn upper_invariant(text: &str) -> String {
    text.chars().map(upper_char).collect()
}

fn upper_char(c: char) -> char {
    match c {
        // The Turkish dotless i is left alone.
        '\u{131}' => c,
        // Greek letters with an iota subscript have a one-character title-case form.
        '\u{1F80}'..='\u{1F87}' | '\u{1F90}'..='\u{1F97}' | '\u{1FA0}'..='\u{1FA7}' => offset(c, 8),
        '\u{1FB3}' | '\u{1FC3}' | '\u{1FF3}' => offset(c, 9),
        // Letters that are newer than .NET's tables.
        '\u{19B}'
        | '\u{264}'
        | '\u{277}'
        | '\u{27C}'
        | '\u{1C8A}'
        | '\u{A7CD}'
        | '\u{A7CF}'
        | '\u{A7D3}'
        | '\u{A7D5}'
        | '\u{A7DB}'
        | '\u{AB4B}'
        | '\u{AB4C}'
        | '\u{10D70}'..='\u{10D85}'
        | '\u{16EBB}'..='\u{16ED3}'
        | '\u{1DF00}'..='\u{1DFFF}' => c,
        _ => {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(single), None) => single,
                _ => c,
            }
        }
    }
}

fn offset(c: char, by: u32) -> char {
    char::from_u32(c as u32 + by).unwrap_or(c)
}

/// .NET's `OrdinalIgnoreCase`.
pub fn eq_ignore_case(left: &str, right: &str) -> bool {
    left.chars()
        .map(upper_char)
        .eq(right.chars().map(upper_char))
}

/// A plain case-insensitive order, for places without access to the Windows language rules.
pub fn compare_ignore_case(left: &str, right: &str) -> Ordering {
    left.chars()
        .map(upper_char)
        .cmp(right.chars().map(upper_char))
}

pub fn contains_ignore_case(text: &str, needle: &str) -> bool {
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// The length .NET reports: UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Cuts `text` to at most `max` UTF-16 code units without splitting a character.
pub fn truncate_utf16(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// The extension with its dot, or nothing. Unlike `Path::extension`, ".gitignore" has one.
pub fn extension(name: &str) -> &str {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match leaf.rfind('.') {
        Some(dot) if dot + 1 < leaf.len() => &leaf[dot..],
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_invariant_matches_dotnet() {
        assert_eq!(
            upper_invariant("zażółć ß ı ŉ ᾳ ᾠ й ǆ"),
            "ZAŻÓŁĆ ß ı ŉ ᾼ ᾨ Й Ǆ"
        );
    }

    #[test]
    fn extension_follows_dotnet() {
        assert_eq!(extension("a/b.tar.gz"), ".gz");
        assert_eq!(extension(".gitignore"), ".gitignore");
        assert_eq!(extension("a.b/c"), "");
        assert_eq!(extension("name."), "");
    }

    #[test]
    fn truncation_keeps_characters_whole() {
        assert_eq!(truncate_utf16("a😀b", 2), "a");
        assert_eq!(truncate_utf16("a😀b", 3), "a😀");
    }
}
