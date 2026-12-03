//! Check the user-facing CLI documentation against actual command output.

use std::process::Command;

#[test]
fn quiet_help_describes_all_selected_report_paths() {
    let output = Command::new(env!("CARGO_BIN_EXE_zbmk"))
        .args([
            "run",
            "suites/cli.toml",
            "--quiet",
            "--bench",
            "stderr-check",
            "--runs",
            "1",
            "--warmups",
            "0",
            "--out",
            "target/quiet-reports",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let paths = String::from_utf8(output.stdout).unwrap();
    let extensions: Vec<_> = paths
        .lines()
        .map(|line| {
            let path = std::path::Path::new(line);
            assert!(path.is_file(), "{line}");
            path.extension().unwrap().to_str().unwrap()
        })
        .collect();
    assert_eq!(extensions, ["json", "html"]);
    let help = Command::new(env!("CARGO_BIN_EXE_zbmk"))
        .args(["run", "--help"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("selected report paths")
    );
}
