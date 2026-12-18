//! Node-to-node (`kind = "n2n"`) exchanges over TCP or stdio pipes.
//! No extra crates. zbmk is the peer by default: it sends scripted payloads and
//! checks replies. An optional peer process can be started alongside the node.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{N2nMatch, N2nMessage, N2nSettings, N2nTransport};
use crate::load::{HTTP_READY_POLL_MS, free_localhost_port, server_addr, wait_until_open};
use crate::report::N2nResult;
use crate::stats;

/// Default number of times the message list is played per connection.
pub const N2N_DEFAULT_COUNT: u32 = 1;
/// Default parallel connections (or node processes for stdio).
pub const N2N_DEFAULT_CONCURRENCY: u32 = 1;
/// Default per-exchange timeout, in milliseconds.
pub const N2N_DEFAULT_EXCHANGE_TIMEOUT_MS: u64 = 1_000;
/// How long we wait for a listening node to accept TCP, in milliseconds.
pub const N2N_DEFAULT_READY_TIMEOUT_MS: u64 = 10_000;

/// Longest wait for one read of a stdio node's pipe before the deadline is checked again,
/// in milliseconds.
const STDIO_POLL_MS: u64 = 1;

/// Runs the n2n script against one node (and optional peer process).
pub fn run(settings: &N2nSettings, cwd: &Path) -> Result<N2nResult, String> {
    if settings.command.is_empty() {
        return Err("n2n needs a non-empty `command` for the node under test".to_owned());
    }
    if settings.messages.is_empty() {
        return Err("n2n needs at least one message in `messages`".to_owned());
    }
    if settings.concurrency == 0 {
        return Err("n2n concurrency must be at least 1".to_owned());
    }
    if settings.count == 0 {
        return Err("n2n count must be at least 1".to_owned());
    }
    match settings.transport {
        N2nTransport::Tcp => run_tcp(settings, cwd),
        N2nTransport::Stdio => run_stdio(settings, cwd),
    }
}

fn run_tcp(settings: &N2nSettings, cwd: &Path) -> Result<N2nResult, String> {
    let port = free_localhost_port()?;
    let addr = server_addr(port);
    let addr_text = addr.to_string();
    let port_text = port.to_string();
    let node_cmd = expand(&settings.command, &addr_text, &port_text);
    let _node = spawn_process(&node_cmd, cwd, Stdio::null(), Stdio::null())?;
    let _peer = match &settings.peer_command {
        Some(command) if !command.is_empty() => {
            let peer_cmd = expand(command, &addr_text, &port_text);
            Some(spawn_process(&peer_cmd, cwd, Stdio::null(), Stdio::null())?)
        }
        _ => None,
    };

    let ready = Duration::from_millis(settings.ready_timeout_ms);
    let poll = Duration::from_millis(HTTP_READY_POLL_MS);
    wait_until_open(addr, ready, poll)?;
    dispatch_clients(settings, ClientTarget::Tcp(addr))
}

fn run_stdio(settings: &N2nSettings, cwd: &Path) -> Result<N2nResult, String> {
    // One node process per concurrent session; zbmk talks on stdin/stdout.
    if settings.peer_command.is_some() {
        return Err(
            "n2n stdio transport uses zbmk as the peer; `peer_command` is only for TCP".to_owned(),
        );
    }
    let dummy_addr = "stdio";
    let dummy_port = "0";
    let node_cmd = expand(&settings.command, dummy_addr, dummy_port);
    dispatch_clients(
        settings,
        ClientTarget::Stdio {
            cmd: node_cmd,
            cwd: cwd.to_path_buf(),
        },
    )
}

enum ClientTarget {
    Tcp(SocketAddr),
    Stdio { cmd: Vec<String>, cwd: PathBuf },
}

