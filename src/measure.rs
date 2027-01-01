//! Runs one process and measures it.
//!
//! On Unix the calling thread blocks in `wait4(2)`, which returns the exit status, user and
//! system CPU time and the OS-reported peak RSS the moment the child exits, so the wall clock
//! is not rounded to a polling interval. On Windows the same figures come from `WaitForSingleObject`
//! (via `Child::wait`), `GetProcessTimes` and `GetProcessMemoryInfo`, and a job object holds the
//! process tree so a timeout can kill grandchildren. A sampler thread records RSS while the child
//! runs and enforces the timeout. Separate from the runner so the process mechanics are tested
//! with trivial commands.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::adapter;
use crate::error::{Error, Result};
use crate::sys;

#[cfg(unix)]
const NANOS_PER_SEC: u64 = 1_000_000_000;
#[cfg(unix)]
const NANOS_PER_MICRO: u64 = 1_000;
/// Linux reports `ru_maxrss` in KiB; macOS reports bytes.
#[cfg(all(unix, not(target_os = "macos")))]
const MAXRSS_UNIT_BYTES: u64 = 1024;
#[cfg(target_os = "macos")]
const MAXRSS_UNIT_BYTES: u64 = 1;
/// How long `RunningChild::stop` waits for a graceful shutdown before a hard kill.
const GRACEFUL_STOP: Duration = Duration::from_secs(2);
/// Poll interval while waiting for a graceful stop.
const STOP_POLL: Duration = Duration::from_millis(20);
/// How long output readers may wait for end-of-file after the measured process exited.
/// Descendants that outlive it and keep stdout or stderr open are stopped.
const OUTPUT_DRAIN_GRACE: Duration = Duration::from_millis(100);
/// Poll interval while waiting for the output readers to reach end-of-file.
const OUTPUT_DRAIN_POLL: Duration = Duration::from_millis(2);

/// Limits of one run.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The child is killed after this long (`SIGKILL` on Unix, `TerminateJobObject` on Windows).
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
    /// Peak resident set size reported by the OS (`ru_maxrss` or `PeakWorkingSetSize`), in bytes.
    pub peak_rss_bytes: u64,
    /// Resident set size samples taken while the child ran, in bytes. Empty for runs shorter
    /// than one sample.
    pub rss_samples: Vec<u64>,
    /// Exit code, when the child exited normally.
    pub exit_code: Option<i32>,
    /// Signal that ended the child, if any. Always `None` on Windows.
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

/// Exit status plus CPU and peak RSS collected when the child was reaped.
struct WaitResult {
    exit_code: Option<i32>,
    signal: Option<i32>,
    user_cpu_ns: u64,
    sys_cpu_ns: u64,
    peak_rss_bytes: u64,
}

/// A spawned process, plus (on Windows) the job that groups it with its children.
struct Session {
    program: String,
    pid: u32,
    #[cfg(unix)]
    unix_pid: libc::pid_t,
    child: Child,
    #[cfg(windows)]
    job: Arc<crate::win::Job>,
    /// Unix: set once the child has been reaped; afterwards its pid may be reused, so the
    /// process group must no longer be signalled.
    #[cfg(unix)]
    reaped: bool,
}

impl Session {
    /// Kills what is left of the process tree after the child exited, unless it was already
    /// reaped and its process group id could belong to another process. On Windows the job
    /// handle stays valid after the child exits.
    fn stop_leftover_descendants(&self) {
        #[cfg(unix)]
        if self.reaped {
            return;
        }
        self.kill_handle().terminate();
    }

    fn kill_handle(&self) -> KillHandle {
        KillHandle {
            #[cfg(unix)]
            pid: self.unix_pid,
            #[cfg(windows)]
            job: Arc::clone(&self.job),
        }
    }
}

/// Enough state for the sampler to kill the process tree without owning the `Child`.
#[derive(Clone)]
struct KillHandle {
    #[cfg(unix)]
    pid: libc::pid_t,
    #[cfg(windows)]
    job: Arc<crate::win::Job>,
}

impl KillHandle {
    fn terminate(&self) {
        #[cfg(unix)]
        {
            // SAFETY: the child leads its own process group (pid == pgid) and is not reaped yet.
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        {
            self.job.terminate();
        }
    }

    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) {
        // SAFETY: the child leads its own process group and is not reaped yet.
        unsafe {
            libc::kill(-self.pid, signal);
        }
    }
}

