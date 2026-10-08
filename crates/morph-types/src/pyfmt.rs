//! Number formatting that matches the text the Python implementation produced.
//!
//! Summaries and validation messages are part of the user-facing contract (the
//! dashboard shows them verbatim), so `%g`, `{x!r}` and friends are reproduced
//! here exactly rather than approximated with Rust's own `{}`.

use serde_json::Value;

/// Python's `format(x, ".{precision}g")`.
pub fn fmt_g(x: f64, precision: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let p = precision.max(1);
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    // Round to p significant digits first; the exponent decides the style.
    let sci = format!("{:.*e}", p - 1, x);
    let (mantissa, exp) = sci.split_once('e').expect("exponent form");
    let exp: i32 = exp.parse().expect("integer exponent");
    if (-4..p as i32).contains(&exp) {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        strip_zeros(&format!("{x:.decimals$}"))
    } else {
        let m = strip_zeros(mantissa);
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{m}e{sign}{:02}", exp.abs())
    }
}

/// Python's default `%g` / `:g` (six significant digits).
pub fn g(x: f64) -> String {
    fmt_g(x, 6)
}

fn strip_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Python's `repr(float)`: shortest round-trip text, always with a decimal
/// point or exponent (`120.0`, `0.25`, `1e-05`, `1e+16`).
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let a = x.abs();
    if a != 0.0 && !(1e-4..1e16).contains(&a) {
        let s = format!("{x:e}");
        let (m, e) = s.split_once('e').expect("exponent form");
        let e: i32 = e.parse().expect("integer exponent");
        let sign = if e < 0 { '-' } else { '+' };
        return format!("{m}e{sign}{:02}", e.abs());
    }
    let s = format!("{x}");
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

/// How Python's f-string `{value}` renders a JSON value that came from a
/// pydantic `Any` field: integers stay integers, floats use `repr`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// How Python's `{value!r}` renders a JSON value (strings get quotes).
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{s}'"),
        other => py_str(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g_matches_python() {
        assert_eq!(fmt_g(102.33, 3), "102");
        assert_eq!(fmt_g(0.0098, 3), "0.0098");
        assert_eq!(fmt_g(0.023809523809523808, 4), "0.02381");
        assert_eq!(fmt_g(1234567.0, 3), "1.23e+06");
        assert_eq!(fmt_g(0.00001234, 3), "1.23e-05");
        assert_eq!(g(0.05), "0.05");
        assert_eq!(g(100.0), "100");
        assert_eq!(fmt_g(60.0, 3), "60");
        assert_eq!(g(1.0), "1");
    }

    #[test]
    fn repr_matches_python() {
        assert_eq!(float_repr(120.0), "120.0");
        assert_eq!(float_repr(0.25), "0.25");
        assert_eq!(float_repr(1e-5), "1e-05");
        assert_eq!(float_repr(-3.5), "-3.5");
        assert_eq!(py_repr(&Value::String("x".into())), "'x'");
        assert_eq!(py_str(&serde_json::json!(64)), "64");
    }
}
