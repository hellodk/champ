//! Shared UTC and RFC3339 timestamp formatting and parsing helpers.
//!
//! Centralizes civil date conversion (Howard Hinnant algorithm) and timestamp
//! formatting across indexing, sessions, reviews, teams, and JSONL logs.

use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl UtcDateTime {
    /// Format as RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
    pub fn to_rfc3339(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// Format as human-readable UTC (`DD Mon YYYY, HH:MM:SS UTC`).
    pub fn to_human_utc(self) -> String {
        let month = month_abbrev(self.month);
        format!(
            "{:02} {} {:04}, {:02}:{:02}:{:02} UTC",
            self.day, month, self.year, self.hour, self.minute, self.second
        )
    }
}

fn month_abbrev(month: u32) -> &'static str {
    MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("???")
}

/// Howard Hinnant `civil_from_days` algorithm (public domain): days since Unix epoch -> `(year, month, day)`.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

/// Howard Hinnant `days_from_civil` algorithm (public domain): `(year, month, day)` -> days since Unix epoch.
pub fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut y = year as i64;
    let m = month as i64;
    let d = day as i64;
    y -= if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * if m > 2 { m - 3 } else { m + 9 } + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Convert Unix timestamp in seconds to [`UtcDateTime`].
pub fn unix_secs_to_utc(secs: i64) -> UtcDateTime {
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    UtcDateTime {
        year: year as i32,
        month: month as u32,
        day: day as u32,
        hour: (time / 3600) as u32,
        minute: ((time % 3600) / 60) as u32,
        second: (time % 60) as u32,
    }
}

/// Convert [`UtcDateTime`] back to Unix timestamp in seconds.
pub fn utc_to_unix_secs(dt: UtcDateTime) -> Option<i64> {
    if dt.hour >= 24 || dt.minute >= 60 || dt.second >= 60 {
        return None;
    }
    let days = days_from_civil(dt.year, dt.month, dt.day)?;
    // Reject impossible calendar dates like Feb 30 by verifying round-trip.
    let (ry, rm, rd) = civil_from_days(days);
    if ry != dt.year as i64 || rm != dt.month as i64 || rd != dt.day as i64 {
        return None;
    }
    Some(days * 86_400 + dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64)
}

/// Current Unix epoch time in milliseconds.
pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Format Unix seconds as RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_rfc3339_utc(secs: i64) -> String {
    unix_secs_to_utc(secs).to_rfc3339()
}

/// Format Unix milliseconds as RFC3339 UTC with millisecond precision (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn format_rfc3339_utc_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let dt = unix_secs_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second, millis
    )
}

/// Current UTC time as RFC3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_rfc3339_utc(secs)
}

/// Current UTC time as RFC3339 with millisecond precision (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn now_rfc3339_utc_millis() -> String {
    format_rfc3339_utc_millis(now_unix_ms())
}

/// Parse an RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)`) into UTC.
pub fn parse_rfc3339_utc(input: &str) -> Result<UtcDateTime, String> {
    let trimmed = input.trim();
    let (date_str, time_and_tz) = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once('t'))
        .ok_or_else(|| format!("invalid RFC3339 timestamp: '{trimmed}'"))?;

    let mut date_parts = date_str.split('-');
    let year: i32 = date_parts
        .next()
        .ok_or_else(|| "missing year".to_string())?
        .parse()
        .map_err(|_| "invalid year".to_string())?;
    let month: u32 = date_parts
        .next()
        .ok_or_else(|| "missing month".to_string())?
        .parse()
        .map_err(|_| "invalid month".to_string())?;
    let day: u32 = date_parts
        .next()
        .ok_or_else(|| "missing day".to_string())?
        .parse()
        .map_err(|_| "invalid day".to_string())?;
    if date_parts.next().is_some() {
        return Err(format!("invalid date component: '{date_str}'"));
    }

    let (time_body, offset_secs) = if let Some(body) = time_and_tz
        .strip_suffix('Z')
        .or_else(|| time_and_tz.strip_suffix('z'))
    {
        (body, 0i64)
    } else if let Some(pos) = time_and_tz.rfind(['+', '-']) {
        let (body, tz) = time_and_tz.split_at(pos);
        let sign = if tz.starts_with('-') { -1i64 } else { 1i64 };
        let (oh, om) = tz[1..]
            .split_once(':')
            .ok_or_else(|| format!("invalid timezone offset: '{tz}'"))?;
        let off_h: i64 = oh
            .parse()
            .map_err(|_| format!("invalid timezone offset hour: '{tz}'"))?;
        let off_m: i64 = om
            .parse()
            .map_err(|_| format!("invalid timezone offset minute: '{tz}'"))?;
        if off_h > 23 || off_m > 59 {
            return Err(format!("out-of-range timezone offset: '{tz}'"));
        }
        (body, sign * (off_h * 3600 + off_m * 60))
    } else {
        (time_and_tz, 0i64)
    };

    let time_hms = time_body.split('.').next().unwrap_or(time_body);
    let mut tp = time_hms.split(':');
    let hour: u32 = tp
        .next()
        .ok_or_else(|| "missing hour".to_string())?
        .parse()
        .map_err(|_| "invalid hour".to_string())?;
    let minute: u32 = tp
        .next()
        .ok_or_else(|| "missing minute".to_string())?
        .parse()
        .map_err(|_| "invalid minute".to_string())?;
    let second: u32 = tp
        .next()
        .unwrap_or("0")
        .parse()
        .map_err(|_| "invalid second".to_string())?;
    if tp.next().is_some() {
        return Err(format!("invalid time component: '{time_hms}'"));
    }

    let local_dt = UtcDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    };
    let local_secs =
        utc_to_unix_secs(local_dt).ok_or_else(|| format!("invalid calendar date: '{trimmed}'"))?;
    Ok(unix_secs_to_utc(local_secs - offset_secs))
}

