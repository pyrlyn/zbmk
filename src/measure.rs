//! Runs one process and measures it. The calling thread blocks in `wait4(2)`, which returns the
//! exit status, user and system CPU time and the OS-reported peak RSS the moment the child
//! exits, so the wall clock is not rounded to a polling interval. A sampler thread records RSS
//! while the child runs and enforces the timeout. Separate from the runner so the process
//! mechanics are tested with trivial commands.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
    /// Nanoseconds from just before `spawn` to the first byte on stdout.
    /// `None` when the child wrote nothing to stdout. Lower is better.
    pub ttfb_ns: Option<u64>,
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
    let stdout = spawn_reader(child.stdout.take(), start);
    let stderr = spawn_reader(child.stderr.take(), start);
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
    let ttfb_ns = stdout.first_byte_ns;
    let stdout = stdout.text;
    let stderr = stderr.text;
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
        ttfb_ns,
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

/// Captured pipe output, plus the time of the first byte when any arrived.
#[derive(Debug, Clone, Default)]
struct CapturedOutput {
    text: String,
    /// Nanoseconds from the run's start instant to the first byte, if any.
    first_byte_ns: Option<u64>,
}

fn spawn_reader<R: Read + Send + 'static>(
    source: Option<R>,
    start: Instant,
) -> JoinHandle<CapturedOutput> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut first_byte_ns = None;
        if let Some(mut source) = source {
            let mut chunk = [0u8; 8192];
            loop {
                // A read error leaves what was read so far; the exit status still decides.
                match source.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if first_byte_ns.is_none() {
                            first_byte_ns =
                                Some(u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX));
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                    }
                    Err(_) => break,
                }
            }
        }
        CapturedOutput {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            first_byte_ns,
        }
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

/// A child that stays running until [`RunningChild::stop`]. Used for HTTP guest servers.
pub struct RunningChild {
    program: String,
    pid: libc::pid_t,
    start: Instant,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    max_rss: Arc<AtomicU64>,
    samples: Arc<Mutex<Vec<u64>>>,
    sampler: Option<JoinHandle<()>>,
    stdout: Option<JoinHandle<CapturedOutput>>,
    stderr: Option<JoinHandle<CapturedOutput>>,
}

/// Resource use of a [`RunningChild`] after it has been stopped.
#[derive(Debug, Clone, Default)]
pub struct StoppedChild {
    pub wall_ns: u64,
    pub user_cpu_ns: u64,
    pub sys_cpu_ns: u64,
    pub peak_rss_bytes: u64,
    pub rss_samples: Vec<u64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    /// Nanoseconds from spawn to the first stdout byte; `None` when stdout was empty.
    pub ttfb_ns: Option<u64>,
}

impl RunningChild {
    /// Starts `program` with `args` in `cwd`. RSS is sampled every `sample_interval`. The
    /// process group is killed if it runs longer than `timeout`.
    pub fn spawn(
        program: &Path,
        args: &[String],
        cwd: &Path,
        sample_interval: Duration,
        timeout: Duration,
    ) -> Result<Self> {
        let program_name = program.display().to_string();
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
        let finished = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let max_rss = Arc::new(AtomicU64::new(0));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let sampler = spawn_live_sampler(
            child_id,
            pid,
            start,
            Limits {
                timeout,
                sample_interval,
            },
            Arc::clone(&finished),
            Arc::clone(&timed_out),
            Arc::clone(&max_rss),
            Arc::clone(&samples),
        );
        Ok(Self {
            program: program_name,
            pid,
            start,
            finished,
            timed_out,
            max_rss,
            samples,
            sampler: Some(sampler),
            stdout: Some(spawn_reader(child.stdout.take(), start)),
            stderr: Some(spawn_reader(child.stderr.take(), start)),
        })
    }

    /// Highest RSS observed by the sampler so far, in bytes.
    pub fn peak_sampled_rss(&self) -> u64 {
        self.max_rss.load(Ordering::Relaxed)
    }

    /// Number of RSS samples collected so far, and the peak among those with index
    /// `start..`. Used to attribute peak RSS to one load level.
    pub fn peak_sampled_rss_since(&self, start: usize) -> (usize, u64) {
        let list = self
            .samples
            .lock()
            .ok()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let peak = list
            .get(start..)
            .and_then(|slice| slice.iter().copied().max())
            .unwrap_or(0);
        (list.len(), peak)
    }

