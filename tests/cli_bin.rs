//! A relative `--bin` path is typed on the command line, so it names a file relative to the
//! working directory, as in the README quick start, not relative to the suite file.

use std::path::Path;
use std::process::Command;

#[test]
fn relative_bin_path_is_resolved_from_the_working_directory() {
    let zbmk = Path::new(env!("CARGO_BIN_EXE_zbmk"));
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = manifest.join("target/bin-reports");
    // Any executable works: the runtime only has to be found. Its file name is given
    // relative to its own directory, which is not the suite's directory.
    let relative = format!("./{}", zbmk.file_name().unwrap().to_str().unwrap());
    let output = Command::new(zbmk)
        .current_dir(zbmk.parent().unwrap())
        .arg("run")
        .arg(manifest.join("suites/cli.toml"))
        .args(["--quiet", "--format", "json", "--bench", "stderr-check"])
        .args(["--runs", "1", "--warmups", "0", "--bin"])
        .arg(format!("sh={relative}"))
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    let report_path = String::from_utf8(output.stdout).unwrap();
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path.trim()).unwrap()).unwrap();
    let runtime = &report["runtimes"][0];
    assert_eq!(runtime["status"], "ok", "{runtime}");
    let found = std::fs::canonicalize(runtime["path"].as_str().unwrap()).unwrap();
    assert_eq!(found, std::fs::canonicalize(zbmk).unwrap());
}
