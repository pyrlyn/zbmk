//! Smoke test for the published CLI identity: installers and release checks use `--version`.

#[test]
fn version_flag_prints_the_package_version() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zbmk"))
        .arg("--version")
        .output()
        .expect("run zbmk --version");
    assert!(
        output.status.success(),
        "zbmk --version failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!("zbmk {}", env!("CARGO_PKG_VERSION"));
    assert_eq!(stdout.trim(), expected);
}
