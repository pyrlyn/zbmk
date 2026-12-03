//! Keep the documented CLI exit codes in sync with argument and suite validation.

use std::process::Command;

#[test]
fn readme_distinguishes_usage_errors_from_invalid_suites() {
    const USAGE_ERROR: i32 = 2;
    const SUITE_ERROR: i32 = 1;
    let exit = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_zbmk"))
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
            .unwrap()
    };
    assert_eq!(
        exit(&["run", "suites/cli.toml", "--format", "xml"]),
        USAGE_ERROR
    );
    assert_eq!(exit(&["validate", "Cargo.toml"]), SUITE_ERROR);
    let readme = include_str!("../README.md");
    assert!(readme.contains(&format!("| `{USAGE_ERROR}` | Command-line syntax")));
    assert!(readme.contains(&format!("| `{SUITE_ERROR}` | Invalid suite")));
}