/// Format an RFC3339 timestamp as a human-readable UTC string (`DD Mon YYYY, HH:MM:SS UTC`).
pub fn format_rfc3339_human_utc(iso: &str) -> Result<String, String> {
    Ok(parse_rfc3339_utc(iso)?.to_human_utc())
}

/// Format a Unix millisecond timestamp using an explicit minute offset and timezone label.
pub fn format_unix_ms_with_offset(ms: i64, offset_minutes: i64, tz_label: &str) -> String {
    if ms <= 0 {
        return "unknown".to_string();
    }
    let shifted_secs = ms.div_euclid(1000) + offset_minutes * 60;
    let dt = unix_secs_to_utc(shifted_secs);
    format!(
        "{:02} {} {:04}, {:02}:{:02}:{:02} {}",
        dt.day,
        month_abbrev(dt.month),
        dt.year,
        dt.hour,
        dt.minute,
        dt.second,
        tz_label
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_rfc3339_utc_round_trip() {
        let iso = "2026-06-02T11:00:45.000Z";
        let dt = parse_rfc3339_utc(iso).expect("valid rfc3339");
        assert_eq!(
            dt,
            UtcDateTime {
                year: 2026,
                month: 6,
                day: 2,
                hour: 11,
                minute: 0,
                second: 45,
            }
        );
        assert_eq!(dt.to_rfc3339(), "2026-06-02T11:00:45Z");
        assert_eq!(
            format_rfc3339_human_utc(iso).unwrap(),
            "02 Jun 2026, 11:00:45 UTC"
        );
    }

    #[test]
    fn parses_rfc3339_with_timezone_offset_into_utc() {
        let dt = parse_rfc3339_utc("2026-06-02T16:30:45+05:30").expect("valid offset");
        assert_eq!(dt.to_rfc3339(), "2026-06-02T11:00:45Z");

        let dt_neg = parse_rfc3339_utc("2026-06-02T07:00:45-04:00").expect("valid negative offset");
        assert_eq!(dt_neg.to_rfc3339(), "2026-06-02T11:00:45Z");
    }

    #[test]
    fn handles_epoch_leap_days_and_invalid_dates() {
        assert_eq!(format_rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_rfc3339_utc_millis(1_766_145_600_123),
            "2025-12-19T12:00:00.123Z"
        );
        assert!(parse_rfc3339_utc("2024-02-29T23:59:59Z").is_ok());
        assert!(parse_rfc3339_utc("2025-02-29T00:00:00Z").is_err());
        assert!(parse_rfc3339_utc("not-a-timestamp").is_err());
    }

    #[test]
    fn formats_unix_ms_with_explicit_offset() {
        assert_eq!(
            format_unix_ms_with_offset(1_766_145_600_000, 0, "UTC"),
            "19 Dec 2025, 12:00:00 UTC"
        );
        assert_eq!(
            format_unix_ms_with_offset(1_766_145_600_000, 330, "IST"),
            "19 Dec 2025, 17:30:00 IST"
        );
        assert_eq!(format_unix_ms_with_offset(0, 0, "UTC"), "unknown");
    }
}
