use chrono::{Datelike, Local, TimeZone};

pub fn duration(secs: f64) -> String {
    let total = secs.round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

pub fn bytes_rail(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    scaled(bytes, &["B", "KB", "MB", "GB", "TB"])
}

pub fn bytes_card(bytes: u64) -> String {
    scaled(bytes, &["B", "KB", "MB", "GB"])
}

fn scaled(bytes: u64, units: &[&str]) -> String {
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

pub fn relative(ms: i64) -> String {
    let now = Local::now();
    let mut diff = ((now.timestamp_millis() - ms).max(0) as f64) / 1000.0;
    if diff < 5.0 {
        return "just now".into();
    }
    let start_of_today = Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .map(|d| d.timestamp_millis())
        .unwrap_or(0);
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if ms >= start_of_today && diff >= 3600.0 {
        return "Today".into();
    }
    if ms >= start_of_today - DAY_MS && ms < start_of_today {
        return "Yesterday".into();
    }
    const UNITS: [(f64, &str, &str); 7] = [
        (60.0, "second", "seconds"),
        (60.0, "minute", "minutes"),
        (24.0, "hour", "hours"),
        (7.0, "day", "days"),
        (4.345, "week", "weeks"),
        (12.0, "month", "months"),
        (f64::INFINITY, "year", "years"),
    ];
    for (size, one, many) in UNITS {
        if diff < size {
            let value = (diff.floor() as u64).max(1);
            return format!("{value} {} ago", if value == 1 { one } else { many });
        }
        diff /= size;
    }
    String::new()
}

pub fn when(ms: i64) -> String {
    let Some(time) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let clock = time.format("%I:%M %p").to_string();
    match relative(ms) {
        rel if rel.is_empty() => clock,
        rel => format!("{rel}, {clock}"),
    }
}

/// e.g. "December 3, 2026 at 1:37:27 AM".
pub fn full_date(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|time| time.format("%B %-d, %Y at %-I:%M:%S %p").to_string())
        .unwrap_or_default()
}

/// Date group label in the given `strftime` pattern, e.g. "DECEMBER 9, 2026".
pub fn date_label(ms: Option<i64>, pattern: &str) -> String {
    ms.and_then(|ms| Local.timestamp_millis_opt(ms).single())
        .map(|time| time.format(pattern).to_string().to_uppercase())
        .unwrap_or_else(|| "UNKNOWN DATE".into())
}

/// Playback time, e.g. "3:01" or "1:02:03".
pub fn clock(secs: f64) -> String {
    let total = secs.max(0.).floor() as u64;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// "Today, 03:45 PM" for the last two days, else "Dec 3, 2026, 1:35 AM".
pub fn player_when(ms: i64) -> String {
    let Some(time) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    match relative(ms).as_str() {
        rel @ ("Today" | "Yesterday") => format!("{rel}, {}", time.format("%I:%M %p")),
        _ => time.format("%b %-d, %Y, %-I:%M %p").to_string(),
    }
}
