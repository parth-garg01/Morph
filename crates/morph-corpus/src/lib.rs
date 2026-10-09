//! Where the corpus binaries are, for the tests of the other crates.
//!
//! The binaries themselves are `morph-demo` (the six demo apps) and
//! `morph-probe` (a deterministic stand-in for an application under test).
//! Cargo only hands a test the path of binaries from its own package, so a
//! test elsewhere in the workspace asks here.

use std::path::PathBuf;

/// A workspace binary beside the running test executable. Tests run from
/// `target/<profile>/deps`, binaries are in `target/<profile>`.
///
/// Panics with the build command when the binary is missing: Cargo builds it
/// for a workspace run, not when one other crate is tested alone.
pub fn sibling_binary(name: &str) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().expect("the path of the running executable");
    let found = exe
        .ancestors()
        .skip(1)
        .take(2)
        .map(|dir| dir.join(&file))
        .find(|p| p.is_file());
    found.unwrap_or_else(|| panic!("{file} is not built: run `cargo build --workspace` first"))
}

/// The command line that runs `morph-probe <args>`, quoted the way Morph's
/// runner reads a program path on this platform.
pub fn probe(args: &str) -> String {
    let quote = if cfg!(windows) { '"' } else { '\'' };
    format!("{quote}{}{quote} {args}", sibling_binary("morph-probe").display())
}
