//! Timestamps in the exact form the .NET app writes: UTC with seven decimals.

use std::time::SystemTime;

use chrono::{DateTime, DurationRound, NaiveDate, NaiveDateTime, TimeDelta, Utc};

const TICK: TimeDelta = TimeDelta::nanoseconds(100);

/// .NET counts 100-nanosecond ticks from the year 1 to the Unix epoch.
const EPOCH_TICKS: i64 = 621_355_968_000_000_000;

pub fn now() -> DateTime<Utc> {
    truncate(Utc::now())
}

/// Windows file times also have 100-nanosecond steps, so nothing is lost there.
pub fn from_system(time: SystemTime) -> DateTime<Utc> {
    truncate(time.into())
}

fn truncate(time: DateTime<Utc>) -> DateTime<Utc> {
    time.duration_trunc(TICK).unwrap_or(time)
}

pub fn format_utc(time: DateTime<Utc>) -> String {
    let ticks = time.timestamp_subsec_nanos() / 100;
    format!("{}.{ticks:07}Z", time.format("%Y-%m-%dT%H:%M:%S"))
}

/// Reads ISO 8601 text. Text without an offset is UTC.
pub fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(truncate(time.with_timezone(&Utc)));
    }
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
        .or_else(|| {
            let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
            date.and_hms_opt(0, 0, 0)
        })
        .map(|time| truncate(time.and_utc()))
}

/// .NET's `DateTime.Ticks`.
pub fn dotnet_ticks(time: DateTime<Utc>) -> i64 {
    EPOCH_TICKS + time.timestamp() * 10_000_000 + i64::from(time.timestamp_subsec_nanos() / 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_to_the_tick() {
        let text = "2026-08-04T13:15:04.1234567Z";
        assert_eq!(format_utc(parse_utc(text).unwrap()), text);
    }

    #[test]
    fn other_forms_are_understood() {
        let expected = parse_utc("2026-08-04T13:15:04.0000000Z");
        assert_eq!(parse_utc("2026-08-04T15:15:04+02:00"), expected);
        assert_eq!(parse_utc("2026-08-04T13:15:04"), expected);
        assert_eq!(parse_utc("yesterday"), None);
        assert_eq!(parse_utc(""), None);
    }

    #[test]
    fn ticks_match_dotnet() {
        let time = parse_utc("2026-08-04T13:15:04.1234567Z").unwrap();
        assert_eq!(dotnet_ticks(time), 639_214_461_041_234_567);
    }
}
