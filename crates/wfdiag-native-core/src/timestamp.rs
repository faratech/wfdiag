use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::DiagError;

/// A simple UTC timestamp that serializes to ISO 8601 format for compatibility with chrono
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp {
    /// Seconds since Unix epoch
    pub secs: i64,
}

/// Parse a CIM/WMI datetime — `"20240612153045.500000-300"` — into a
/// Timestamp. The trailing signed value is the LOCAL-to-UTC offset in
/// MINUTES; `+***` (offset unspecified) is treated as UTC. Returns None on
/// anything malformed.
pub fn parse_wmi_datetime(s: &str) -> Option<Timestamp> {
    let s = s.trim();
    if s.len() < 14 || !s.as_bytes()[..14].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (digits, rest) = s.split_at(14);
    let iso = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &digits[0..4],
        &digits[4..6],
        &digits[6..8],
        &digits[8..10],
        &digits[10..12],
        &digits[12..14]
    );
    let mut ts = Timestamp::from_iso_string(&iso).ok()?;
    // rest = ".ffffff-300" | ".ffffff+***" | "" — the offset sign is the LAST
    // sign per the CIM grammar (the fractional part has none), so rfind avoids
    // mistaking a stray sign in the fraction for the offset delimiter.
    if let Some(sign_pos) = rest.rfind(['+', '-']) {
        let offset = &rest[sign_pos..];
        if matches!(offset, "+***" | "-***") {
            return Some(ts);
        }
        if offset.len() != 4 || !offset.as_bytes()[1..].iter().all(u8::is_ascii_digit) {
            return None;
        }
        let offset_minutes = offset.parse::<i64>().ok()?;
        // CIM datetime is local time; UTC = local - offset
        ts.secs -= offset_minutes * 60;
    }
    Some(ts)
}

impl Timestamp {
    /// Create a timestamp for the current time
    #[must_use]
    pub fn now() -> Self {
        Self::from_system_time(SystemTime::now())
    }

    fn from_system_time(time: SystemTime) -> Self {
        let secs = match time.duration_since(UNIX_EPOCH) {
            Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
            Err(error) => {
                let before = error.duration();
                let whole = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
                (-whole).saturating_sub(i64::from(before.subsec_nanos() != 0))
            }
        };
        Self { secs }
    }

    /// Create a timestamp from Unix epoch seconds
    #[must_use]
    pub fn from_secs(secs: i64) -> Self {
        Self { secs }
    }

    /// Check if this timestamp is before another by a given duration
    #[must_use]
    pub fn is_before(&self, other: &Timestamp, duration: Duration) -> bool {
        self.secs + duration.as_secs().cast_signed() <= other.secs
    }

    /// Format timestamp with a format string (simplified implementation)
    /// Supported: %Y (year), %m (month), %d (day), %H (hour), %M (minute), %S (second)
    #[must_use]
    pub fn format(&self, fmt: &str) -> String {
        let secs = self.secs;
        let days = secs.div_euclid(86_400);
        let remaining = secs.rem_euclid(86_400);

        let hours = (remaining / 3600) % 24;
        let minutes = (remaining % 3600) / 60;
        let seconds = remaining % 60;

        let (year, month, day) = days_to_ymd(days);

        fmt.replace("%Y", &format!("{year:04}"))
            .replace("%m", &format!("{month:02}"))
            .replace("%d", &format!("{day:02}"))
            .replace("%H", &format!("{hours:02}"))
            .replace("%M", &format!("{minutes:02}"))
            .replace("%S", &format!("{seconds:02}"))
    }

    /// Format as ISO 8601 string (YYYY-MM-DDTHH:MM:SSZ)
    #[allow(clippy::wrong_self_convention)]
    #[must_use]
    pub fn to_iso_string(&self) -> String {
        // Convert to components
        let secs = self.secs;

        // Calculate date/time components from Unix timestamp
        // Days since Unix epoch
        let days = secs.div_euclid(86_400);
        let remaining = secs.rem_euclid(86_400);

        let hours = (remaining / 3600) % 24;
        let minutes = (remaining % 3600) / 60;
        let seconds = remaining % 60;

        // Calculate year, month, day from days since epoch (1970-01-01)
        let (year, month, day) = days_to_ymd(days);

        format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z")
    }