fn dispatch_clients(settings: &N2nSettings, target: ClientTarget) -> Result<N2nResult, String> {
    let acc = Arc::new(Mutex::new(ExchangeAccum::default()));
    let mut handles = Vec::new();
    for _ in 0..settings.concurrency {
        let acc = Arc::clone(&acc);
        let settings = settings.clone();
        let target = target.clone();
        handles.push(thread::spawn(move || worker(&settings, &target, &acc)));
    }
    for handle in handles {
        handle
            .join()
            .map_err(|_| "n2n worker thread panicked".to_owned())??;
    }
    let acc = acc
        .lock()
        .map_err(|err| format!("n2n result lock: {err}"))?
        .clone();
    let total = acc.ok + acc.mismatch + acc.timeout + acc.failed;
    let correctness_ratio = if total == 0 {
        0.0
    } else {
        acc.ok as f64 / total as f64
    };
    Ok(N2nResult {
        transport: settings.transport.as_str().to_owned(),
        concurrency: settings.concurrency,
        count: settings.count,
        exchanges: total,
        ok: acc.ok,
        mismatch: acc.mismatch,
        timeout: acc.timeout,
        failed: acc.failed,
        correctness_ratio,
        exchange_ns: stats::summarize(&acc.latencies_ns),
    })
}

impl Clone for ClientTarget {
    fn clone(&self) -> Self {
        match self {
            Self::Tcp(addr) => Self::Tcp(*addr),
            Self::Stdio { cmd, cwd } => Self::Stdio {
                cmd: cmd.clone(),
                cwd: cwd.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ExchangeAccum {
    ok: u64,
    mismatch: u64,
    timeout: u64,
    failed: u64,
    latencies_ns: Vec<f64>,
}

fn worker(
    settings: &N2nSettings,
    target: &ClientTarget,
    acc: &Arc<Mutex<ExchangeAccum>>,
) -> Result<(), String> {
    let mut local = ExchangeAccum::default();
    let timeout = Duration::from_millis(settings.exchange_timeout_ms);
    match target {
        ClientTarget::Tcp(addr) => {
            let mut stream = TcpStream::connect_timeout(addr, timeout)
                .map_err(|err| format!("n2n connect {addr}: {err}"))?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            play_script(settings, &mut stream, timeout, &mut local);
            let _ = stream.shutdown(Shutdown::Both);
        }
        ClientTarget::Stdio { cmd, cwd } => {
            let mut node = spawn_process(cmd, cwd, Stdio::piped(), Stdio::piped())?;
            let child = &mut node.0;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "n2n stdio node has no stdin".to_owned())?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| "n2n stdio node has no stdout".to_owned())?;
            #[cfg(unix)]
            set_nonblocking(&stdout)?;
            let mut session = StdioSession {
                stdin: &mut stdin,
                stdout: PollingStdout { inner: stdout },
            };
            play_script(settings, &mut session, timeout, &mut local);
            drop(stdin);
        }
    }
    if let Ok(mut acc) = acc.lock() {
        acc.ok += local.ok;
        acc.mismatch += local.mismatch;
        acc.timeout += local.timeout;
        acc.failed += local.failed;
        acc.latencies_ns.extend(local.latencies_ns);
    }
    Ok(())
}

trait Session {
    /// `late` counts earlier exchanges of this session that timed out and whose replies may
    /// still arrive; that many lines are skipped before a line counts as this reply.
    fn send_and_recv(
        &mut self,
        send: &[u8],
        timeout: Duration,
        late: &mut u64,
    ) -> Result<Vec<u8>, ExchangeErr>;
}

enum ExchangeErr {
    Timeout,
    Failed(String),
}

struct StdioSession<'a> {
    stdin: &'a mut dyn Write,
    stdout: PollingStdout,
}

/// Reads a child pipe, returning `WouldBlock` when no data is ready so the n2n
/// deadline loop can stop without hanging. On Unix the pipe is set non-blocking and
/// `poll(2)` waits up to [`STDIO_POLL_MS`] for data, returning the moment a byte arrives,
/// so a reply is not timed to the end of a sleep. On Windows
/// `SetNamedPipeHandleState(PIPE_NOWAIT)` is rejected on anonymous pipes, so we peek first.
struct PollingStdout {
    inner: std::process::ChildStdout,
}

impl Read for PollingStdout {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(windows)]
        {
            match crate::win::pipe_bytes_available(&self.inner)? {
                None => return Ok(0),
                Some(0) => {
                    thread::sleep(Duration::from_millis(STDIO_POLL_MS));
                    return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
                }
                Some(_) => {}
            }
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut fds = libc::pollfd {
                fd: self.inner.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let wait_ms = libc::c_int::try_from(STDIO_POLL_MS).unwrap_or(1);
            // SAFETY: `fds` is one valid `pollfd` for a pipe end this struct owns.
            let ready = unsafe { libc::poll(&mut fds, 1, wait_ms) };
            if ready == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
            }
        }
        self.inner.read(buf)
    }
}

