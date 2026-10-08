//! Print this host's profile: `cargo run -p morph-profile --example capture`.
fn main() {
    let p = morph_profile::capture_environment();
    println!(
        "{}",
        serde_json::to_string_pretty(&p).expect("profile serialises")
    );
}
