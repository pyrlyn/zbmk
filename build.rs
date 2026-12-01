//! Build script: records the compiler, target, profile and flags zbmk itself was built with,
//! so every report can say which build produced it.

use std::process::Command;

const UNKNOWN: &str = "unknown";

fn main() {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let version = Command::new(&rustc)
        .arg("--version")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|| UNKNOWN.to_owned());
    let env_or_unknown = |name: &str| std::env::var(name).unwrap_or_else(|_| UNKNOWN.to_owned());
    // CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f.
    let rustflags = env_or_unknown("CARGO_ENCODED_RUSTFLAGS").replace('\u{1f}', " ");
    println!("cargo:rustc-env=ZBMK_RUSTC_VERSION={version}");
    println!("cargo:rustc-env=ZBMK_TARGET={}", env_or_unknown("TARGET"));
    println!("cargo:rustc-env=ZBMK_PROFILE={}", env_or_unknown("PROFILE"));
    println!("cargo:rustc-env=ZBMK_RUSTFLAGS={rustflags}");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    println!("cargo:rerun-if-changed=build.rs");
}
