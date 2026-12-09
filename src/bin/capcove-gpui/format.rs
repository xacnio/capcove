use chrono::{DateTime, Datelike, Local, TimeZone};

use crate::i18n::is_turkish;

const TR_MONTHS: [&str; 12] =
    ["Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık"];

/// `strftime` with Turkish month names when Turkish is active.
fn localized(time: &DateTime<Local>, pattern: &str) -> String {
    if !is_turkish() {
        return time.format(pattern).to_string();
    }
    let month = TR_MONTHS[time.month0() as usize];
    let short: String = month.chars().take(3).collect();
    time.format(&pattern.replace("%B", month).replace("%b", &short)).to_string()
}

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
    let tr = is_turkish();
    if diff < 5.0 {
        return if tr { "az önce" } else { "just now" }.into();
    }
    let start_of_today = Local
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .map(|d| d.timestamp_millis())
        .unwrap_or(0);
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if ms >= start_of_today && diff >= 3600.0 {
        return if tr { "Bugün" } else { "Today" }.into();
    }
    if ms >= start_of_today - DAY_MS && ms < start_of_today {
        return if tr { "Dün" } else { "Yesterday" }.into();
    }
    const UNITS: [(f64, &str, &str, &str); 7] = [
        (60.0, "second", "seconds", "saniye"),
        (60.0, "minute", "minutes", "dakika"),
        (24.0, "hour", "hours", "saat"),
        (7.0, "day", "days", "gün"),
        (4.345, "week", "weeks", "hafta"),
        (12.0, "month", "months", "ay"),
        (f64::INFINITY, "year", "years", "yıl"),
    ];
    for (size, one, many, turkish) in UNITS {
        if diff < size {
            let value = (diff.floor() as u64).max(1);
            if tr {
                return format!("{value} {turkish} önce");
            }
            return format!("{value} {} ago", if value == 1 { one } else { many });
        }
        diff /= size;
    }
    String::new()
}

pub fn when(ms: i64) -> String {
    let Some(time) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let clock = time.format(if is_turkish() { "%H:%M" } else { "%I:%M %p" }).to_string();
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
        .map(|time| localized(&time, if is_turkish() { "%-d %B %Y %H:%M:%S" } else { "%B %-d, %Y at %-I:%M:%S %p" }))
        .unwrap_or_default()
}

/// Date group label in the given `strftime` pattern, e.g. "DECEMBER 9, 2026".
pub fn date_label(ms: Option<i64>, pattern: &str) -> String {
    let pattern = match pattern {
        "%B %-d, %Y" if is_turkish() => "%-d %B %Y",
        other => other,
    };
    ms.and_then(|ms| Local.timestamp_millis_opt(ms).single())
        .map(|time| crate::i18n::upper(&localized(&time, pattern)))
        .unwrap_or_else(|| crate::i18n::upper(crate::i18n::t("Unknown date")))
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
    if is_turkish() {
        return match relative(ms).as_str() {
            rel @ ("Bugün" | "Dün") => format!("{rel}, {}", time.format("%H:%M")),
            _ => localized(&time, "%-d %b %Y, %H:%M"),
        };
    }
    match relative(ms).as_str() {
        rel @ ("Today" | "Yesterday") => format!("{rel}, {}", time.format("%I:%M %p")),
        _ => time.format("%b %-d, %Y, %-I:%M %p").to_string(),
    }
}