impl Session for TcpStream {
    fn send_and_recv(
        &mut self,
        send: &[u8],
        timeout: Duration,
        late: &mut u64,
    ) -> Result<Vec<u8>, ExchangeErr> {
        self.set_read_timeout(Some(timeout))
            .map_err(|err| ExchangeErr::Failed(err.to_string()))?;
        self.write_all(send)
            .map_err(|err| ExchangeErr::Failed(err.to_string()))?;
        self.flush()
            .map_err(|err| ExchangeErr::Failed(err.to_string()))?;
        read_reply(self, timeout, late)
    }
}

impl Session for StdioSession<'_> {
    fn send_and_recv(
        &mut self,
        send: &[u8],
        timeout: Duration,
        late: &mut u64,
    ) -> Result<Vec<u8>, ExchangeErr> {
        self.stdin
            .write_all(send)
            .map_err(|err| ExchangeErr::Failed(err.to_string()))?;
        self.stdin
            .flush()
            .map_err(|err| ExchangeErr::Failed(err.to_string()))?;
        read_reply(&mut self.stdout, timeout, late)
    }
}

fn read_reply<R: Read>(
    reader: &mut R,
    timeout: Duration,
    late: &mut u64,
) -> Result<Vec<u8>, ExchangeErr> {
    // Line-oriented: read until '\n' or EOF. The socket/pipe already has a read timeout
    // where we could set one (TCP). For stdio we poll with a deadline.
    // A reply that missed its own deadline is still in the stream: the first `late` lines
    // answer earlier messages and are dropped, so they are not timed as this reply.
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if Instant::now() >= deadline {
            return Err(ExchangeErr::Timeout);
        }
        match reader.read(&mut byte) {
            Ok(0) => {
                if buf.is_empty() || *late > 0 {
                    return Err(ExchangeErr::Failed("peer closed the connection".to_owned()));
                }
                return Ok(buf);
            }
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    if *late == 0 {
                        return Ok(buf);
                    }
                    *late -= 1;
                    buf.clear();
                    continue;
                }
                if buf.len() > 1024 * 1024 {
                    return Err(ExchangeErr::Failed(
                        "n2n reply larger than 1 MiB".to_owned(),
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            // The reader has already waited (a pipe poll or the socket read timeout).
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                return Err(ExchangeErr::Timeout);
            }
            Err(err) => return Err(ExchangeErr::Failed(err.to_string())),
        }
    }
}

fn play_script(
    settings: &N2nSettings,
    session: &mut dyn Session,
    timeout: Duration,
    local: &mut ExchangeAccum,
) {
    let mut late = 0;
    for _ in 0..settings.count {
        for message in &settings.messages {
            let start = Instant::now();
            match session.send_and_recv(message.send.as_bytes(), timeout, &mut late) {
                Ok(reply) => {
                    let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    if reply_matches(message, &reply) {
                        local.ok += 1;
                        local.latencies_ns.push(elapsed as f64);
                    } else {
                        local.mismatch += 1;
                    }
                }
                Err(ExchangeErr::Timeout) => {
                    local.timeout += 1;
                    late += 1;
                }
                Err(ExchangeErr::Failed(_reason)) => local.failed += 1,
            }
        }
    }
}

fn reply_matches(message: &N2nMessage, reply: &[u8]) -> bool {
    match message.match_mode {
        N2nMatch::Exact => reply == message.expect.as_bytes(),
        N2nMatch::Line => {
            let Ok(got) = std::str::from_utf8(reply) else {
                return false;
            };
            let got = got.trim_end_matches(['\n', '\r']);
            let expect = message.expect.trim_end_matches(['\n', '\r']);
            got == expect
        }
    }
}

