//! Locale and timezone hand-off to the child.

use chrono::{Offset, Utc};
use chrono_tz::Tz;

/// `en-IN` becomes `en_IN.UTF-8`; values already POSIX (`de_DE.UTF-8`, `C`)
/// pass through.
pub fn to_posix_locale(value: &str) -> String {
    let v = value.trim();
    if v.is_empty() || v == "C" || v == "POSIX" || v.contains(['_', '.', '@']) {
        return v.to_string();
    }
    let parts: Vec<&str> = v.split('-').collect();
    if parts.len() >= 2 && !parts[0].is_empty() && parts[0].chars().all(char::is_alphabetic) {
        return format!("{}_{}.UTF-8", parts[0].to_lowercase(), parts[1].to_uppercase());
    }
    v.to_string()
}

/// The MSVC C runtime reads `TZ` only as `tzn[+-]hh[:mm]`, with west of UTC
/// positive: `Asia/Kolkata` becomes `MRP-5:30`. `None` for an unknown zone.
pub fn windows_tz_value(name: &str) -> Option<String> {
    let tz: Tz = if name.is_empty() {
        Tz::UTC
    } else {
        name.parse().ok()?
    };
    let offset_s = Utc::now().with_timezone(&tz).offset().fix().local_minus_utc();
    let minutes = -(offset_s.div_euclid(60));
    let (hours, mins) = (minutes.abs() / 60, minutes.abs() % 60);
    let sign = if minutes < 0 { '-' } else { '+' };
    Some(if mins != 0 {
        format!("MRP{sign}{hours}:{mins:02}")
    } else {
        format!("MRP{sign}{hours}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_locales() {
        assert_eq!(to_posix_locale("en-IN"), "en_IN.UTF-8");
        assert_eq!(to_posix_locale("de_DE.UTF-8"), "de_DE.UTF-8");
        assert_eq!(to_posix_locale("C"), "C");
        assert_eq!(to_posix_locale("klingon"), "klingon");
    }

    #[test]
    fn windows_offsets() {
        assert_eq!(windows_tz_value("Asia/Kolkata").as_deref(), Some("MRP-5:30"));
        assert_eq!(windows_tz_value("UTC").as_deref(), Some("MRP+0"));
        assert_eq!(windows_tz_value("Nowhere/Land"), None);
    }
}
