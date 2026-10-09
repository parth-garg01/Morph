//! Failure D: a number parsed with the ambient locale's conventions.
//!
//! A config value "1.5" is documented as period-decimal. The buggy parser
//! trusts the process locale (C `localeconv`): under de_DE the period is a
//! thousands separator, so it reads 15. The fix parses the documented format.
//! The locale is set for real (`setlocale`) and verified; a locale that is
//! not installed is an invalid trial (exit 2), never a failure.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};

use crate::common::{env_f64, Args, Outcome};

#[cfg(not(windows))]
use libc::localeconv;

/// `libc` binds `localeconv` on every platform except Windows, although the
/// C runtime there has it. `lconv` starts with these two fields everywhere.
#[cfg(windows)]
#[repr(C)]
struct Lconv {
    decimal_point: *mut libc::c_char,
    thousands_sep: *mut libc::c_char,
}

#[cfg(windows)]
extern "C" {
    fn localeconv() -> *mut Lconv;
}

struct Known {
    base: &'static str,
    aliases: &'static [&'static str],
    decimal_point: &'static str,
}

const LOCALES: &[Known] = &[
    Known {
        base: "de_DE",
        aliases: &[
            "de_DE.UTF-8",
            "de_DE.utf8",
            "de_DE",
            "German_Germany.1252",
            "de-DE",
        ],
        decimal_point: ",",
    },
    Known {
        base: "fr_FR",
        aliases: &[
            "fr_FR.UTF-8",
            "fr_FR.utf8",
            "fr_FR",
            "French_France.1252",
            "fr-FR",
        ],
        decimal_point: ",",
    },
    Known {
        base: "en_US",
        aliases: &[
            "en_US.UTF-8",
            "en_US.utf8",
            "en_US",
            "English_United States.1252",
            "en-US",
        ],
        decimal_point: ".",
    },
    Known {
        base: "en_IN",
        aliases: &[
            "en_IN.UTF-8",
            "en_IN.utf8",
            "en_IN",
            "English_India.1252",
            "en-IN",
        ],
        decimal_point: ".",
    },
];

const NEUTRAL: [&str; 5] = ["", "C", "POSIX", "C.UTF-8", "C.utf8"];

fn base_name(requested: &str) -> String {
    requested
        .split('.')
        .next()
        .unwrap_or("")
        .split('@')
        .next()
        .unwrap_or("")
        .replace('-', "_")
}

fn known(requested: &str) -> Option<&'static Known> {
    let b = base_name(requested);
    LOCALES.iter().find(|k| k.base == b)
}

/// The locale the environment asks for (Morph exports LC_ALL and LANG).
fn env_requested() -> Option<String> {
    ["LC_ALL", "LC_NUMERIC", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|x| !NEUTRAL.contains(&x.as_str())))
}

/// (decimal point, thousands separator) of the current C locale.
fn conventions() -> (String, String) {
    // SAFETY: localeconv returns a pointer to static storage that stays
    // valid until the next setlocale; we copy the strings out immediately.
    unsafe {
        let lc = localeconv();
        if lc.is_null() {
            return (".".into(), String::new());
        }
        let s = |p: *mut libc::c_char| {
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        (s((*lc).decimal_point), s((*lc).thousands_sep))
    }
}

fn set_locale(name: &str) -> Option<String> {
    let c = CString::new(name).ok()?;
    // SAFETY: setlocale with a valid NUL-terminated string; this program is
    // single-threaded at this point.
    let r = unsafe { libc::setlocale(libc::LC_ALL, c.as_ptr()) };
    if r.is_null() {
        None
    } else {
        // SAFETY: a non-null result is a valid C string owned by libc.
        Some(unsafe { CStr::from_ptr(r) }.to_string_lossy().into_owned())
    }
}

/// Set `requested` and verify its decimal point; `Err` means an invalid trial.
fn apply(requested: Option<&str>) -> Result<String, String> {
    let Some(req) = requested else {
        return Ok(set_locale("").unwrap_or_else(|| "C".into()));
    };
    let Some(entry) = known(req) else {
        let names: Vec<&str> = LOCALES.iter().map(|k| k.base).collect();
        return Err(format!(
            "locale '{req}' is not registered in this fixture, so its numeric convention cannot be verified. Known: {}",
            names.join(", ")
        ));
    };
    let mut candidates = vec![req.to_string()];
    candidates.extend(entry.aliases.iter().filter(|a| **a != req).map(|a| a.to_string()));
    for c in &candidates {
        if set_locale(c).is_some() {
            if conventions().0 == entry.decimal_point {
                return Ok(c.clone());
            }
            set_locale("C");
        }
    }
    Err(format!(
        "locale '{req}' is not installed, or did not take effect (expected decimal_point '{}'; tried: {}); generate it, see docs/faultyapps.md section 6",
        entry.decimal_point,
        candidates.join(", ")
    ))
}

/// The bug: Python's `locale.atof`, trusting the ambient conventions.
fn parse_buggy(raw: &str) -> Result<f64, String> {
    let (dp, ts) = conventions();
    let mut s = raw.to_string();
    if !ts.is_empty() {
        s = s.replace(&ts, "");
    }
    if !dp.is_empty() && dp != "." {
        s = s.replace(&dp, ".");
    }
    s.trim()
        .parse::<f64>()
        .map_err(|_| format!("could not convert string to float: '{raw}'"))
}

/// The fix: the format is documented as period-decimal.
fn parse_fixed(raw: &str) -> Result<f64, String> {
    raw.trim()
        .parse::<f64>()
        .map_err(|_| format!("could not convert string to float: '{raw}'"))
}

fn py_repr(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

pub fn main(args: &Args) -> i32 {
    let raw = std::env::var("MORPH_D_RAW").unwrap_or_else(|_| "1.5".into());
    let expected = env_f64("MORPH_D_EXPECTED", 1.5);
    let explicit = args
        .option("locale")
        .map(String::from)
        .or_else(|| std::env::var("MORPH_D_LOCALE").ok().filter(|v| !v.is_empty()));
    let requested = explicit
        .clone()
        .or_else(|| env_requested().filter(|e| known(e).is_some()));
    let outcome = match apply(requested.as_deref()) {
        Err(e) => Outcome::new("error", Some("LocaleUnavailable"), 0, e),
        Ok(applied) => {
            let parsed = if args.fixed {
                parse_fixed(&raw)
            } else {
                parse_buggy(&raw)
            };
            match parsed {
                Ok(v) if (v - expected).abs() < 1e-6 => Outcome::new("pass", None, 0, format!("parsed '{raw}' as {} under {applied}", py_repr(v))),
                Ok(v) => Outcome::new(
                    "fail",
                    Some("LocaleParseMismatch"),
                    0,
                    format!(
                        "parsed '{raw}' as {}, expected {} under {applied} (decimal point read as thousands separator)",
                        py_repr(v),
                        py_repr(expected)
                    ),
                ),
                Err(e) => Outcome::new("fail", Some("ValueError"), 0, format!("{e} under {applied}")),
            }
        }
    };
    let shown = requested.unwrap_or_else(|| "ambient".into());
    outcome.finish(args, |o| {
        format!("[locale_parse] {}  locale={shown}\n  {}", o.label(), o.detail)
    })
}
