//! The Windows language settings: order of names, numbers and dates.

use std::cmp::Ordering;

use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        Globalization::{
            COMPARESTRING_RESULT, CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringEx,
            ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, LINGUISTIC_IGNORECASE,
            LOCALE_SDECIMAL, SORT_DIGITSASNUMBERS,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// The order File Explorer uses: without case, and "2" before "10".
pub fn compare(left: &str, right: &str) -> Ordering {
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let flags = LINGUISTIC_IGNORECASE | SORT_DIGITSASNUMBERS;
    // SAFETY: both slices outlive the call. No locale name means the user's.
    let result: COMPARESTRING_RESULT = unsafe {
        CompareStringEx(
            PCWSTR::null(),
            flags,
            &units(left),
            &units(right),
            None,
            None,
            None,
        )
    };
    match result {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_GREATER_THAN => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

pub fn decimal_separator() -> String {
    let mut buffer = [0; 8];
    // SAFETY: the buffer outlives the call.
    let length = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SDECIMAL, Some(&mut buffer)) };
    text(&buffer, length).unwrap_or_else(|| ".".to_owned())
}

/// "4 Aug 2026, 13:15" in the user's language and time zone.
pub fn date_time(time: DateTime<Utc>) -> String {
    let local = time.with_timezone(&Local);
    let time = local.format("%H:%M");
    format!("{}, {time}", date(time_parts(&local), "d MMM yyyy"))
}

fn time_parts(local: &DateTime<Local>) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: local.year().clamp(1601, 9999) as u16,
        wMonth: local.month() as u16,
        wDay: local.day() as u16,
        wHour: local.hour() as u16,
        ..Default::default()
    }
}

fn date(parts: SYSTEMTIME, format: &str) -> String {
    let mut buffer = [0; 64];
    // SAFETY: all arguments outlive the call.
    let length = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            Some(&parts),
            &HSTRING::from(format),
            Some(&mut buffer),
            None,
        )
    };
    text(&buffer, length)
        .unwrap_or_else(|| format!("{}-{:02}-{:02}", parts.wYear, parts.wMonth, parts.wDay))
}

/// The length Windows returns includes the zero at the end.
fn text(buffer: &[u16], length: i32) -> Option<String> {
    let length = usize::try_from(length).ok()?.checked_sub(1)?;
    Some(String::from_utf16_lossy(buffer.get(..length)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_ordered_like_in_explorer() {
        assert_eq!(compare("file2", "File10"), Ordering::Less);
        assert_eq!(compare("ABC", "abc"), Ordering::Equal);
        assert_eq!(compare("b", "a"), Ordering::Greater);
        assert_eq!(compare("", "a"), Ordering::Less);
    }

    #[test]
    fn numbers_and_dates_are_formatted() {
        assert!(matches!(decimal_separator().as_str(), "." | "," | "٫"));
        let text = date_time(DateTime::from_timestamp(1_785_849_304, 0).unwrap());
        assert!(text.contains("2026") && text.contains(':'), "{text}");
    }
}