    /// Parse from ISO 8601 string
    ///
    /// A trailing `Z` and a trailing numeric UTC offset (`[+-]HH:MM`,
    /// `[+-]HHMM` or `[+-]HH`) are both honoured: the stored instant is UTC,
    /// so the offset is subtracted (`+02:00` means the local time is two
    /// hours ahead of UTC). Fractional seconds and anything after the time
    /// field are ignored.
    ///
    /// # Errors
    /// Returns a JSON-serialized [`DiagError::Internal`] when the string is
    /// shorter than `YYYY-MM-DDTHH:MM:SS` or any field fails to parse.
    pub fn from_iso_string(s: &str) -> Result<Self, String> {
        // Parse format: YYYY-MM-DDTHH:MM:SS or YYYY-MM-DDTHH:MM:SSZ or with timezone
        let s = s.trim();

        // Remove trailing Z, then split off a trailing timezone offset.
        let s = s.trim_end_matches('Z');
        let (s, offset_seconds) =
            split_utc_offset(s).ok_or_else(|| DiagError::internal("Invalid UTC offset"))?;

        // Parse components. Fields are cut from the byte view so a multi-byte
        // character in the input becomes the documented `Err` instead of a
        // char-boundary slicing panic: this deserializer runs on persisted
        // documents, and the release profile aborts on panic.
        let bytes = s.as_bytes();
        if bytes.len() < 19
            || bytes[..19]
                .iter()
                .enumerate()
                .any(|(index, &c)| match index {
                    4 | 7 => c != b'-',
                    10 => !matches!(c, b'T' | b't' | b' '),
                    13 | 16 => c != b':',
                    _ => !c.is_ascii_digit(),
                })
        {
            return Err(DiagError::internal(format!("Invalid ISO 8601 format: {s}")).into());
        }

        let field = |range: std::ops::Range<usize>, label: &str| -> Result<u32, String> {
            let digits = std::str::from_utf8(&bytes[range])
                .map_err(|_| DiagError::internal(format!("Invalid {label}")))?;
            Ok(digits
                .parse::<u32>()
                .map_err(|_| DiagError::internal(format!("Invalid {label}")))?)
        };
        let year: i32 = std::str::from_utf8(&bytes[0..4])
            .map_err(|_| DiagError::internal("Invalid year"))?
            .parse()
            .map_err(|_| DiagError::internal("Invalid year"))?;
        let month = field(5..7, "month")?;
        let day = field(8..10, "day")?;
        let hour = field(11..13, "hour")?;
        let minute = field(14..16, "minute")?;
        let second = field(17..19, "second")?;

        // A malformed installation date must not roll into a different
        // month on the timeline or underflow the day-of-year arithmetic.
        let last_day = match month {
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            _ => 0,
        };
        if !(1..=last_day).contains(&day) || hour > 23 || minute > 59 || second > 59 {
            return Err(DiagError::internal("Invalid calendar date or time".to_owned()).into());
        }
        // Convert to Unix timestamp
        let days = ymd_to_days(year, month, day);
        let secs =
            days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);

        Ok(Self {
            secs: secs - offset_seconds,
        })
    }
}

/// Split a trailing numeric UTC offset (`[+-]HH:MM`, `[+-]HHMM` or `[+-]HH`)
/// off an ISO timestamp, returning the input without it and the offset in
/// seconds. A '-' at or before index 10 is the date separator, not an offset
/// delimiter. Retain compatibility with ignored nonnumeric trailing
/// annotations. A numeric offset must identify a real time of day.
fn split_utc_offset(s: &str) -> Option<(&str, i64)> {
    let Some(idx) = s.rfind(['+', '-']).filter(|&idx| idx >= 19) else {
        return Some((s, 0));
    };
    let sign_byte = s.as_bytes()[idx];
    let (kept, tail) = s.split_at(idx);
    // The sign rides through: `-05:00` means the local clock is five hours
    // BEHIND UTC, so the stored instant is local minus (-5h).
    let sign = if sign_byte == b'-' { -1 } else { 1 };
    let body = &tail[1..];
    if body.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        Some((kept, sign * offset_seconds(body)?))
    } else {
        Some((kept, 0))
    }
}

