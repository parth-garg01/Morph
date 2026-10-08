//! Failure F: "tomorrow" computed as 24 elapsed hours.
//!
//! A scheduler adds 86 400 s to "2018-11-03 23:30" local time. In
//! America/Sao_Paulo DST began at midnight that night, so the day was 23 h
//! long and the next run lands at 00:30 on the 5th instead of 23:30 on the
//! 4th. The fix adds one calendar day of wall-clock time. An unknown zone is
//! an invalid trial.

use chrono::{Duration, LocalResult, NaiveDateTime, TimeZone};
use chrono_tz::Tz;

use crate::common::{Args, Outcome};

fn resolve(zone: &str) -> Result<Tz, String> {
    zone.parse::<Tz>()
        .map_err(|_| format!("timezone '{zone}' is not a known IANA zone on this host (tzdata missing?); see docs/faultyapps.md section 6"))
}

fn local(tz: Tz, naive: NaiveDateTime) -> chrono::DateTime<Tz> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t,
        // A wall time inside a DST gap does not exist; mktime moves it forward an hour.
        LocalResult::None => tz
            .from_local_datetime(&(naive + Duration::hours(1)))
            .earliest()
            .expect("after the gap"),
    }
}

pub fn main(args: &Args) -> i32 {
    let anchor_text = std::env::var("MORPH_F_ANCHOR").unwrap_or_else(|_| "2018-11-03 23:30".into());
    let explicit = args
        .option("tz")
        .map(String::from)
        .or_else(|| std::env::var("MORPH_F_TZ").ok().filter(|v| !v.is_empty()));
    let zone = explicit.clone().or_else(|| {
        std::env::var("TZ")
            .ok()
            .map(|t| t.trim_start_matches(':').to_string())
            .filter(|t| !t.is_empty())
    });
    let resolved = match &zone {
        Some(z) => resolve(z).map(|tz| (tz, z.clone())),
        None => {
            let host = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
            resolve(&host).map(|tz| (tz, host))
        }
    };
    let outcome = match (
        resolved,
        NaiveDateTime::parse_from_str(&anchor_text, "%Y-%m-%d %H:%M"),
    ) {
        (Err(e), _) => Outcome::new("error", Some("TimezoneUnavailable"), 0, e),
        (_, Err(e)) => Outcome::new("error", Some("BadAnchor"), 0, format!("MORPH_F_ANCHOR: {e}")),
        (Ok((tz, label)), Ok(anchor_naive)) => {
            let anchor = local(tz, anchor_naive);
            let want = anchor_naive + Duration::days(1);
            let got = if args.fixed {
                local(tz, want)
            } else {
                anchor + Duration::seconds(86_400)
            };
            let got_naive = got.naive_local();
            let stamp = got.format("%Y-%m-%d %H:%M %Z");
            if got_naive == want {
                Outcome::new("pass", None, 0, format!("next run {stamp} under {label}"))
            } else {
                let delta_h = (got_naive - want).num_minutes() as f64 / 60.0;
                Outcome::new(
                    "fail",
                    Some("ScheduleDrift"),
                    0,
                    format!(
                        "next run scheduled {stamp}, expected {} under {label} ({delta_h:+.0} h: the calendar day was not 24 h long)",
                        want.format("%Y-%m-%d %H:%M")
                    ),
                )
            }
        }
    };
    let shown = zone.unwrap_or_else(|| "host".into());
    outcome.finish(args, |o| {
        format!(
            "[tz_dst] {}  tz={shown}{}\n  {}",
            o.label(),
            if args.fixed {
                "  (--fixed: wall-clock arithmetic)"
            } else {
                ""
            },
            o.detail
        )
    })
}
