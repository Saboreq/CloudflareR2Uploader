//! Sizes, speeds and durations as text.

use std::{sync::OnceLock, time::Duration};

const UNKNOWN: &str = "—";

static DECIMAL_SEPARATOR: OnceLock<String> = OnceLock::new();

/// Uses the separator of the Windows language settings. Only the first call has an effect.
pub fn set_decimal_separator(separator: String) {
    let _ = DECIMAL_SEPARATOR.set(separator);
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = match value {
        v if v >= 100.0 => 0,
        v if v >= 10.0 => 1,
        _ => 2,
    };
    // Rust rounds halves to even; the .NET app rounded them up.
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    let number = format!("{rounded:.*}", decimals as usize);
    let number = match DECIMAL_SEPARATOR.get() {
        Some(separator) => number.replace('.', separator),
        None => number,
    };
    format!("{number} {}", UNITS[unit])
}

pub fn speed(bytes_per_second: f64) -> String {
    if !bytes_per_second.is_finite() || bytes_per_second <= 0.5 {
        return UNKNOWN.to_owned();
    }
    format!("{}/s", size(bytes_per_second.round() as u64))
}

pub fn progress(done: u64, total: u64) -> String {
    format!("{} / {}", size(done), size(total))
}

/// "0:05", "12:34" or "1:02:03".
pub fn duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn time_left(remaining: u64, bytes_per_second: f64) -> String {
    if remaining == 0 {
        return "0:00".to_owned();
    }
    if !bytes_per_second.is_finite() || bytes_per_second < 1.0 {
        return UNKNOWN.to_owned();
    }
    let seconds = remaining as f64 / bytes_per_second;
    if seconds > 359_999.0 {
        return "> 99:59:59".to_owned();
    }
    duration(Duration::from_secs_f64(seconds))
}

/// A whole percentage, with halves rounded to even as before.
pub fn percent(fraction: f64) -> u8 {
    (fraction.clamp(0.0, 1.0) * 100.0).round_ties_even() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_three_digits() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.00 KB"),
            (1536, "1.50 KB"),
            (10 * 1024 + 256, "10.3 KB"),
            (148 * 1024 * 1024, "148 MB"),
            (5 * 1024 * 1024 * 1024, "5.00 GB"),
        ] {
            assert_eq!(size(bytes), text);
        }
        assert_eq!(progress(1024, 2048), "1.00 KB / 2.00 KB");
    }

    #[test]
    fn speeds_and_times_admit_when_unknown() {
        assert_eq!(speed(0.0), "—");
        assert_eq!(speed(f64::NAN), "—");
        assert_eq!(speed(2048.0), "2.00 KB/s");
        assert_eq!(time_left(100, 0.0), "—");
        assert_eq!(time_left(0, 0.0), "0:00");
        assert_eq!(time_left(150, 2.0), "1:15");
        assert_eq!(time_left(u64::MAX, 1.0), "> 99:59:59");
        assert_eq!(duration(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn percentages_are_clamped() {
        assert_eq!(percent(0.375), 38);
        assert_eq!(percent(1.2), 100);
        assert_eq!(percent(-1.0), 0);
    }
}