    /// SIGTERM the process group, then SIGKILL if it does not exit, and wait for it.
    pub fn stop(mut self) -> Result<StoppedChild> {
        self.signal_group(libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match wait_nonblocking(self.pid) {
                Ok(Some(result)) => return self.finish(Ok(result)),
                Ok(None) => {}
                Err(source) => return self.finish(Err(source)),
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.signal_group(libc::SIGKILL);
        self.finish(wait(self.pid))
    }

    fn signal_group(&self, signal: libc::c_int) {
        // SAFETY: the child leads its own process group and is not reaped yet.
        unsafe {
            libc::kill(-self.pid, signal);
        }
    }

    fn finish(
        &mut self,
        waited: std::io::Result<(libc::c_int, libc::rusage)>,
    ) -> Result<StoppedChild> {
        let wall = self.start.elapsed();
        self.finished.store(true, Ordering::SeqCst);
        if let Some(sampler) = self.sampler.take() {
            let _ = sampler.join();
        }
        let stdout = self
            .stdout
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = self
            .stderr
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let ttfb_ns = stdout.first_byte_ns;
        let stdout = stdout.text;
        let stderr = stderr.text;
        let (status, usage) = waited.map_err(|source| Error::Wait {
            program: self.program.clone(),
            source,
        })?;
        let (exit_code, signal) = decode_status(status);
        let rss_samples = self
            .samples
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let os_peak = u64::try_from(usage.ru_maxrss).unwrap_or(0) * MAXRSS_UNIT_BYTES;
        Ok(StoppedChild {
            wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
            user_cpu_ns: timeval_ns(usage.ru_utime),
            sys_cpu_ns: timeval_ns(usage.ru_stime),
            peak_rss_bytes: os_peak.max(self.max_rss.load(Ordering::Relaxed)),
            rss_samples,
            exit_code,
            signal,
            timed_out: self.timed_out.load(Ordering::SeqCst),
            stdout,
            stderr,
            ttfb_ns,
        })
    }
}

fn wait_nonblocking(pid: libc::pid_t) -> std::io::Result<Option<(libc::c_int, libc::rusage)>> {
    let mut status: libc::c_int = 0;
    // SAFETY: an all-zero `rusage` is a valid value of this plain C struct.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `pid` is our own unreaped child; both out-pointers are valid for writes.
    let ret = unsafe { libc::wait4(pid, &mut status, libc::WNOHANG, &mut usage) };
    if ret == 0 {
        return Ok(None);
    }
    if ret == pid {
        return Ok(Some((status, usage)));
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::Interrupted {
        return Ok(None);
    }
    Err(err)
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        self.signal_group(libc::SIGKILL);
        let _ = self.finish(wait(self.pid));
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_live_sampler(
    child_id: u32,
    pid: libc::pid_t,
    start: Instant,
    limits: Limits,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    max_rss: Arc<AtomicU64>,
    samples: Arc<Mutex<Vec<u64>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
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
                        max_rss.fetch_max(rss, Ordering::Relaxed);
                        if let Ok(mut list) = samples.lock() {
                            list.push(rss);
                        }
                    }
                }
            }
            if start.elapsed() >= limits.timeout
                && !finished.load(Ordering::SeqCst)
                && !timed_out.swap(true, Ordering::SeqCst)
            {
                // SAFETY: the child leads its own process group and is not reaped yet.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            std::thread::sleep(limits.sample_interval);
        }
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
        assert!(m.ttfb_ns.is_some(), "{m:?}");
        assert!(m.ttfb_ns.unwrap() <= m.wall_ns, "{m:?}");
    }

    #[test]
    fn ttfb_is_none_when_stdout_is_empty() {
        let m = run(Path::new("true"), &[], Path::new("."), limits(TEST_TIMEOUT)).unwrap();
        assert_eq!(m.stdout, "");
        assert_eq!(m.ttfb_ns, None);
    }

    /// A child that sleeps before writing: TTFB is the wait until the first stdout byte,
    /// and is distinct from total wall time.
    #[test]
    fn ttfb_measures_the_delay_until_the_first_stdout_byte() {
        const DELAY_MS: u64 = 200;
        const MIN_MS: u64 = 150;
        const MAX_MS: u64 = 800;
        let m = sh("sleep 0.2; printf x", TEST_TIMEOUT);
        assert_eq!(m.stdout, "x");
        let ttfb = m.ttfb_ns.expect("first stdout byte");
        assert!(
            ttfb >= Duration::from_millis(MIN_MS).as_nanos() as u64,
            "ttfb {ttfb} ns was shorter than the {DELAY_MS} ms sleep, {m:?}"
        );
        assert!(
            ttfb <= Duration::from_millis(MAX_MS).as_nanos() as u64,
            "ttfb {ttfb} ns was far longer than the {DELAY_MS} ms sleep, {m:?}"
        );
        assert!(ttfb <= m.wall_ns, "{m:?}");
    }

    #[test]
    fn ttfb_does_not_start_on_stderr() {
        const MIN_MS: u64 = 150;
        let m = sh("printf err >&2; sleep 0.2; printf out", TEST_TIMEOUT);
        assert_eq!(m.stdout, "out");
        assert!(m.stderr.contains("err"), "{m:?}");
        let ttfb = m.ttfb_ns.expect("first stdout byte");
        assert!(
            ttfb >= Duration::from_millis(MIN_MS).as_nanos() as u64,
            "ttfb should follow the stdout delay, not stderr, {m:?}"
        );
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

    #[test]
    fn running_child_can_be_stopped_and_reports_rss() {
        let child = RunningChild::spawn(
            Path::new("/bin/sh"),
            &["-c".to_owned(), "sleep 5".to_owned()],
            Path::new("."),
            TEST_SAMPLE_INTERVAL,
            TEST_TIMEOUT,
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let stopped = child.stop().unwrap();
        assert!(!stopped.timed_out);
        // SIGTERM or SIGKILL, or a zero exit if sleep handled the signal quickly.
        assert!(stopped.peak_rss_bytes > 0);
        assert!(stopped.wall_ns < Duration::from_secs(5).as_nanos() as u64);
    }
}