/// Seconds in an offset body without its sign: `HH`, `HH:MM` or `HHMM`.
/// Returns None when the body is not a well-formed offset.
fn offset_seconds(body: &str) -> Option<i64> {
    let (hours, minutes) = match body.as_bytes() {
        [h1, h2] => ([*h1, *h2], *b"00"),
        [h1, h2, b':', m1, m2] | [h1, h2, m1, m2] => ([*h1, *h2], [*m1, *m2]),
        _ => return None,
    };
    let pair = |digits: [u8; 2]| {
        digits
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| i64::from(digits[0] - b'0') * 10 + i64::from(digits[1] - b'0'))
    };
    let (h, m) = (pair(hours)?, pair(minutes)?);
    (h < 24 && m < 60).then_some(h * 3600 + m * 60)
}

/// Convert year/month/day to days since Unix epoch
// The algorithm's own invariants bound the narrowing casts: `y - era * 400`
// ("year of era") is 0..=399 by construction, so it never loses a sign or
// truncates.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn ymd_to_days(year: i32, month: u32, day: u32) -> i64 {
    // Algorithm from https://howardhinnant.github.io/date_algorithms.html
    let y = i64::from(if month <= 2 { year - 1 } else { year });
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::from(doe) - 719_468
}

/// Convert days since Unix epoch to year/month/day
// As above: "day of era" is 0..=146_096, and the reconstructed year fits i32
// for every timestamp an i64 second count can represent.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn days_to_ymd(days: i64) -> (i32, u32, u32) {
    // Algorithm from https://howardhinnant.github.io/date_algorithms.html
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m, d)
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_iso_string())
    }
}

impl Serialize for Timestamp {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_iso_string())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_iso_string(&s).map_err(serde::de::Error::custom)
    }
}

/// Format a system time in UTC for the diagnostic log.
#[must_use]
pub fn format_local_datetime(time: SystemTime) -> String {
    Timestamp::from_system_time(time).format("%Y-%m-%d %H:%M:%S")
}

