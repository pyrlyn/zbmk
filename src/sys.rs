//! Operating-system probes used by the sampler and by host provenance: a child's resident
//! set size, and the host's OS, kernel, CPU and memory. Built on `libc`, `sysctl` and `/proc`
//! on Unix, and on the Win32 APIs in [`crate::win`] on Windows, so zbmk does not depend on
//! the `sysinfo` crate.

#[cfg(unix)]
use std::ffi::CStr;

/// The machine the benchmark ran on, filled by [`host_snapshot`].
#[derive(Debug, Clone)]
pub struct HostSnapshot {
    pub os: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: Option<usize>,
    pub logical_cores: Option<usize>,
    pub total_memory_bytes: u64,
}

/// Written into a field when the OS does not expose a value.
pub(crate) const UNKNOWN: &str = "unknown";
/// Second field of `/proc/<pid>/statm` is the resident set, in pages.
#[cfg(target_os = "linux")]
const STATM_RESIDENT_FIELD: usize = 1;
/// Linux `MemTotal` is reported in kibibytes.
#[cfg(target_os = "linux")]
const MEMINFO_KIBIBYTE: u64 = 1024;

/// Current resident set size of `pid`, in bytes. `None` if the process has exited or the
/// OS does not expose the value. `pid` is the value of `std::process::id`.
pub fn process_rss_bytes(pid: u32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        macos_rss(unix_pid(pid)?)
    }
    #[cfg(target_os = "linux")]
    {
        linux_rss(unix_pid(pid)?)
    }
    #[cfg(windows)]
    {
        crate::win::process_rss_bytes(pid)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

#[cfg(unix)]
fn unix_pid(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok()
}

/// Host OS, kernel, CPU and memory. Missing fields are [`UNKNOWN`] or zero.
pub fn host_snapshot() -> HostSnapshot {
    #[cfg(windows)]
    {
        crate::win::host_snapshot()
    }
    #[cfg(not(windows))]
    {
        let unknown = || UNKNOWN.to_owned();
        let uname = uname_info();
        let os = uname
            .as_ref()
            .and_then(|info| uts_field(&info.sysname))
            .unwrap_or_else(unknown);
        let kernel = uname
            .as_ref()
            .and_then(|info| uts_field(&info.release))
            .unwrap_or_else(unknown);
        let arch = uname
            .as_ref()
            .and_then(|info| uts_field(&info.machine))
            .unwrap_or_else(|| std::env::consts::ARCH.to_owned());
        let (os_version, cpu_brand, physical_cores, total_memory_bytes) = platform_host(&kernel);
        HostSnapshot {
            os,
            os_version,
            kernel,
            arch,
            cpu_brand,
            physical_cores,
            logical_cores: std::thread::available_parallelism().ok().map(usize::from),
            total_memory_bytes,
        }
    }
}

#[cfg(unix)]
fn uname_info() -> Option<libc::utsname> {
    // SAFETY: a zeroed `utsname` is a valid starting value for the out-parameter of `uname(2)`.
    let mut info = unsafe { std::mem::zeroed::<libc::utsname>() };
    // SAFETY: `info` is a valid `utsname` and `uname` writes only into it.
    let ret = unsafe { libc::uname(&mut info) };
    if ret == 0 { Some(info) } else { None }
}

#[cfg(unix)]
fn uts_field(field: &[libc::c_char]) -> Option<String> {
    // SAFETY: `uname(2)` fields are nul-terminated C strings inside the `utsname` struct.
    let text = unsafe { CStr::from_ptr(field.as_ptr()) }
        .to_str()
        .ok()?
        .trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

#[cfg(target_os = "macos")]
fn platform_host(_kernel: &str) -> (String, String, Option<usize>, u64) {
    let version = sysctl_string(c"kern.osproductversion")
        .map(|version| format!("macOS {version}"))
        .unwrap_or_else(|| "macOS".to_owned());
    let cpu_brand = sysctl_string(c"machdep.cpu.brand_string")
        .or_else(|| sysctl_string(c"hw.machine"))
        .unwrap_or_else(|| UNKNOWN.to_owned());
    let physical_cores =
        sysctl_uint(c"hw.physicalcpu").and_then(|count| usize::try_from(count).ok());
    let total_memory_bytes = sysctl_uint(c"hw.memsize").unwrap_or(0);
    (version, cpu_brand, physical_cores, total_memory_bytes)
}

#[cfg(target_os = "linux")]
fn platform_host(kernel: &str) -> (String, String, Option<usize>, u64) {
    let version = os_release_field("PRETTY_NAME")
        .or_else(|| os_release_field("NAME").map(|name| format!("{name} {kernel}")))
        .unwrap_or_else(|| format!("Linux {kernel}"));
    let cpu_brand = linux_cpuinfo_first(&["model name", "Hardware", "cpu model"])
        .unwrap_or_else(|| UNKNOWN.to_owned());
    (
        version,
        cpu_brand,
        linux_physical_cores(),
        linux_total_memory().unwrap_or(0),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform_host(kernel: &str) -> (String, String, Option<usize>, u64) {
    (format!("{UNKNOWN} {kernel}"), UNKNOWN.to_owned(), None, 0)
}

#[cfg(target_os = "macos")]
fn macos_rss(pid: libc::pid_t) -> Option<u64> {
    // SAFETY: a zeroed `proc_taskinfo` is a valid starting value for the out-buffer of
    // `proc_pidinfo`.
    let mut info = unsafe { std::mem::zeroed::<libc::proc_taskinfo>() };
    let expected = libc::c_int::try_from(std::mem::size_of::<libc::proc_taskinfo>()).ok()?;
    // SAFETY: `info` is a valid `proc_taskinfo` and `expected` is its size; `proc_pidinfo`
    // writes at most that many bytes. `pid` is a process the sampler is watching.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            expected,
        )
    };
    if written == expected {
        Some(info.pti_resident_size)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_rss(pid: libc::pid_t) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let resident_pages: u64 = text
        .split_whitespace()
        .nth(STATM_RESIDENT_FIELD)?
        .parse()
        .ok()?;
    // SAFETY: `sysconf(_SC_PAGESIZE)` has no pointer arguments and returns the page size or -1.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return None;
    }
    let page_size = u64::try_from(page_size).ok()?;
    Some(resident_pages.saturating_mul(page_size))
}

#[cfg(target_os = "macos")]
fn sysctl_bytes(name: &CStr) -> Option<Vec<u8>> {
    let mut size = 0usize;
    // SAFETY: a null `oldp` with a valid `oldlenp` is the documented way to query the size.
    let ret = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0_u8; size];
    let mut len = size;
    // SAFETY: `buf` is `size` bytes; `sysctlbyname` writes at most `len` bytes into it.
    let ret = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 {
        return None;
    }
    buf.truncate(len);
    Some(buf)
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &CStr) -> Option<String> {
    let mut buf = sysctl_bytes(name)?;
    if let Some(end) = buf.iter().position(|&byte| byte == 0) {
        buf.truncate(end);
    }
    let text = String::from_utf8(buf).ok()?;
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

#[cfg(target_os = "macos")]
fn sysctl_uint(name: &CStr) -> Option<u64> {
    let buf = sysctl_bytes(name)?;
    match buf.len() {
        4 => Some(u64::from(u32::from_ne_bytes(buf.try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(buf.try_into().ok()?)),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn os_release_field(key: &str) -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    for line in text.lines() {
        let Some((found, value)) = line.split_once('=') else {
            continue;
        };
        if found.trim() != key {
            continue;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|inner| inner.strip_suffix('"'))
            .or_else(|| {
                value
                    .strip_prefix('\'')
                    .and_then(|inner| inner.strip_suffix('\''))
            })
            .unwrap_or(value)
            .trim();
        if !unquoted.is_empty() {
            return Some(unquoted.to_owned());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_cpuinfo_first(keys: &[&str]) -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    for key in keys {
        for line in text.lines() {
            let Some((found, value)) = line.split_once(':') else {
                continue;
            };
            if found.trim() == *key {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_physical_cores() -> Option<usize> {
    use std::collections::BTreeSet;

    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let mut physical = None;
    let mut core = None;
    let mut pairs = BTreeSet::new();
    let mut finish_record = |physical: &mut Option<String>, core: &mut Option<String>| {
        if let (Some(physical), Some(core)) = (physical.take(), core.take()) {
            pairs.insert((physical, core));
        }
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            finish_record(&mut physical, &mut core);
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "physical id" => physical = Some(value.trim().to_owned()),
            "core id" => core = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    finish_record(&mut physical, &mut core);
    if pairs.is_empty() {
        None
    } else {
        Some(pairs.len())
    }
}

#[cfg(target_os = "linux")]
fn linux_total_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("MemTotal:") else {
            continue;
        };
        let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
        return Some(kib.saturating_mul(MEMINFO_KIBIBYTE));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampled_rss_documentation_names_the_platform_probes() {
        let row = include_str!("../README.md")
            .lines()
            .find(|line| line.starts_with("| Sampled RSS |"))
            .unwrap();
        for probe in ["proc_pidinfo", "/proc/<pid>/statm", "GetProcessMemoryInfo"] {
            assert!(row.contains(probe), "missing {probe} in {row}");
        }
    }

    #[test]
    fn current_process_has_a_positive_rss() {
        let rss = process_rss_bytes(std::process::id()).expect("current process RSS");
        assert!(rss > 0, "rss={rss}");
    }

    #[test]
    fn host_snapshot_fills_arch_memory_and_kernel() {
        let host = host_snapshot();
        assert!(!host.arch.is_empty());
        assert_ne!(host.arch, UNKNOWN);
        assert!(!host.kernel.is_empty());
        assert_ne!(host.kernel, UNKNOWN);
        assert!(!host.os.is_empty());
        assert_ne!(host.os, UNKNOWN);
        #[cfg(windows)]
        assert_eq!(host.os, "Windows");
        #[cfg(windows)]
        assert!(
            host.os_version.starts_with("Windows"),
            "os_version={}",
            host.os_version
        );
        #[cfg(target_os = "linux")]
        assert!(
            host.os.to_lowercase().contains("linux")
                || host.os_version.to_lowercase().contains("linux"),
            "{host:?}"
        );
        #[cfg(target_os = "macos")]
        assert!(
            host.os_version.starts_with("macOS") || host.os == "Darwin",
            "{host:?}"
        );
        assert!(host.total_memory_bytes > 0);
        assert!(host.logical_cores.is_some_and(|cores| cores > 0));
        assert_ne!(host.cpu_brand, UNKNOWN);
        assert!(!host.cpu_brand.is_empty());
    }
}
