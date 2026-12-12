//! Civil dates from millisecond timestamps, with no date crate. Signal stamps
//! are UTC millis; everything a human reads is local, so each function takes
//! the offset explicitly rather than guessing.

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Seconds east of UTC, read once from `date +%z`. A DST change therefore needs
/// a restart, which is cheaper than carrying a tz database for a chat log.
pub fn local_offset_secs() -> i64 {
    let Ok(out) = Command::new("date").arg("+%z").output() else {
        return 0;
    };
    parse_offset(String::from_utf8_lossy(&out.stdout).trim()).unwrap_or(0)
}

fn parse_offset(z: &str) -> Option<i64> {
    let (sign, rest) = match z.as_bytes().first()? {
        b'+' => (1, &z[1..]),
        b'-' => (-1, &z[1..]),
        _ => (1, z),
    };
    if rest.len() < 4 {
        return None;
    }
    let h: i64 = rest[..2].parse().ok()?;
    let m: i64 = rest[2..4].parse().ok()?;
    Some(sign * (h * 3600 + m * 60))
}

// Hinnant's civil calendar algorithms. Days are days since 1970-01-01.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Floor division, so timestamps before 1970 and negative offsets still land
/// on the right day.
fn floor_div(a: i64, b: i64) -> i64 {
    if a >= 0 { a / b } else { -((-a + b - 1) / b) }
}

