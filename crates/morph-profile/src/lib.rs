//! Captures the host's conditions into an `EnvironmentProfile`.
//!
//! Only conditions an application can see are read: OS family and version,
//! CPU, RAM, locale and timezone, filesystem behaviour, process limits and
//! the link type. No browser history, documents or credentials.

pub mod collectors;
pub mod host;

use morph_types::EnvironmentProfile;

/// The current machine, every field `captured`.
pub fn capture_environment() -> EnvironmentProfile {
    EnvironmentProfile {
        version: "1.0".into(),
        os: collectors::collect_os(),
        cpu: collectors::collect_cpu(),
        memory: collectors::collect_memory(),
        locale: collectors::collect_locale(),
        filesystem: Some(collectors::collect_filesystem()),
        network: Some(collectors::collect_network()),
        process: Some(collectors::collect_process_limits()),
        env_vars: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_is_a_valid_profile() {
        let p = capture_environment();
        p.validate().unwrap();
        assert_eq!(p.os.family.as_str(), Some(host::os_family()));
        assert!(p.cpu.logical_processors.as_f64().unwrap() >= 1.0);
        assert!(p.memory.total_mb.as_f64().unwrap() > 0.0);
        // Round-trips through JSON, which re-validates.
        let text = serde_json::to_string(&p).unwrap();
        let back: EnvironmentProfile = serde_json::from_str(&text).unwrap();
        assert_eq!(back, p);
        assert_eq!(host::fingerprint().len(), 16);
    }
}