/// Runs `program` with `args` in `cwd` and measures it. Errors only when the process cannot
/// be started or waited for; a failing or killed child is a successful measurement.
pub fn run(program: &Path, args: &[String], cwd: &Path, limits: Limits) -> Result<Measurement> {
    let start = Instant::now();
    let mut session = spawn_session(program, args, cwd, Stdio::null())?;
    let mut stdout = spawn_reader(session.child.stdout.take(), start);
    let mut stderr = spawn_reader(session.child.stderr.take(), start);
    let finished = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let sampler = spawn_sampler(
        session.pid,
        session.kill_handle(),
        start,
        limits,
        Arc::clone(&finished),
        Arc::clone(&timed_out),
    );

    // Wait for the exit without reaping, so the pid (and the process group it leads) cannot
    // be reused while descendants that inherited the pipes may still have to be stopped.
    let exited = wait_for_exit(&mut session);
    let wall = start.elapsed();
    finished.store(true, Ordering::SeqCst);
    sampler.thread().unpark();
    let rss_samples = sampler.join().unwrap_or_default();
    drain_output(&session, &mut [Some(&mut stdout), Some(&mut stderr)]);
    let waited = match exited {
        Ok(()) => wait_session(&mut session),
        Err(source) => Err(source),
    };
    let stdout = stdout.finish();
    let stderr = stderr.finish();
    let ttfb_ns = stdout.first_byte_ns;
    let stdout = stdout.text;
    let stderr = stderr.text;
    let waited = waited.map_err(|source| Error::Wait {
        program: session.program,
        source,
    })?;

    Ok(Measurement {
        wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
        user_cpu_ns: waited.user_cpu_ns,
        sys_cpu_ns: waited.sys_cpu_ns,
        peak_rss_bytes: waited.peak_rss_bytes,
        rss_samples,
        exit_code: waited.exit_code,
        signal: waited.signal,
        timed_out: timed_out.load(Ordering::SeqCst),
        stdout,
        stderr,
        ttfb_ns,
    })
}

fn spawn_session(program: &Path, args: &[String], cwd: &Path, stdin: Stdio) -> Result<Session> {
    let resolved = adapter::resolve_program(program);
    let program_name = resolved.display().to_string();
    let mut command = Command::new(&resolved);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group, so a timeout kills grandchildren (a shell's children) too.
        command.process_group(0);
    }
    let child = command.spawn().map_err(|source| Error::Spawn {
        program: program_name.clone(),
        source,
    })?;
    let pid = child.id();
    #[cfg(windows)]
    {
        let job = crate::win::Job::new().map_err(|source| Error::Spawn {
            program: program_name.clone(),
            source,
        })?;
        job.assign(&child).map_err(|source| Error::Spawn {
            program: program_name.clone(),
            source,
        })?;
        Ok(Session {
            program: program_name,
            pid,
            child,
            job,
        })
    }
    #[cfg(not(windows))]
    {
        let unix_pid = libc::pid_t::try_from(pid).map_err(|_| Error::Wait {
            program: program_name.clone(),
            source: std::io::Error::other("process id out of range"),
        })?;
        Ok(Session {
            program: program_name,
            pid,
            unix_pid,
            child,
            reaped: false,
        })
    }
}

fn wait_session(session: &mut Session) -> std::io::Result<WaitResult> {
    #[cfg(unix)]
    {
        let result = wait4(session.unix_pid);
        session.reaped |= result.is_ok();
        let (status, usage) = result?;
        let (exit_code, signal) = decode_status(status);
        Ok(WaitResult {
            exit_code,
            signal,
            user_cpu_ns: timeval_ns(usage.ru_utime),
            sys_cpu_ns: timeval_ns(usage.ru_stime),
            peak_rss_bytes: u64::try_from(usage.ru_maxrss).unwrap_or(0) * MAXRSS_UNIT_BYTES,
        })
    }
    #[cfg(windows)]
    {
        let status = session.child.wait()?;
        let resources = crate::win::process_resources(&session.child);
        Ok(WaitResult {
            exit_code: status.code(),
            signal: None,
            user_cpu_ns: resources.user_cpu_ns,
            sys_cpu_ns: resources.sys_cpu_ns,
            peak_rss_bytes: resources.peak_rss_bytes,
        })
    }
}