/// Format just the UTC time portion (HH:MM:SS).
#[must_use]
pub fn format_time(time: SystemTime) -> String {
    Timestamp::from_system_time(time).format("%H:%M:%S")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_epoch_converts_the_date_and_time_as_one_instant() {
        let subsecond = UNIX_EPOCH - Duration::from_millis(1);
        assert_eq!(format_local_datetime(subsecond), "1969-12-31 23:59:59");
        assert_eq!(format_time(subsecond), "23:59:59");
        let one = Timestamp::from_secs(-1);
        assert_eq!(one.to_iso_string(), "1969-12-31T23:59:59Z");
        assert_eq!(one.format("%Y-%m-%d %H:%M:%S"), "1969-12-31 23:59:59");
        let offset = Timestamp::from_iso_string("1970-01-01T00:59:59+01:00").unwrap();
        assert_eq!(offset, one);
        let driver = parse_wmi_datetime("19680718120000.000000+000").unwrap();
        assert_eq!(driver.to_iso_string(), "1968-07-18T12:00:00Z");
        assert_eq!(
            Timestamp::from_iso_string(&driver.to_iso_string()).unwrap(),
            driver
        );
    }

    #[test]
    fn invalid_separators_and_out_of_range_numeric_offsets_cannot_shift_evidence() {
        for text in [
            "2026x02x28T00.00.00Z",
            "2026-02-28X00:00:00Z",
            "2026-02-28T00:00:00+25:00",
            "2026-02-28T00:00:00-0360",
            "2026-02-28T00:00:00+99",
        ] {
            assert!(Timestamp::from_iso_string(text).is_err(), "{text}");
        }
    }

    #[test]
    fn test_timestamp_roundtrip() {
        let ts = Timestamp::now();
        let iso = ts.to_iso_string();
        let parsed = Timestamp::from_iso_string(&iso).unwrap();
        assert_eq!(ts.secs, parsed.secs);
    }

    #[test]
    fn test_known_date() {
        // 2024-01-15T12:30:45Z
        let ts = Timestamp::from_iso_string("2024-01-15T12:30:45Z").unwrap();
        assert_eq!(ts.to_iso_string(), "2024-01-15T12:30:45Z");
    }

    #[test]
    fn test_epoch() {
        let ts = Timestamp::from_secs(0);
        assert_eq!(ts.to_iso_string(), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn numeric_utc_offset_is_subtracted() {
        // +02:00 means the local clock is two hours ahead of UTC.
        let positive = Timestamp::from_iso_string("2026-06-12T12:00:00+02:00").unwrap();
        assert_eq!(
            positive,
            Timestamp::from_iso_string("2026-06-12T10:00:00Z").unwrap()
        );
        assert_eq!(positive.to_iso_string(), "2026-06-12T10:00:00Z");

        // A negative offset shifts the other way.
        let negative = Timestamp::from_iso_string("2026-06-12T12:00:00-05:00").unwrap();
        assert_eq!(negative.to_iso_string(), "2026-06-12T17:00:00Z");

        // Compact spellings of the same offset agree with the colon form.
        assert_eq!(
            Timestamp::from_iso_string("2026-06-12T12:00:00+0200").unwrap(),
            positive
        );
        assert_eq!(
            Timestamp::from_iso_string("2026-06-12T12:00:00+02").unwrap(),
            positive
        );

        // Fractional seconds ride along and are dropped, offset or not.
        assert_eq!(
            Timestamp::from_iso_string("2026-06-12T15:30:45.1234567-07:00").unwrap(),
            Timestamp::from_iso_string("2026-06-12T22:30:45Z").unwrap()
        );
    }

    #[test]
    fn empty_or_impossible_calendar_fields_are_not_dates() {
        for value in [
            "2026-03-00T00:00:01Z",
            "2026-02-29T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-00-01T00:00:00Z",
            "2024-01-01T24:00:00Z",
        ] {
            assert!(Timestamp::from_iso_string(value).is_err());
        }
        assert!(Timestamp::from_iso_string("2024-02-29T00:00:00Z").is_ok());
    }

    #[test]
    fn z_and_offsetless_input_stay_utc() {
        let zulu = Timestamp::from_iso_string("2024-01-15T12:30:45Z").unwrap();
        // An absent designator is UTC, and the YYYY-MM-DD separators must not
        // be mistaken for a negative offset.
        assert_eq!(
            zulu,
            Timestamp::from_iso_string("2024-01-15T12:30:45").unwrap()
        );
        assert_eq!(
            zulu,
            Timestamp::from_iso_string("2024-01-15 12:30:45").unwrap()
        );
    }

    #[test]
    fn malformed_offset_is_ignored_not_invented() {
        // A sign followed by text that is not an offset shifts nothing.
        assert_eq!(
            Timestamp::from_iso_string("2026-06-12T12:00:00+junk").unwrap(),
            Timestamp::from_iso_string("2026-06-12T12:00:00Z").unwrap()
        );
    }

    #[test]
    fn non_ascii_input_is_an_error_not_a_panic() {
        // A multi-byte character inside the first 19 bytes used to panic on a
        // char-boundary slice; via `Deserialize` that aborted the process
        // (release profile sets panic = "abort").
        for input in [
            "\u{fffd}024-06-12T15:30:45",
            "2024-06-12T15:30:\u{45}5",
            "２０２4-06-12T15:30:45",
        ] {
            assert!(Timestamp::from_iso_string(input).is_err(), "{input:?}");
        }
    }
}

#[cfg(test)]
mod wmi_datetime_tests {
    use super::*;

    #[test]
    fn parses_cim_datetime_with_minute_offset() {
        // 15:30:45 local at UTC-300min (-5h) => 20:30:45 UTC
        let ts = parse_wmi_datetime("20240612153045.500000-300").unwrap();
        assert_eq!(ts.to_iso_string(), "2024-06-12T20:30:45Z");
        // Positive offset subtracts
        let ts = parse_wmi_datetime("20240612153045.000000+060").unwrap();
        assert_eq!(ts.to_iso_string(), "2024-06-12T14:30:45Z");
    }

    #[test]
    fn unspecified_offset_is_treated_as_utc() {
        // DriverDate commonly arrives as date-only with +***
        let ts = parse_wmi_datetime("20190312000000.000000+***").unwrap();
        assert_eq!(ts.to_iso_string(), "2019-03-12T00:00:00Z");
    }

    #[test]
    fn offset_uses_last_sign_not_first() {
        // The offset delimiter is the LAST sign; a stray sign earlier in the
        // string (e.g. a malformed fraction) must not steal the offset parse.
        let ts = parse_wmi_datetime("20240612153045.5-0-300").unwrap();
        assert_eq!(ts.to_iso_string(), "2024-06-12T20:30:45Z");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_wmi_datetime("20240612153045.000000+bad").is_none());
        assert!(parse_wmi_datetime("20240612153045.000000-1234").is_none());
        assert!(parse_wmi_datetime("").is_none());
        assert!(parse_wmi_datetime("2024-06-12T15:30:45Z").is_none());
        assert!(parse_wmi_datetime("notadate").is_none());
        assert!(parse_wmi_datetime("2024061").is_none());
    }
}