#[cfg(unix)]
fn set_nonblocking(stdout: &std::process::ChildStdout) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let fd = stdout.as_raw_fd();
    // SAFETY: `fd` is a live pipe end we own; fcntl F_GETFL/F_SETFL is well-defined.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
    if flags < 0 {
        return Err(format!(
            "fcntl F_GETFL: {}",
            std::io::Error::last_os_error()
        ));
    }
    let ret = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if ret < 0 {
        return Err(format!(
            "fcntl F_SETFL: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn expand(template: &[String], addr: &str, port: &str) -> Vec<String> {
    template
        .iter()
        .map(|item| {
            item.replace("{addr}", addr)
                .replace("{port}", port)
                .replace("{module}", "")
                .replace("{export}", "")
        })
        .collect()
}

/// Own the process until the session ends, including early returns during setup.
struct NodeProcess(Child);

impl Drop for NodeProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_process(
    command: &[String],
    cwd: &Path,
    stdin: Stdio,
    stdout: Stdio,
) -> Result<NodeProcess, String> {
    let program = command
        .first()
        .ok_or_else(|| "n2n command is empty".to_owned())?;
    let resolved = crate::adapter::resolve_program(Path::new(program));
    let mut cmd = Command::new(&resolved);
    if command.len() > 1 {
        cmd.args(&command[1..]);
    }
    cmd.current_dir(cwd)
        .stdin(stdin)
        .stdout(stdout)
        // Diagnostics are not part of the exchange. An unread pipe can stall the node.
        .stderr(Stdio::null())
        .spawn()
        .map(NodeProcess)
        .map_err(|err| format!("cannot start n2n process `{program}`: {err}"))
}

/// Compiles `tests/fixtures/echo_node.rs` with the current rustc and returns the binary path.
/// Used by unit tests; not part of the public CLI.
#[cfg(test)]
pub fn compile_echo_node() -> PathBuf {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(compile_echo_node_once).clone()
}

#[cfg(test)]
fn compile_echo_node_once() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("tests/fixtures/echo_node.rs");
    let out_dir = manifest.join("target");
    let _ = std::fs::create_dir_all(&out_dir);
    let dest = out_dir.join(format!("zbmk-echo-node{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new("rustc")
        .args(["--edition", "2024", "-O", "-o"])
        .arg(&dest)
        .arg(&src)
        .output()
        .expect("run rustc");
    assert!(
        output.status.success(),
        "rustc failed to build echo_node:
{}",
        String::from_utf8_lossy(&output.stderr)
    );
    dest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::N2nSettings;

    const DELAY_MS: u64 = 200;
    const MIN_MS: u64 = 150;
    const MAX_MS: u64 = 800;

    fn settings_stdio(bin: &Path, extra: &[&str]) -> N2nSettings {
        let mut command = vec![bin.display().to_string(), "--stdio".to_owned()];
        command.extend(extra.iter().map(|s| (*s).to_owned()));
        N2nSettings {
            command,
            peer_command: None,
            transport: N2nTransport::Stdio,
            messages: vec![N2nMessage {
                send: "ping\n".to_owned(),
                expect: "ping\n".to_owned(),
                match_mode: N2nMatch::Exact,
            }],
            count: 3,
            concurrency: 1,
            exchange_timeout_ms: 1_000,
            ready_timeout_ms: N2N_DEFAULT_READY_TIMEOUT_MS,
        }
    }

    #[cfg(unix)]
    #[test]
    fn dropping_a_node_after_setup_failure_reaps_it() {
        let node = spawn_process(
            &["/bin/sh".into(), "-c".into(), "exit 0".into()],
            Path::new("."),
            Stdio::null(),
            Stdio::null(),
        )
        .unwrap();
        let pid = libc::pid_t::try_from(node.0.id()).unwrap();
        drop(node);
        // SAFETY: wait only for our own short-lived child, with no status pointer.
        let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
        assert_eq!(waited, -1, "the node was left for the caller to reap");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn verbose_node_can_reply_after_writing_stderr() {
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &["--verbose"]);
        settings.count = 1;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 1, "{result:?}");
    }

    #[test]
    fn invalid_utf8_is_not_an_empty_line() {
        let message = N2nMessage {
            send: "ping\n".into(),
            expect: "\n".into(),
            match_mode: N2nMatch::Line,
        };
        assert!(reply_matches(&message, b"\r\n"));
        assert!(!reply_matches(&message, b"\xff\n"));
    }

    #[test]
    fn echo_node_over_stdio_is_correct() {
        let bin = compile_echo_node();
        let result = run(&settings_stdio(&bin, &[]), Path::new(".")).unwrap();
        assert_eq!(result.ok, 3, "{result:?}");
        assert_eq!(result.mismatch, 0, "{result:?}");
        assert_eq!(result.timeout, 0, "{result:?}");
        assert_eq!(result.failed, 0, "{result:?}");
        assert_eq!(result.correctness_ratio, 1.0);
        let summary = result.exchange_ns.expect("rtt");
        assert!(summary.p50 > 0.0 && summary.max >= summary.p99);
    }

    #[test]
    fn echo_node_over_tcp_is_correct() {
        let bin = compile_echo_node();
        let settings = N2nSettings {
            command: vec![
                bin.display().to_string(),
                "--listen".to_owned(),
                "{addr}".to_owned(),
            ],
            peer_command: None,
            transport: N2nTransport::Tcp,
            messages: vec![N2nMessage {
                send: "hello\n".to_owned(),
                expect: "hello".to_owned(),
                match_mode: N2nMatch::Line,
            }],
            count: 4,
            concurrency: 2,
            exchange_timeout_ms: 1_000,
            ready_timeout_ms: N2N_DEFAULT_READY_TIMEOUT_MS,
        };
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 8, "{result:?}"); // count 4 * concurrency 2
        assert_eq!(
            result.mismatch + result.timeout + result.failed,
            0,
            "{result:?}"
        );
        assert_eq!(result.correctness_ratio, 1.0);
    }

    #[test]
    fn mismatch_is_counted_and_lowers_correctness() {
        let bin = compile_echo_node();
        let result = run(&settings_stdio(&bin, &["--mismatch"]), Path::new(".")).unwrap();
        assert_eq!(result.ok, 0, "{result:?}");
        assert_eq!(result.mismatch, 3, "{result:?}");
        assert_eq!(result.correctness_ratio, 0.0);
        assert!(result.exchange_ns.is_none());
    }

    #[test]
    fn timeout_is_counted_when_the_node_is_too_slow() {
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &["--delay-ms", "400"]);
        settings.exchange_timeout_ms = 80;
        settings.count = 2;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 0, "{result:?}");
        assert!(result.timeout >= 1, "{result:?}");
        assert!(result.correctness_ratio == 0.0);
    }

    #[cfg(unix)]
    #[test]
    fn stdio_exchange_time_is_not_rounded_up_to_the_poll_sleep() {
        // An echo answers in well under a millisecond. Sleeping between reads of the pipe
        // made every exchange last at least one sleep.
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &[]);
        settings.count = 50;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 50, "{result:?}");
        let fastest = result.exchange_ns.expect("rtt").min;
        let poll_sleep = Duration::from_millis(STDIO_POLL_MS).as_nanos() as f64;
        assert!(fastest < poll_sleep, "fastest exchange took {fastest} ns");
    }

    #[test]
    fn late_reply_is_not_credited_to_a_later_exchange() {
        // The node answers every 250 ms and each exchange waits 100 ms, so no reply is ever in
        // time. The reply to the first message arrives while the third exchange is waiting.
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &["--delay-ms", "250"]);
        settings.exchange_timeout_ms = 100;
        settings.count = 5;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 0, "{result:?}");
        assert_eq!(result.timeout, 5, "{result:?}");
        assert!(result.exchange_ns.is_none(), "{result:?}");
    }

    #[test]
    fn peer_crash_is_counted_as_failed_or_timeout() {
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &["--crash-after", "1"]);
        settings.count = 4;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 1, "{result:?}");
        assert!(
            result.failed + result.timeout >= 1,
            "later exchanges should fail after the crash, {result:?}"
        );
        assert!(result.correctness_ratio < 1.0);
    }

    #[test]
    fn exchange_latency_tracks_a_known_delay() {
        let bin = compile_echo_node();
        let mut settings = settings_stdio(&bin, &["--delay-ms", "200"]);
        settings.count = 3;
        settings.exchange_timeout_ms = 2_000;
        let result = run(&settings, Path::new(".")).unwrap();
        assert_eq!(result.ok, 3, "{result:?}");
        let summary = result.exchange_ns.expect("rtt");
        let min = Duration::from_millis(MIN_MS).as_nanos() as f64;
        let max = Duration::from_millis(MAX_MS).as_nanos() as f64;
        assert!(
            summary.p50 >= min,
            "p50 {} shorter than the delay, {result:?}",
            summary.p50
        );
        assert!(summary.p95 >= summary.p50);
        assert!(summary.p99 >= summary.p95);
        assert!(summary.max >= summary.p99);
        assert!(
            summary.max <= max,
            "max {} far over the delay, {result:?}",
            summary.max
        );
        let _ = DELAY_MS;
    }
}
