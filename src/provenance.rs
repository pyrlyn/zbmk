//! Provenance: what produced a result. Host hardware and OS, the zbmk build itself, runtime
//! and tool versions, and content hashes of the files a run depends on. Kept apart from the
//! runner so every probe is a small function with its own test.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

use crate::error::{Error, Result};
use crate::measure::{self, Limits};

/// A version probe that takes longer is abandoned.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const VERSION_SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
/// Read buffer for hashing large binaries.
const HASH_BUFFER_BYTES: usize = 64 * 1024;
/// A file starting with these bytes is a script (for example a version-manager shim).
const SHEBANG: &[u8] = b"#!";

/// The machine the benchmark ran on.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct HostInfo {
    pub os: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: Option<usize>,
    pub logical_cores: Option<usize>,
    pub total_memory_bytes: u64,
}

/// How zbmk itself was built.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BuildInfo {
    pub version: String,
    pub rustc: String,
    pub target: String,
    pub profile: String,
    pub rustflags: String,
}

/// Reads host information; fields the OS does not expose are `"unknown"`.
pub fn host_info() -> HostInfo {
    let unknown = || "unknown".to_owned();
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    )
    .ok();
    let cpu_brand = system
        .as_ref()
        .and_then(|sys| sys.cpus().first().map(|cpu| cpu.brand().trim().to_owned()))
        .filter(|brand| !brand.is_empty())
        .unwrap_or_else(unknown);
    HostInfo {
        os: System::name().unwrap_or_else(|_| unknown()),
        os_version: System::long_os_version().unwrap_or_else(|_| unknown()),
        kernel: System::kernel_version().unwrap_or_else(|_| unknown()),
        arch: System::cpu_arch(),
        cpu_brand,
        physical_cores: System::physical_core_count().ok(),
        logical_cores: std::thread::available_parallelism().ok().map(usize::from),
        total_memory_bytes: system.as_ref().map_or(0, System::total_memory),
    }
}

/// The build recorded by `build.rs`.
pub fn build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        rustc: env!("ZBMK_RUSTC_VERSION").to_owned(),
        target: env!("ZBMK_TARGET").to_owned(),
        profile: env!("ZBMK_PROFILE").to_owned(),
        rustflags: env!("ZBMK_RUSTFLAGS").to_owned(),
    }
}

/// Runs `program args` and returns the first non-empty output line, if it exits with 0.
pub fn probe_version(program: &Path, args: &[String]) -> Option<String> {
    let cwd = std::env::temp_dir();
    let limits = Limits {
        timeout: VERSION_TIMEOUT,
        sample_interval: VERSION_SAMPLE_INTERVAL,
    };
    let run = measure::run(program, args, &cwd, limits).ok()?;
    if run.exit_code != Some(0) {
        return None;
    }
    run.stdout
        .lines()
        .chain(run.stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Lowercase hex SHA-256 of a file, streamed.
pub fn sha256_file(path: &Path) -> Result<String> {
    let read_error = |source| Error::Read {
        path: path.to_path_buf(),
        source,
    };
    let mut file = std::fs::File::open(path).map_err(read_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; HASH_BUFFER_BYTES];
    loop {
        let read = file.read(&mut buffer).map_err(read_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// True when the file starts with `#!`.
pub fn is_script(path: &Path) -> bool {
    let mut head = [0_u8; SHEBANG.len()];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .map(|()| head == SHEBANG)
        .unwrap_or(false)
}

/// Milliseconds since the Unix epoch.
pub fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zbmk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn sha256_file_matches_the_in_memory_digest() {
        let path = scratch_file("hash.bin", b"abc");
        assert_eq!(
            sha256_file(&path).unwrap(),
            crate::config::hex_digest(b"abc")
        );
    }

    #[test]
    fn shebang_files_are_scripts_and_binaries_are_not() {
        assert!(is_script(&scratch_file("shim", b"#!/bin/sh\nexec x\n")));
        assert!(!is_script(&scratch_file("bin", b"\x7fELF")));
    }

    #[test]
    fn version_probe_returns_the_first_output_line() {
        let args = [
            "-c".to_owned(),
            "echo; echo tool 1.2.3; echo more".to_owned(),
        ];
        assert_eq!(
            probe_version(Path::new("/bin/sh"), &args).as_deref(),
            Some("tool 1.2.3")
        );
    }

    #[test]
    fn failing_version_probe_returns_none() {
        assert!(probe_version(Path::new("false"), &[]).is_none());
    }

    #[test]
    fn host_info_names_the_architecture_and_memory() {
        let host = host_info();
        assert!(!host.arch.is_empty());
        assert!(host.total_memory_bytes > 0);
    }

    #[test]
    fn build_info_records_the_compiler() {
        assert!(build_info().rustc.starts_with("rustc"));
    }
}
