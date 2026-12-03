//! Check the terminal summary against the percentiles in the n2n JSON report.

#[test]
fn n2n_summary_includes_the_reported_p95() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zbmk"))
        .args([
            "run",
            "suites/n2n.toml",
            "--format",
            "json",
            "--out",
            "target/n2n-summary",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{stdout}");
    let path = stdout
        .lines()
        .find_map(|line| line.strip_prefix("report: "))
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let p95 = report["cases"][0]["n2n"]["exchange_ns"]["p95"]
        .as_f64()
        .unwrap();
    assert!(stdout.contains("ex p95"), "{stdout}");
    assert!(stdout.contains(&zbmk::units::duration(p95)), "{stdout}");
}
