//! Runs one process and measures it. The calling thread blocks in `wait4(2)`, which returns the
//! exit status, user and system CPU time and the OS-reported peak RSS the moment the child
//! exits, so the wall clock is not rounded to a polling interval. A sampler thread records RSS
//! while the child runs and enforces the timeout. Separate from the runner so the process
//! mechanics are tested with trivial commands.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::error::{Error, Result};

const NANOS_PER_SEC: u64 = 1_000_000_000;
const NANOS_PER_MICRO: u64 = 1_000;
/// Linux reports `ru_maxrss` in KiB; macOS reports bytes.
#[cfg(not(target_os = "macos"))]
const MAXRSS_UNIT_BYTES: u64 = 1024;
#[cfg(target_os = "macos")]
const MAXRSS_UNIT_BYTES: u64 = 1;

/// Limits of one run.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The child is killed with SIGKILL after this long.
    pub timeout: Duration,
    /// Interval between RSS samples.
    pub sample_interval: Duration,
}

/// Everything measured about one finished run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Measurement {
    /// Wall clock from just before spawn to the child's exit, in nanoseconds.
    pub wall_ns: u64,
    /// User-mode CPU time of the child.
    pub user_cpu_ns: u64,
    /// Kernel-mode CPU time of the child.
    pub sys_cpu_ns: u64,
    /// Peak resident set size reported by the OS (`ru_maxrss`), in bytes.
    pub peak_rss_bytes: u64,
    /// Resident set size samples taken while the child ran, in bytes. Empty for runs shorter
    /// than one sample.
    pub rss_samples: Vec<u64>,
    /// Exit code, when the child exited normally.
    pub exit_code: Option<i32>,
    /// Signal that ended the child, if any.
    pub signal: Option<i32>,
    /// The child exceeded the timeout and was killed.
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Measurement {
    /// User plus system CPU time.
    pub fn cpu_ns(&self) -> u64 {
        self.user_cpu_ns + self.sys_cpu_ns
    }

    /// Average number of cores busy during the run: CPU time over wall time.
    pub fn cores_used(&self) -> f64 {
        if self.wall_ns == 0 {
            0.0
        } else {
            self.cpu_ns() as f64 / self.wall_ns as f64
        }
    }
}

/// Runs `program` with `args` in `cwd` and measures it. Errors only when the process cannot
/// be started or waited for; a failing or killed child is a successful measurement.
pub fn run(program: &Path, args: &[String], cwd: &Path, limits: Limits) -> Result<Measurement> {
    let program_name = program.display().to_string();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so a timeout kills grandchildren (a shell's children) too.
        .process_group(0);

    let start = Instant::now();
    let mut child = command.spawn().map_err(|source| Error::Spawn {
        program: program_name.clone(),
        source,
    })?;
    let child_id = child.id();
    let pid = libc::pid_t::try_from(child_id).map_err(|_| Error::Wait {
        program: program_name.clone(),
        source: std::io::Error::other("process id out of range"),
    })?;
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());
    let finished = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let sampler = spawn_sampler(
        child_id,
        pid,
        start,
        limits,
        Arc::clone(&finished),
        Arc::clone(&timed_out),
    );

    let waited = wait(pid);
    let wall = start.elapsed();
    finished.store(true, Ordering::SeqCst);
    let rss_samples = sampler.join().unwrap_or_default();
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let (status, usage) = waited.map_err(|source| Error::Wait {
        program: program_name,
        source,
    })?;

    let (exit_code, signal) = decode_status(status);
    Ok(Measurement {
        wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
        user_cpu_ns: timeval_ns(usage.ru_utime),
        sys_cpu_ns: timeval_ns(usage.ru_stime),
        peak_rss_bytes: u64::try_from(usage.ru_maxrss).unwrap_or(0) * MAXRSS_UNIT_BYTES,
        rss_samples,
        exit_code,
        signal,
        timed_out: timed_out.load(Ordering::SeqCst),
        stdout,
        stderr,
    })
}