/// YYYY-MM-DD of the local day a timestamp falls in. Also the log file name.
pub fn local_date(ms: i64, offset_secs: i64) -> String {
    let day = floor_div(ms / 1000 + offset_secs, 86_400);
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn local_hhmm(ms: i64, offset_secs: i64) -> String {
    let secs = ms / 1000 + offset_secs;
    let in_day = secs - floor_div(secs, 86_400) * 86_400;
    format!("{:02}:{:02}", in_day / 3600, (in_day % 3600) / 60)
}

/// Millis at local midnight starting the given day.
fn midnight_ms(y: i64, m: i64, d: i64, offset_secs: i64) -> i64 {
    (days_from_civil(y, m, d) * 86_400 - offset_secs) * 1000
}

fn parse_ymd(s: &str) -> Option<(i64, i64, i64)> {
    let mut it = s.split('-');
    let y = it.next()?.parse().ok()?;
    let m = it.next()?.parse().ok()?;
    let d = it.next()?.parse().ok()?;
    if it.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

/// What /summarize accepts after the command word. Returns the half-open
/// window [from, to) in UTC millis.
pub fn parse_window(spec: &str, now_ms: i64, offset_secs: i64) -> Result<(i64, i64), String> {
    let s = spec.trim().to_ascii_lowercase();
    let day_ms = 86_400_000;
    let today = {
        let (y, m, d) = {
            let day = floor_div(now_ms / 1000 + offset_secs, 86_400);
            civil_from_days(day)
        };
        midnight_ms(y, m, d, offset_secs)
    };

    if s.is_empty() {
        return Ok((now_ms - 12 * 3600 * 1000, now_ms));
    }
    match s.as_str() {
        "today" => return Ok((today, now_ms)),
        "yesterday" => return Ok((today - day_ms, today)),
        _ => {}
    }

    if let Some((a, b)) = s.split_once("..") {
        let (ay, am, ad) = parse_ymd(a.trim()).ok_or_else(|| bad(&s))?;
        let (by, bm, bd) = parse_ymd(b.trim()).ok_or_else(|| bad(&s))?;
        // Both ends inclusive: a one-day window written as X..X means all of X.
        return Ok((
            midnight_ms(ay, am, ad, offset_secs),
            midnight_ms(by, bm, bd, offset_secs) + day_ms,
        ));
    }
    if let Some((y, m, d)) = parse_ymd(&s) {
        let start = midnight_ms(y, m, d, offset_secs);
        return Ok((start, start + day_ms));
    }

    // 90m, 6h, 3d
    let (num, unit) = s.split_at(s.len() - 1);
    let n: i64 = num.trim().parse().map_err(|_| bad(&s))?;
    if n <= 0 {
        return Err(bad(&s));
    }
    let span = match unit {
        "m" => n * 60_000,
        "h" => n * 3_600_000,
        "d" => n * day_ms,
        _ => return Err(bad(&s)),
    };
    Ok((now_ms - span, now_ms))
}

fn bad(s: &str) -> String {
    format!(
        "cannot read \"{s}\" as a time window; try 6h, 2d, today, yesterday or 2026-12-01..2026-12-03"
    )
}

/// Local days the window touches, oldest first, as log file stems.
pub fn days_in(from_ms: i64, to_ms: i64, offset_secs: i64) -> Vec<String> {
    let first = floor_div(from_ms / 1000 + offset_secs, 86_400);
    let last = floor_div((to_ms - 1).max(from_ms) / 1000 + offset_secs, 86_400);
    (first..=last)
        .map(|day| {
            let (y, m, d) = civil_from_days(day);
            format!("{y:04}-{m:02}-{d:02}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CEST: i64 = 2 * 3600;

    #[test]
    fn civil_round_trip() {
        for (y, m, d) in [
            (1970, 1, 1),
            (2000, 2, 29),
            (2026, 12, 5),
            (2027, 3, 1),
            (1969, 12, 31),
        ] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn offsets() {
        assert_eq!(parse_offset("+0200"), Some(7200));
        assert_eq!(parse_offset("-0530"), Some(-19800));
        assert_eq!(parse_offset("+0000"), Some(0));
        assert_eq!(parse_offset("x"), None);
    }

    #[test]
    fn local_day_boundaries() {
        // 2026-12-05 23:30 UTC is already the 6th in +02:00
        let ms = (days_from_civil(2026, 12, 5) * 86_400 + 23 * 3600 + 1800) * 1000;
        assert_eq!(local_date(ms, 0), "2026-12-05");
        assert_eq!(local_date(ms, CEST), "2026-12-06");
        assert_eq!(local_hhmm(ms, 0), "23:30");
        assert_eq!(local_hhmm(ms, CEST), "01:30");
    }

    #[test]
    fn windows() {
        let now = (days_from_civil(2026, 12, 5) * 86_400 + 12 * 3600) * 1000;
        assert_eq!(parse_window("6h", now, 0).unwrap(), (now - 21_600_000, now));
        assert_eq!(parse_window("90m", now, 0).unwrap(), (now - 5_400_000, now));

        let (from, to) = parse_window("today", now, 0).unwrap();
        assert_eq!(local_date(from, 0), "2026-12-05");
        assert_eq!(to, now);

        let (from, to) = parse_window("yesterday", now, 0).unwrap();
        assert_eq!(local_date(from, 0), "2026-12-04");
        assert_eq!(local_date(to - 1, 0), "2026-12-04");

        // inclusive on both ends
        let (from, to) = parse_window("2026-12-01..2026-12-03", now, 0).unwrap();
        assert_eq!(days_in(from, to, 0).len(), 3);
        let (from, to) = parse_window("2026-12-01", now, 0).unwrap();
        assert_eq!(days_in(from, to, 0), vec!["2026-12-01"]);

        for bad in ["", "0h", "-2h", "soon", "2026-13-01", "6y"] {
            if bad.is_empty() {
                continue;
            }
            assert!(parse_window(bad, now, 0).is_err(), "{bad} should not parse");
        }
        // empty means the default window, not an error
        assert!(parse_window("", now, 0).is_ok());
    }

    #[test]
    fn empty_window_is_half_a_day() {
        let now = 1_765_000_000_000;
        let (from, to) = parse_window("  ", now, CEST).unwrap();
        assert_eq!(to, now);
        assert_eq!(to - from, 12 * 3_600_000);
    }
}