/// True once the child has exited. Like [`wait_for_exit`] it does not reap on Unix, so the
/// process group can still be signalled.
fn has_exited(session: &mut Session) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        wait_exited(session.unix_pid, libc::WNOHANG)
    }
    #[cfg(windows)]
    {
        session.child.try_wait().map(|status| status.is_some())
    }
}

/// Output reader thread plus a flag it sets when it has reached end-of-file.
struct OutputReader {
    handle: Option<JoinHandle<CapturedOutput>>,
    done: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedCapture>>,
}

impl OutputReader {
    fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// The captured output. A reader still blocked on a pipe that another process holds
    /// open is left detached, and the bytes read so far are returned.
    fn finish(&mut self) -> CapturedOutput {
        if let Some(handle) = self.handle.take()
            && self.is_done()
        {
            return handle.join().unwrap_or_default();
        }
        self.shared
            .lock()
            .map(|guard| CapturedOutput {
                text: String::from_utf8_lossy(&guard.bytes).into_owned(),
                first_byte_ns: guard.first_byte_ns,
            })
            .unwrap_or_default()
    }
}

/// Waits until the child exits, leaving it unreaped on Unix so its pid stays reserved.
fn wait_for_exit(session: &mut Session) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        wait_exited(session.unix_pid, 0).map(|_| ())
    }
    #[cfg(windows)]
    {
        // The job handle stays valid after the child exits, so reaping here is harmless.
        session.child.wait().map(|_| ())
    }
}