/// Blocks until `pid` exits and returns its raw status and resource usage.
fn wait(pid: libc::pid_t) -> std::io::Result<(libc::c_int, libc::rusage)> {
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: an all-zero `rusage` is a valid value of this plain C struct.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `pid` is our own unreaped child; both out-pointers are valid for writes.
        let ret = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
        if ret == pid {
            return Ok((status, usage));
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn decode_status(status: libc::c_int) -> (Option<i32>, Option<i32>) {
    if libc::WIFEXITED(status) {
        (Some(libc::WEXITSTATUS(status)), None)
    } else if libc::WIFSIGNALED(status) {
        (None, Some(libc::WTERMSIG(status)))
    } else {
        (None, None)
    }
}

fn timeval_ns(tv: libc::timeval) -> u64 {
    let secs = u64::try_from(tv.tv_sec).unwrap_or(0);
    let micros = u64::try_from(tv.tv_usec).unwrap_or(0);
    secs * NANOS_PER_SEC + micros * NANOS_PER_MICRO
}

fn spawn_reader<R: Read + Send + 'static>(source: Option<R>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut source) = source {
            // A read error leaves what was read so far; the exit status still decides.
            let _ = source.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Samples the child's RSS until `finished` is set, and kills it once the timeout passes.
fn spawn_sampler(
    child_id: u32,
    pid: libc::pid_t,
    start: Instant,
    limits: Limits,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
) -> JoinHandle<Vec<u64>> {
    std::thread::spawn(move || {
        let mut samples = Vec::new();
        let mut system = System::new().ok();
        let sys_pid = Pid::from_u32(child_id);
        let refresh = ProcessRefreshKind::nothing().with_memory();
        while !finished.load(Ordering::SeqCst) {
            if let Some(system) = system.as_mut() {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[sys_pid]),
                    true,
                    refresh,
                );
                if let Some(process) = system.process(sys_pid) {
                    let rss = process.memory();
                    if rss > 0 && !finished.load(Ordering::SeqCst) {
                        samples.push(rss);
                    }
                }
            }
            if start.elapsed() >= limits.timeout
                && !finished.load(Ordering::SeqCst)
                && !timed_out.swap(true, Ordering::SeqCst)
            {
                // SAFETY: plain syscall. The child leads its own process group (pid == pgid)
                // and is not reaped yet, because `finished` is only set after wait4 returns.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            std::thread::sleep(limits.sample_interval);
        }
        samples
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_secs(10);
    const TEST_SAMPLE_INTERVAL: Duration = Duration::from_millis(1);
    const SHORT_TIMEOUT: Duration = Duration::from_millis(200);

    fn limits(timeout: Duration) -> Limits {
        Limits {
            timeout,
            sample_interval: TEST_SAMPLE_INTERVAL,
        }
    }

    fn sh(script: &str, timeout: Duration) -> Measurement {
        run(
            Path::new("/bin/sh"),
            &["-c".to_owned(), script.to_owned()],
            Path::new("."),
            limits(timeout),
        )
        .unwrap()
    }

    #[test]
    fn true_exits_zero_with_a_positive_wall_time_and_peak_rss() {
        let m = run(Path::new("true"), &[], Path::new("."), limits(TEST_TIMEOUT)).unwrap();
        assert_eq!(m.exit_code, Some(0));
        assert!(m.wall_ns > 0);
        assert!(m.peak_rss_bytes > 0);
        assert!(!m.timed_out);
    }

    #[test]
    fn stdout_and_stderr_are_captured_separately() {
        let m = sh("echo out; echo err >&2; exit 3", TEST_TIMEOUT);
        assert_eq!(m.stdout, "out\n");
        assert_eq!(m.stderr, "err\n");
        assert_eq!(m.exit_code, Some(3));
    }

    #[test]
    fn busy_loop_reports_cpu_time_and_rss_samples() {
        let m = sh(
            "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done",
            TEST_TIMEOUT,
        );
        assert!(m.user_cpu_ns > 0, "{m:?}");
        assert!(!m.rss_samples.is_empty());
        assert!(m.cores_used() > 0.0);
    }

    #[test]
    fn a_run_past_the_timeout_is_killed() {
        let m = sh("sleep 5", SHORT_TIMEOUT);
        assert!(m.timed_out);
        assert_eq!(m.signal, Some(libc::SIGKILL));
        assert!(m.wall_ns < Duration::from_secs(5).as_nanos() as u64);
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let err = run(
            Path::new("/nonexistent/zbmk-test"),
            &[],
            Path::new("."),
            limits(TEST_TIMEOUT),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Spawn { .. }));
    }
}
