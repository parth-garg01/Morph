//! Best-effort extraction of an error type, message and stack trace from a
//! process's output, so a failure can be classified without the target
//! cooperating. Recognises Python tracebacks, JVM exceptions and bare
//! `Type: message` lines.

use std::sync::OnceLock;

use regex::Regex;

fn final_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"^(?:[A-Za-z_][A-Za-z0-9_]*\.)*",
            r"(?P<type>[A-Za-z_][A-Za-z0-9_]*",
            r"(?:Error|Exception|Exit|Interrupt|Warning|Expired|Timeout|Failure|Fault|",
            r"Abort|Aborted|Lost|Refused|Denied|Unavailable|NotFound|Overflow|Underflow)",
            r"|SystemExit|KeyboardInterrupt|StopIteration|StopAsyncIteration|GeneratorExit)",
            r"(?::[ \t]*(?P<msg>.*?))?[ \t]*$",
        ))
        .expect("valid final-line pattern")
    })
}

fn java_exc() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r#"(?m)(?:Exception in thread "[^"]*"|Caused by:)\s+"#,
            r"(?:[\w$]+\.)*(?P<type>[\w$]+(?:Error|Exception))",
            r"(?::[ \t]*(?P<msg>.*?))?[ \t]*$",
        ))
        .expect("valid JVM pattern")
    })
}

const PY_TRACEBACK_HEADER: &str = "Traceback (most recent call last):";

/// `(type, message)` from the line that best identifies the failure: the JVM
/// header first, otherwise the last matching line, so a chained traceback
/// resolves to the exception that actually ended the process.
fn best_match(text: &str) -> Option<(String, Option<String>)> {
    let grab = |c: regex::Captures<'_>| {
        let t = c.name("type").map(|m| m.as_str().to_string())?;
        let msg = c
            .name("msg")
            .map(|m| m.as_str().trim().to_string())
            .filter(|m| !m.is_empty());
        Some((t, msg))
    };
    if let Some(c) = java_exc().captures(text) {
        return grab(c);
    }
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .find_map(|l| final_line().captures(l).and_then(grab))
}

fn sources<'a>(stderr: &'a str, stdout: &'a str) -> impl Iterator<Item = &'a str> {
    [stderr, stdout].into_iter().filter(|t| !t.trim().is_empty())
}

pub fn extract_error_type(stderr: &str, stdout: &str) -> Option<String> {
    sources(stderr, stdout).find_map(|t| best_match(t).map(|(ty, _)| ty))
}

pub fn extract_error_message(stderr: &str, stdout: &str) -> Option<String> {
    sources(stderr, stdout)
        .find_map(best_match)
        .and_then(|(_, msg)| msg)
}

pub fn extract_stack_trace(stderr: &str) -> Option<String> {
    if let Some(idx) = stderr.find(PY_TRACEBACK_HEADER) {
        let t = stderr[idx..].trim_end();
        return (!t.is_empty()).then(|| t.to_string());
    }
    let java: Vec<&str> = stderr
        .lines()
        .filter(|l| {
            let s = l.trim();
            s.starts_with("at ")
                || l.starts_with("Exception in thread")
                || s.starts_with("Caused by:")
                || s.starts_with("... ")
        })
        .collect();
    (!java.is_empty()).then(|| java.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_traceback() {
        let err = "Traceback (most recent call last):\n  File \"x.py\", line 1\nValueError: bad thing\n";
        assert_eq!(extract_error_type(err, "").as_deref(), Some("ValueError"));
        assert_eq!(extract_error_message(err, "").as_deref(), Some("bad thing"));
        assert!(extract_stack_trace(err).unwrap().starts_with("Traceback"));
    }

    #[test]
    fn module_path_and_chained() {
        let err = "pkg.mod.FirstError: a\nDuring handling...\nrequests.exceptions.ConnectTimeout: slow\n";
        assert_eq!(extract_error_type(err, "").as_deref(), Some("ConnectTimeout"));
    }

    #[test]
    fn jvm_and_stdout_fallback() {
        let err = "Exception in thread \"main\" java.io.IOException: disk\n\tat Foo.main(Foo.java:3)\n";
        assert_eq!(extract_error_type(err, "").as_deref(), Some("IOException"));
        assert_eq!(extract_error_message(err, "").as_deref(), Some("disk"));
        assert_eq!(
            extract_error_type("", "TimeoutError: 2.8s").as_deref(),
            Some("TimeoutError")
        );
        // "Exceeded" is not a recognised suffix, as in the Python parser.
        assert_eq!(extract_error_type("DeadlineExceeded: 2.8s", ""), None);
        assert_eq!(extract_error_type("all good", ""), None);
    }
}