/// `waitid` for the exit of `pid` that leaves it unreaped. Returns false only when `flags`
/// has `WNOHANG` and the child is still running.
#[cfg(unix)]
fn wait_exited(pid: libc::pid_t, flags: libc::c_int) -> std::io::Result<bool> {
    loop {
        // SAFETY: an all-zero `siginfo_t` is a valid value of this plain C struct.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: the pid is our own unreaped child; `info` is valid for writes.
        let ret = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT | flags,
            )
        };
        if ret == 0 {
            // `WNOHANG` with nothing to report leaves the zeroed signal number.
            return Ok(info.si_signo != 0);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// Waits for the output readers after the child exited. A descendant that outlived the
/// child and kept a pipe open would otherwise block the readers forever, ignoring the
/// timeout; after a short grace the process tree is stopped so the pipes close.
fn drain_output(session: &Session, readers: &mut [Option<&mut OutputReader>]) {
    let all_done = |readers: &[Option<&mut OutputReader>]| {
        readers
            .iter()
            .all(|reader| reader.as_ref().is_none_or(|reader| reader.is_done()))
    };
    let wait_until = |readers: &[Option<&mut OutputReader>], deadline: Instant| {
        while !all_done(readers) && Instant::now() < deadline {
            std::thread::sleep(OUTPUT_DRAIN_POLL);
        }
        all_done(readers)
    };
    if wait_until(readers, Instant::now() + OUTPUT_DRAIN_GRACE) {
        return;
    }
    session.stop_leftover_descendants();
    let _ = wait_until(readers, Instant::now() + OUTPUT_DRAIN_GRACE);
}

/// Blocks until `pid` exits and returns its raw status and resource usage.
#[cfg(unix)]
fn wait4(pid: libc::pid_t) -> std::io::Result<(libc::c_int, libc::rusage)> {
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

#[cfg(unix)]
fn decode_status(status: libc::c_int) -> (Option<i32>, Option<i32>) {
    if libc::WIFEXITED(status) {
        (Some(libc::WEXITSTATUS(status)), None)
    } else if libc::WIFSIGNALED(status) {
        (None, Some(libc::WTERMSIG(status)))
    } else {
        (None, None)
    }
}

#[cfg(unix)]
fn timeval_ns(tv: libc::timeval) -> u64 {
    let secs = u64::try_from(tv.tv_sec).unwrap_or(0);
    let micros = u64::try_from(tv.tv_usec).unwrap_or(0);
    secs * NANOS_PER_SEC + micros * NANOS_PER_MICRO
}

/// Bytes read so far by an output reader, shared so a detached reader keeps its output.
#[derive(Debug, Default)]
struct SharedCapture {
    bytes: Vec<u8>,
    first_byte_ns: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct CapturedOutput {
    text: String,
    /// Nanoseconds from the run's start instant to the first byte, if any.
    first_byte_ns: Option<u64>,
}

fn spawn_reader<R: Read + Send + 'static>(source: Option<R>, start: Instant) -> OutputReader {
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let shared = Arc::new(Mutex::new(SharedCapture::default()));
    let sink = Arc::clone(&shared);
    let handle = std::thread::spawn(move || {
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
                        if let Ok(mut guard) = sink.lock() {
                            guard.bytes.extend_from_slice(&chunk[..n]);
                            guard.first_byte_ns = first_byte_ns;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        let captured = CapturedOutput {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            first_byte_ns,
        };
        flag.store(true, Ordering::SeqCst);
        captured
    });
    OutputReader {
        handle: Some(handle),
        done,
        shared,
    }
}

/// Wake for the deadline even when RSS samples are far apart. The waiter also
/// unparks the sampler as soon as the process exits.
fn park_sampler(start: Instant, limits: Limits, timed_out: &AtomicBool) {
    let delay = if timed_out.load(Ordering::SeqCst) {
        limits.sample_interval
    } else {
        limits
            .sample_interval
            .min(limits.timeout.saturating_sub(start.elapsed()))
    };
    std::thread::park_timeout(delay);
}

/// Samples the child's RSS until `finished` is set, and kills it once the timeout passes.
fn spawn_sampler(
    pid: u32,
    kill: KillHandle,
    start: Instant,
    limits: Limits,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
) -> JoinHandle<Vec<u64>> {
    std::thread::spawn(move || {
        let mut samples = Vec::new();
        while !finished.load(Ordering::SeqCst) {
            if let Some(rss) = sys::process_rss_bytes(pid)
                && rss > 0
                && !finished.load(Ordering::SeqCst)
            {
                samples.push(rss);
            }
            if start.elapsed() >= limits.timeout
                && !finished.load(Ordering::SeqCst)
                && !timed_out.swap(true, Ordering::SeqCst)
            {
                kill.terminate();
            }
            park_sampler(start, limits, &timed_out);
        }
        samples
    })
}

/// A child that stays running until [`RunningChild::stop`]. Used for HTTP guest servers.
pub struct RunningChild {
    session: Session,
    start: Instant,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    max_rss: Arc<AtomicU64>,
    samples: Arc<Mutex<Vec<u64>>>,
    sampler: Option<JoinHandle<()>>,
    stdout: Option<OutputReader>,
    stderr: Option<OutputReader>,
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
    /// process group (or Windows job) is killed if it runs longer than `timeout`.
    pub fn spawn(
        program: &Path,
        args: &[String],
        cwd: &Path,
        sample_interval: Duration,
        timeout: Duration,
    ) -> Result<Self> {
        let start = Instant::now();
        let mut session = spawn_session(program, args, cwd, Stdio::null())?;
        let finished = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let max_rss = Arc::new(AtomicU64::new(0));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let sampler = spawn_live_sampler(
            session.pid,
            session.kill_handle(),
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
        let stdout = spawn_reader(session.child.stdout.take(), start);
        let stderr = spawn_reader(session.child.stderr.take(), start);
        Ok(Self {
            session,
            start,
            finished,
            timed_out,
            max_rss,
            samples,
            sampler: Some(sampler),
            stdout: Some(stdout),
            stderr: Some(stderr),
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

    /// Ask the process tree to exit, then kill it if it does not, and wait for it.
    ///
    /// On Unix this is `SIGTERM` then `SIGKILL`. Descendants that are still running when the
    /// child has exited are killed too, after a short wait if they hold its output open. On
    /// Windows there is no portable graceful signal, so the job is terminated immediately.
    pub fn stop(mut self) -> Result<StoppedChild> {
        #[cfg(unix)]
        self.session.kill_handle().signal(libc::SIGTERM);
        #[cfg(windows)]
        self.session.kill_handle().terminate();
        let deadline = Instant::now() + GRACEFUL_STOP;
        loop {
            match has_exited(&mut self.session) {
                Ok(true) => return self.finish(Ok(())),
                Ok(false) => {}
                Err(source) => return self.finish(Err(source)),
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(STOP_POLL);
        }
        self.session.kill_handle().terminate();
        let exited = wait_for_exit(&mut self.session);
        self.finish(exited)
    }

    /// Collects the results of a child that exited but, on Unix, is not reaped yet: its pid
    /// keeps the process group id reserved until the leftover descendants are killed.
    fn finish(&mut self, exited: std::io::Result<()>) -> Result<StoppedChild> {
        let wall = self.start.elapsed();
        self.finished.store(true, Ordering::SeqCst);
        if let Some(sampler) = self.sampler.take() {
            sampler.thread().unpark();
            let _ = sampler.join();
        }
        drain_output(
            &self.session,
            &mut [self.stdout.as_mut(), self.stderr.as_mut()],
        );
        let waited = match exited {
            Ok(()) => {
                self.session.stop_leftover_descendants();
                wait_session(&mut self.session)
            }
            Err(source) => Err(source),
        };
        let stdout = self
            .stdout
            .as_mut()
            .map(OutputReader::finish)
            .unwrap_or_default();
        let stderr = self
            .stderr
            .as_mut()
            .map(OutputReader::finish)
            .unwrap_or_default();
        let ttfb_ns = stdout.first_byte_ns;
        let stdout = stdout.text;
        let stderr = stderr.text;
        let waited = waited.map_err(|source| Error::Wait {
            program: self.session.program.clone(),
            source,
        })?;
        let rss_samples = self
            .samples
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        Ok(StoppedChild {
            wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
            user_cpu_ns: waited.user_cpu_ns,
            sys_cpu_ns: waited.sys_cpu_ns,
            peak_rss_bytes: waited
                .peak_rss_bytes
                .max(self.max_rss.load(Ordering::Relaxed)),
            rss_samples,
            exit_code: waited.exit_code,
            signal: waited.signal,
            timed_out: self.timed_out.load(Ordering::SeqCst),
            stdout,
            stderr,
            ttfb_ns,
        })
    }
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        self.session.kill_handle().terminate();
        let exited = wait_for_exit(&mut self.session);
        let _ = self.finish(exited);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_live_sampler(
    pid: u32,
    kill: KillHandle,
    start: Instant,
    limits: Limits,
    finished: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    max_rss: Arc<AtomicU64>,
    samples: Arc<Mutex<Vec<u64>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !finished.load(Ordering::SeqCst) {
            if let Some(rss) = sys::process_rss_bytes(pid)
                && rss > 0
                && !finished.load(Ordering::SeqCst)
            {
                max_rss.fetch_max(rss, Ordering::Relaxed);
                if let Ok(mut list) = samples.lock() {
                    list.push(rss);
                }
            }
            if start.elapsed() >= limits.timeout
                && !finished.load(Ordering::SeqCst)
                && !timed_out.swap(true, Ordering::SeqCst)
            {
                kill.terminate();
            }
            park_sampler(start, limits, &timed_out);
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

    fn lines(text: &str) -> String {
        text.replace("\r\n", "\n")
    }

    #[test]
    fn true_exits_zero_with_a_positive_wall_time_and_peak_rss() {
        let m = sh("exit 0", TEST_TIMEOUT);
        assert_eq!(m.exit_code, Some(0));
        assert!(m.wall_ns > 0);
        assert!(m.peak_rss_bytes > 0);
        assert!(!m.timed_out);
    }

    #[test]
    fn stdout_and_stderr_are_captured_separately() {
        let m = sh("echo out; echo err >&2; exit 3", TEST_TIMEOUT);
        assert_eq!(lines(&m.stdout), "out\n");
        assert_eq!(lines(&m.stderr), "err\n");
        assert_eq!(m.exit_code, Some(3));
        assert!(m.ttfb_ns.is_some(), "{m:?}");
        assert!(m.ttfb_ns.unwrap() <= m.wall_ns, "{m:?}");
    }

    #[test]
    fn ttfb_is_none_when_stdout_is_empty() {
        let m = sh("exit 0", TEST_TIMEOUT);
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
        assert_eq!(lines(&m.stdout), "x");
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
        assert_eq!(lines(&m.stdout), "out");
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
    fn timeout_precedes_the_next_rss_sample() {
        const SLOW_INTERVAL: Duration = Duration::from_secs(3);
        let limits = Limits {
            timeout: SHORT_TIMEOUT,
            sample_interval: SLOW_INTERVAL,
        };
        let start = Instant::now();
        let run = run(
            Path::new("/bin/sh"),
            &["-c".into(), "sleep 2".into()],
            Path::new("."),
            limits,
        )
        .unwrap();
        assert!(run.timed_out, "{run:?}");
        assert!(start.elapsed() < SLOW_INTERVAL);
    }

    #[test]
    fn a_run_past_the_timeout_is_killed() {
        let m = sh("sleep 5", SHORT_TIMEOUT);
        assert!(m.timed_out);
        #[cfg(unix)]
        assert_eq!(m.signal, Some(libc::SIGKILL));
        #[cfg(windows)]
        assert!(m.signal.is_none());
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
        // On Windows the job is terminated and peak RSS still comes from the OS.
        assert!(stopped.peak_rss_bytes > 0);
        assert!(stopped.wall_ns < Duration::from_secs(5).as_nanos() as u64);
    }

    #[test]
    fn captured_output_normalises_crlf_from_the_child() {
        let m = sh("printf 'a\\r\\nb\\n'", TEST_TIMEOUT);
        assert_eq!(lines(&m.stdout), "a\nb\n");
    }

    /// Upper bound for a run whose background descendant keeps the output pipes open.
    #[cfg(unix)]
    const LEFTOVER_DESCENDANT_BOUND: Duration = Duration::from_secs(5);

    #[cfg(unix)]
    #[test]
    fn background_descendant_holding_stdout_does_not_block_the_run() {
        let started = Instant::now();
        let m = sh("sleep 20 & echo done", TEST_TIMEOUT);
        let elapsed = started.elapsed();
        assert!(
            elapsed < LEFTOVER_DESCENDANT_BOUND,
            "run took {elapsed:?} waiting for a background descendant"
        );
        assert_eq!(lines(&m.stdout), "done\n");
        assert_eq!(m.exit_code, Some(0));
        assert!(!m.timed_out);
    }

    #[cfg(unix)]
    #[test]
    fn background_descendant_holding_stderr_does_not_block_the_run() {
        let started = Instant::now();
        let m = sh("sleep 20 >&2 & echo err >&2", TEST_TIMEOUT);
        let elapsed = started.elapsed();
        assert!(
            elapsed < LEFTOVER_DESCENDANT_BOUND,
            "run took {elapsed:?} waiting for a background descendant"
        );
        assert_eq!(lines(&m.stderr), "err\n");
        assert_eq!(m.exit_code, Some(0));
    }

    /// How long a killed descendant may take to disappear.
    #[cfg(unix)]
    const DESCENDANT_EXIT_BOUND: Duration = Duration::from_secs(5);

    /// True while `pid` runs. A killed process that nobody reaped yet does not count.
    #[cfg(unix)]
    fn is_running(pid: &str) -> bool {
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&ps.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// Starts a server whose leader exits on `SIGTERM` and leaves a child that ignores it,
    /// with the child's output redirected by `redirect`. Returns the server and the child's pid.
    #[cfg(unix)]
    fn spawn_stubborn_server(redirect: &str) -> (RunningChild, String) {
        let script =
            format!("(trap '' TERM; echo ready; exec sleep 60 {redirect}) & echo \"pid $!\"; wait");
        let child = RunningChild::spawn(
            Path::new("/bin/sh"),
            &["-c".to_owned(), script],
            Path::new("."),
            TEST_SAMPLE_INTERVAL,
            TEST_TIMEOUT,
        )
        .unwrap();
        let started = Instant::now();
        loop {
            let bytes = child
                .stdout
                .as_ref()
                .unwrap()
                .shared
                .lock()
                .unwrap()
                .bytes
                .clone();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let pid = text.lines().find_map(|line| line.strip_prefix("pid "));
            if let (Some(pid), true) = (pid, text.contains("ready\n")) {
                return (child, pid.to_owned());
            }
            assert!(
                started.elapsed() < TEST_TIMEOUT,
                "server did not start: {text:?}"
            );
            std::thread::sleep(OUTPUT_DRAIN_POLL);
        }
    }

    #[cfg(unix)]
    fn assert_stubborn_descendant_is_stopped(redirect: &str) {
        let (child, pid) = spawn_stubborn_server(redirect);
        assert!(is_running(&pid));
        let stopped = child.stop().unwrap();
        assert_eq!(stopped.signal, Some(libc::SIGTERM), "{stopped:?}");
        let started = Instant::now();
        while is_running(&pid) {
            assert!(
                started.elapsed() < DESCENDANT_EXIT_BOUND,
                "descendant {pid} is still running after stop"
            );
            std::thread::sleep(STOP_POLL);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_kills_a_descendant_that_ignores_sigterm() {
        assert_stubborn_descendant_is_stopped("");
    }

    #[cfg(unix)]
    #[test]
    fn stop_kills_a_silent_descendant_that_ignores_sigterm() {
        assert_stubborn_descendant_is_stopped(">/dev/null 2>&1");
    }
}
