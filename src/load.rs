//! A std-only HTTP load client: many threads, each holding a `TcpStream`, issue GET
//! requests for a measured duration. No extra crates. Used by the `http_load` benchmark
//! kind; also tested against a tiny in-process server.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::stats::{self, Summary};

/// Concurrent connections used when a suite does not say.
pub const LOAD_CONCURRENCY: [u32; 4] = [1, 8, 32, 128];
/// Measurement duration of each concurrency level, in milliseconds.
pub const LOAD_DURATION_MS: u64 = 5_000;
/// Unmeasured warm-up at each concurrency level, in milliseconds.
pub const LOAD_WARMUP_MS: u64 = 1_000;
/// Default request path.
pub const LOAD_PATH: &str = "/";
/// Default expected HTTP status.
pub const LOAD_EXPECTED_STATUS: u16 = 200;
/// How long we wait for the guest server to accept connections, in milliseconds.
pub const HTTP_READY_TIMEOUT_MS: u64 = 10_000;
/// Interval between readiness probes, in milliseconds.
pub const HTTP_READY_POLL_MS: u64 = 20;
/// Safety timeout for a long-running HTTP guest, in milliseconds.
pub const HTTP_SERVER_TIMEOUT_MS: u64 = 600_000;
/// Loopback address the guest server is bound to.
pub const HTTP_BIND_HOST: &str = "127.0.0.1";

const HTTP_VERSION: &str = "HTTP/1.1";
const HEADER_END: &[u8] = b"\r\n\r\n";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const NO_CONTENT: u16 = 204;
const NOT_MODIFIED: u16 = 304;
const INFORMATIONAL: std::ops::Range<u16> = 100..200;
const SWITCHING_PROTOCOLS: u16 = 101;
/// Interim (1xx) responses accepted before the final response of one request.
const MAX_INTERIM_RESPONSES: usize = 16;

/// What one measured concurrency level should do.
#[derive(Debug, Clone)]
pub struct LoadSpec {
    pub addr: SocketAddr,
    pub path: String,
    pub concurrency: u32,
    pub duration: Duration,
    pub expected_status: u16,
    pub expected_body: Option<String>,
}

/// Numbers from one measured concurrency level.
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    pub concurrency: u32,
    pub duration: Duration,
    pub requests: u64,
    pub ok: u64,
    pub failed: u64,
    pub rps: f64,
    pub latency_ns: Option<Summary>,
    /// Time to first response byte (connect or write start to first byte).
    /// Lower is better.
    pub ttfb_ns: Option<Summary>,
}

/// Picks a free TCP port on 127.0.0.1. The port is released before this returns, so a
/// later bind can race; the caller retries or reports a bind error.
pub fn free_localhost_port() -> Result<u16, String> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|err| format!("cannot reserve a localhost port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("cannot read the reserved port: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// The socket address of the guest HTTP server for `port`.
pub fn server_addr(port: u16) -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

/// Waits until `addr` accepts a TCP connection, or `timeout` passes.
pub fn wait_until_open(addr: SocketAddr, timeout: Duration, poll: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if TcpStream::connect_timeout(&addr, poll).is_ok() {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "server at {addr} did not accept a connection within {} ms",
                timeout.as_millis()
            ));
        }
        thread::sleep(poll);
    }
}

/// Runs one measured load against a listening server. `duration` is the measurement
/// window; the caller is expected to have warmed the server already if it wants a warm-up.
pub fn run_load(spec: &LoadSpec) -> Result<LoadOutcome, String> {
    run_load_with_initial_connect(spec, connect)
}

fn run_load_with_initial_connect<F>(
    spec: &LoadSpec,
    initial_connect: F,
) -> Result<LoadOutcome, String>
where
    F: Fn(&SocketAddr) -> Option<TcpStream> + Send + Sync + 'static,
{
    if spec.concurrency == 0 {
        return Err("http load concurrency must be at least 1".to_owned());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let shared: Arc<Mutex<WorkerAccum>> = Arc::new(Mutex::new(WorkerAccum::default()));
    let initial_connect = Arc::new(initial_connect);
    let (ready_tx, ready_rx) = mpsc::channel();
    let mut handles = Vec::new();
    let mut starters = Vec::new();
    for _ in 0..spec.concurrency {
        let worker_stop = Arc::clone(&stop);
        let shared = Arc::clone(&shared);
        let spec = spec.clone();
        let initial_connect = Arc::clone(&initial_connect);
        let ready = ready_tx.clone();
        let (start, start_signal) = mpsc::channel();
        let handle = thread::Builder::new().spawn(move || {
            // Even a failed initial connection is ready: the measured loop retries it.
            let stream = initial_connect(&spec.addr);
            let announced = ready.send(());
            drop(ready);
            if announced.is_ok() && start_signal.recv().is_ok() {
                worker(spec, stream, worker_stop, shared);
            }
        });
        match handle {
            Ok(handle) => {
                handles.push(handle);
                starters.push(start);
            }
            Err(err) => {
                drop(starters);
                join_all(handles);
                return Err(format!("cannot start HTTP load worker: {err}"));
            }
        }
    }
    drop(ready_tx);
    // Do not spend the measured window on thread creation or initial connection setup.
    // The readiness channel disconnects if a worker exits before announcing; dropping
    // the start senders releases every waiter, unlike a fixed-count barrier.
    for _ in &handles {
        if ready_rx.recv().is_err() {
            drop(starters);
            join_all(handles);
            return Err("HTTP load worker exited before it was ready".to_owned());
        }
    }
    let measure_start = Instant::now();
    let started = starters.iter().try_for_each(|start| start.send(()));
    drop(starters);
    if started.is_err() {
        stop.store(true, Ordering::SeqCst);
        join_all(handles);
        return Err("HTTP load worker exited before measurement started".to_owned());
    }
    thread::sleep(spec.duration.saturating_sub(measure_start.elapsed()));
    stop.store(true, Ordering::SeqCst);
    join_all(handles);
    let elapsed = measure_start.elapsed();
    let acc = shared
        .lock()
        .map_err(|err| format!("load result lock: {err}"))?
        .clone();
    let seconds = elapsed.as_secs_f64();
    let rps = if seconds > 0.0 {
        acc.ok as f64 / seconds
    } else {
        0.0
    };
    Ok(LoadOutcome {
        concurrency: spec.concurrency,
        duration: elapsed,
        requests: acc.ok + acc.failed,
        ok: acc.ok,
        failed: acc.failed,
        rps,
        latency_ns: stats::summarize(&acc.latencies_ns),
        ttfb_ns: stats::summarize(&acc.ttfbs_ns),
    })
}

/// Unmeasured warm-up: the same request pattern, results discarded.
pub fn warmup(spec: &LoadSpec, duration: Duration) -> Result<(), String> {
    let mut warm = spec.clone();
    warm.duration = duration;
    let _ = run_load(&warm)?;
    Ok(())
}

/// One request on a fresh connection, after the server is accepting TCP.
/// Returns TTFB in nanoseconds: connect start to the first response byte.
/// Lower is better. Used as the case's cold first-request TTFB, before warm-up.
pub fn cold_ttfb(spec: &LoadSpec) -> Result<u64, String> {
    let start = Instant::now();
    let mut stream = connect(&spec.addr)
        .ok_or_else(|| format!("could not connect to {} for cold TTFB", spec.addr))?;
    let timing = one_request(&mut stream, spec, Some(start))?;
    Ok(timing.ttfb_ns)
}

/// Timings of one successful HTTP request.
struct RequestTiming {
    close: bool,
    /// Connect or write start to the first response byte.
    ttfb_ns: u64,
    /// Write start to the last byte of the response (does not include connect).
    duration_ns: u64,
}

/// A `Read` adapter that records when the first byte arrives, relative to `start`.
struct FirstByte<R> {
    inner: R,
    start: Instant,
    first_byte_ns: Option<u64>,
}

impl<R: Read> Read for FirstByte<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 && self.first_byte_ns.is_none() {
            self.first_byte_ns =
                Some(u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
        Ok(n)
    }
}

#[derive(Debug, Clone, Default)]
struct WorkerAccum {
    ok: u64,
    failed: u64,
    latencies_ns: Vec<f64>,
    ttfbs_ns: Vec<f64>,
}

fn worker(
    spec: LoadSpec,
    mut stream: Option<TcpStream>,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<WorkerAccum>>,
) {
    let mut local = WorkerAccum::default();
    while !stop.load(Ordering::Relaxed) {
        // TTFB clock: connect start when we must open a socket, otherwise request write start.
        let connect_start = stream.is_none().then(Instant::now);
        if stream.is_none() {
            stream = connect(&spec.addr);
        }
        let Some(active) = stream.as_mut() else {
            local.failed += 1;
            continue;
        };
        match one_request(active, &spec, connect_start) {
            Ok(timing) => {
                local.ok += 1;
                local.latencies_ns.push(timing.duration_ns as f64);
                local.ttfbs_ns.push(timing.ttfb_ns as f64);
                if timing.close {
                    stream = None;
                }
            }
            Err(_) => {
                local.failed += 1;
                let _ = active.shutdown(Shutdown::Both);
                stream = None;
            }
        }
    }
    if let Ok(mut acc) = shared.lock() {
        acc.ok += local.ok;
        acc.failed += local.failed;
        acc.latencies_ns.extend(local.latencies_ns);
        acc.ttfbs_ns.extend(local.ttfbs_ns);
    }
}

fn connect(addr: &SocketAddr) -> Option<TcpStream> {
    let stream =
        TcpStream::connect_timeout(addr, Duration::from_millis(HTTP_READY_TIMEOUT_MS)).ok()?;
    stream.set_nodelay(true).ok()?;
    Some(stream)
}

fn one_request(
    stream: &mut TcpStream,
    spec: &LoadSpec,
    connect_start: Option<Instant>,
) -> Result<RequestTiming, String> {
    let host = match spec.addr {
        SocketAddr::V4(addr) => format!("{}:{}", addr.ip(), addr.port()),
        SocketAddr::V6(addr) => format!("[{}]:{}", addr.ip(), addr.port()),
    };
    let request = format!(
        "GET {} {HTTP_VERSION}\r\nHost: {host}\r\nConnection: keep-alive\r\n\r\n",
        spec.path
    );
    let write_start = Instant::now();
    stream
        .write_all(request.as_bytes())
        .map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())?;
    let mut probe = FirstByte {
        inner: stream,
        start: connect_start.unwrap_or(write_start),
        first_byte_ns: None,
    };
    let (status, body, close) = read_response(&mut probe)?;
    let ttfb_ns = probe
        .first_byte_ns
        .ok_or_else(|| "server closed the connection without sending a byte".to_owned())?;
    let duration_ns = u64::try_from(write_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    if status != spec.expected_status {
        return Err(format!(
            "status {status}, expected {}",
            spec.expected_status
        ));
    }
    if let Some(expected) = &spec.expected_body
        && !body.contains(expected)
    {
        return Err("response body did not contain the expected text".to_owned());
    }
    Ok(RequestTiming {
        close,
        ttfb_ns,
        duration_ns,
    })
}

fn read_response<R: Read>(stream: &mut R) -> Result<(u16, String, bool), String> {
    let mut buffer = Vec::new();
    let mut interim = 0;
    let (header_end, status) = loop {
        let header_end = loop {
            if let Some(pos) = find_subsequence(&buffer, HEADER_END) {
                break pos;
            }
            if buffer.len() > MAX_HEADER_BYTES {
                return Err("HTTP headers larger than the limit".to_owned());
            }
            ensure_more(stream, &mut buffer, "headers")?;
        };
        let header_text = std::str::from_utf8(&buffer[..header_end])
            .map_err(|_| "HTTP headers are not UTF-8".to_owned())?;
        let status = parse_status(header_text)?;
        // RFC 9110 15.2: interim 1xx responses (100 Continue, 103 Early Hints, ...) come
        // before the final response on the same connection. Skip them; 101 ends HTTP/1.1.
        if INFORMATIONAL.contains(&status) && status != SWITCHING_PROTOCOLS {
            interim += 1;
            if interim > MAX_INTERIM_RESPONSES {
                return Err("too many interim HTTP responses".to_owned());
            }
            buffer.drain(..header_end + HEADER_END.len());
            continue;
        }
        break (header_end, status);
    };
    let header_text = std::str::from_utf8(&buffer[..header_end])
        .map_err(|_| "HTTP headers are not UTF-8".to_owned())?;
    let close = header_text.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("connection")
                && value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("close"))
        })
    });
    if INFORMATIONAL.contains(&status) || matches!(status, NO_CONTENT | NOT_MODIFIED) {
        return Ok((status, String::new(), close));
    }
    let body_start = header_end + HEADER_END.len();
    // RFC 9112: Transfer-Encoding takes precedence over Content-Length.
    if transfer_encoding_is_chunked(header_text) {
        let body = read_chunked_body(stream, &mut buffer, body_start)?;
        return Ok((status, body, close));
    }
    if let Some(length) = parse_content_length(header_text)? {
        if length > MAX_BODY_BYTES {
            return Err("HTTP body larger than the limit".to_owned());
        }
        ensure_len(stream, &mut buffer, body_start + length, "body")?;
        let body = String::from_utf8_lossy(&buffer[body_start..body_start + length]).into_owned();
        Ok((status, body, close))
    } else {
        // EOF frames the body. Read one extra byte to detect an oversized response.
        let limit = MAX_BODY_BYTES + 1 - (buffer.len() - body_start);
        stream
            .take(limit as u64)
            .read_to_end(&mut buffer)
            .map_err(|err| err.to_string())?;
        if buffer.len() - body_start > MAX_BODY_BYTES {
            return Err("HTTP body larger than the limit".to_owned());
        }
        let body = String::from_utf8_lossy(&buffer[body_start..]).into_owned();
        Ok((status, body, true))
    }
}

/// Reads until `buffer` is at least `min_len` bytes.
fn ensure_len<R: Read>(
    stream: &mut R,
    buffer: &mut Vec<u8>,
    min_len: usize,
    what: &str,
) -> Result<(), String> {
    let mut chunk = [0u8; 1024];
    while buffer.len() < min_len {
        let n = stream.read(&mut chunk).map_err(|err| err.to_string())?;
        if n == 0 {
            return Err(format!(
                "server closed the connection before the {what} ended"
            ));
        }
        buffer.extend_from_slice(&chunk[..n]);
        if buffer.len() > MAX_HEADER_BYTES + MAX_BODY_BYTES {
            return Err("HTTP response larger than the limit".to_owned());
        }
    }
    Ok(())
}

/// Reads at least one more byte from the stream into `buffer`.
fn ensure_more<R: Read>(stream: &mut R, buffer: &mut Vec<u8>, what: &str) -> Result<(), String> {
    ensure_len(stream, buffer, buffer.len() + 1, what)
}

fn read_line<R: Read>(
    stream: &mut R,
    buffer: &mut Vec<u8>,
    pos: &mut usize,
) -> Result<String, String> {
    loop {
        if let Some(rel) = find_subsequence(&buffer[*pos..], b"\n") {
            let end = *pos + rel;
            let line = &buffer[*pos..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let text = std::str::from_utf8(line)
                .map_err(|_| "HTTP chunk size line is not UTF-8".to_owned())?
                .to_owned();
            *pos = end + 1;
            return Ok(text);
        }
        ensure_more(stream, buffer, "body")?;
    }
}

fn read_chunked_body<R: Read>(
    stream: &mut R,
    buffer: &mut Vec<u8>,
    mut pos: usize,
) -> Result<String, String> {
    let mut body = Vec::new();
    loop {
        let line = read_line(stream, buffer, &mut pos)?;
        let size_token = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_token, 16)
            .map_err(|_| format!("invalid HTTP chunk size `{line}`"))?;
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err("HTTP body larger than the limit".to_owned());
        }
        if size == 0 {
            // Consume trailers, ending at an empty line (the final CRLF).
            loop {
                let trailer = read_line(stream, buffer, &mut pos)?;
                if trailer.is_empty() {
                    break;
                }
            }
            break;
        }
        ensure_len(stream, buffer, pos + size + 2, "body")?;
        body.extend_from_slice(&buffer[pos..pos + size]);
        pos += size;
        if &buffer[pos..pos + 2] != b"\r\n" {
            return Err("HTTP chunk is missing the trailing CRLF".to_owned());
        }
        pos += 2;
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn transfer_encoding_is_chunked(headers: &str) -> bool {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return value
                .split(',')
                .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"));
        }
    }
    false
}

fn parse_status(headers: &str) -> Result<u16, String> {
    let first = headers.lines().next().ok_or("empty HTTP response")?;
    let mut parts = first.split_whitespace();
    let _version = parts.next().ok_or("missing HTTP version")?;
    let status = parts.next().ok_or("missing HTTP status")?;
    status
        .parse()
        .map_err(|_| format!("invalid HTTP status `{status}`"))
}

fn parse_content_length(headers: &str) -> Result<Option<usize>, String> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .trim()
                .parse()
                .map_err(|_| format!("invalid Content-Length `{value}`"))?;
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn join_all(handles: Vec<JoinHandle<()>>) {
    for handle in handles {
        let _ = handle.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const BODY: &str = "hello\n";
    const TEST_CONCURRENCY: u32 = 4;
    const TEST_DURATION: Duration = Duration::from_millis(200);

    fn serve_one(mut stream: TcpStream) {
        let mut incoming = [0u8; 1024];
        loop {
            match stream.read(&mut incoming) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let body = BODY.as_bytes();
                    let response = format!(
                        "{HTTP_VERSION} 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                        body.len()
                    );
                    if stream.write_all(response.as_bytes()).is_err() {
                        return;
                    }
                    if stream.write_all(body).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                }
            }
        }
    }

    fn spawn_hello_server() -> (SocketAddr, JoinHandle<()>, Arc<AtomicBool>) {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        thread::spawn(move || serve_one(stream));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, handle, stop)
    }

    #[test]
    fn load_against_a_local_server_reports_requests_and_latency() {
        let (addr, server, stop) = spawn_hello_server();
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: TEST_CONCURRENCY,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let cold = cold_ttfb(&spec).unwrap();
        assert!(cold > 0);
        let outcome = run_load(&spec).unwrap();
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.concurrency, TEST_CONCURRENCY);
        let latency = outcome.latency_ns.expect("latencies");
        assert!(latency.p50 > 0.0);
        assert!(latency.p95 >= latency.p50);
        assert!(latency.p99 >= latency.p95);
        let ttfb = outcome.ttfb_ns.expect("ttfb");
        assert!(ttfb.p50 > 0.0, "{outcome:?}");
        assert!(ttfb.p95 >= ttfb.p50);
        assert!(ttfb.p99 >= ttfb.p95);
        // A reconnect's TTFB includes the connect, while latency starts at the write.
        assert_eq!(u64::try_from(latency.n).unwrap(), outcome.ok);
        assert_eq!(u64::try_from(ttfb.n).unwrap(), outcome.ok);
        assert!(outcome.rps > 0.0);
    }

    #[test]
    fn load_measurement_waits_for_initial_connections() {
        // Deliberately make every initial connection slower than the measured window.
        // A worker which starts on a fixed timer would see stop before its first GET.
        const SETUP_DELAY: Duration = Duration::from_millis(400);
        let (addr, server, stop) = spawn_hello_server();
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: TEST_CONCURRENCY,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let started = Instant::now();
        let outcome = run_load_with_initial_connect(&spec, |addr| {
            thread::sleep(SETUP_DELAY);
            connect(addr)
        })
        .unwrap();
        let elapsed = started.elapsed();
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.requests, outcome.ok + outcome.failed);
        assert_eq!(
            u64::try_from(outcome.latency_ns.expect("latency").n).unwrap(),
            outcome.ok
        );
        assert_eq!(
            u64::try_from(outcome.ttfb_ns.expect("ttfb").n).unwrap(),
            outcome.ok
        );
        assert!(outcome.rps > 0.0);
        assert!(outcome.duration >= TEST_DURATION);
        assert!(
            elapsed.saturating_sub(outcome.duration) >= SETUP_DELAY,
            "initial connection setup was included in the measured window: {outcome:?}, total {elapsed:?}"
        );
    }

    #[test]
    fn load_retries_missing_initial_connections() {
        let (addr, server, stop) = spawn_hello_server();
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: TEST_CONCURRENCY,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let outcome = run_load_with_initial_connect(&spec, |_| None).unwrap();
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.requests, outcome.ok + outcome.failed);
    }

    #[test]
    fn load_counts_failed_connections_without_success_samples() {
        // Port zero is reserved, never a listening port. Use loopback rather than
        // racing another test for an ephemeral port that was released before connect.
        let spec = LoadSpec {
            addr: server_addr(0),
            path: LOAD_PATH.to_owned(),
            concurrency: 1,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: None,
        };
        let outcome = run_load(&spec).unwrap();
        assert!(outcome.requests > 0, "{outcome:?}");
        assert_eq!(outcome.requests, outcome.failed);
        assert_eq!(outcome.ok, 0);
        assert_eq!(outcome.rps, 0.0);
        assert!(outcome.latency_ns.is_none());
        assert!(outcome.ttfb_ns.is_none());
        assert!(outcome.duration >= TEST_DURATION);
    }

    #[test]
    fn load_releases_ready_workers_when_another_exits_before_ready() {
        const FAILURE_WATCHDOG: Duration = Duration::from_millis(HTTP_READY_TIMEOUT_MS * 2);
        let (addr, server, stop) = spawn_hello_server();
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: TEST_CONCURRENCY,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let first = AtomicBool::new(true);
        let (done, result) = mpsc::channel();
        // Guard the regression itself against hanging if the release path breaks.
        let handle = thread::spawn(move || {
            let outcome = run_load_with_initial_connect(&spec, move |addr| {
                assert!(
                    !first.swap(false, Ordering::SeqCst),
                    "fixture worker exited"
                );
                connect(addr)
            });
            done.send(outcome).unwrap();
        });
        let outcome = result.recv_timeout(FAILURE_WATCHDOG);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        let outcome = outcome.expect("worker failure must release readiness waiters");
        handle.join().unwrap();
        assert_eq!(
            outcome.unwrap_err(),
            "HTTP load worker exited before it was ready"
        );
    }

    #[test]
    fn keep_alive_ttfb_and_latency_start_at_the_same_write() {
        let (addr, server, stop) = spawn_hello_server();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: 1,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let (initial, reused) = {
            let connect_start = Instant::now();
            let mut socket = connect(&addr).unwrap();
            (
                one_request(&mut socket, &spec, Some(connect_start)).unwrap(),
                one_request(&mut socket, &spec, None).unwrap(),
            )
        };
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        assert!(initial.ttfb_ns > 0);
        assert!(reused.ttfb_ns > 0);
        assert!(reused.ttfb_ns <= reused.duration_ns);
    }

    #[test]
    fn free_localhost_port_is_nonzero() {
        assert!(free_localhost_port().unwrap() != 0);
    }

    /// A `Read` that yields one prepared slice per `read`, so headers and the
    /// chunked body can arrive in separate syscalls (as `wasmtime serve` may do).
    struct SplitRead {
        parts: Vec<Vec<u8>>,
        index: usize,
    }

    impl Read for SplitRead {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.index >= self.parts.len() {
                return Ok(0);
            }
            let part = &self.parts[self.index];
            self.index += 1;
            let n = part.len().min(buf.len());
            buf[..n].copy_from_slice(&part[..n]);
            Ok(n)
        }
    }

    fn wasmtime_like_chunked(body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "{HTTP_VERSION} 200 OK\r\ncontent-type: text/plain\r\ntransfer-encoding: chunked\r\n\r\n"
        )
        .into_bytes();
        out.extend(format!("{:x}\r\n", body.len()).into_bytes());
        out.extend(body);
        out.extend(b"\r\n0\r\n\r\n");
        out
    }

    #[test]
    fn close_delimited_body_includes_bytes_after_the_first_read() {
        let mut stream = SplitRead {
            parts: vec![
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhe".to_vec(),
                b"llo".to_vec(),
            ],
            index: 0,
        };
        let (_, body, close) = read_response(&mut stream).unwrap();
        assert_eq!(body, "hello");
        assert!(close);
    }

    #[test]
    fn no_content_does_not_wait_for_eof() {
        let mut stream = SplitRead {
            parts: vec![
                b"HTTP/1.1 204 No Content\r\n\r\n".to_vec(),
                b"next".to_vec(),
            ],
            index: 0,
        };
        assert!(read_response(&mut stream).unwrap().1.is_empty());
        assert_eq!(stream.index, 1);
    }

    #[test]
    fn interim_responses_are_skipped_before_the_final_one() {
        let mut stream = SplitRead {
            parts: vec![
                b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\nHTTP/1.1 100 Continue\r\n\r\n"
                    .to_vec(),
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".to_vec(),
                b"next".to_vec(),
            ],
            index: 0,
        };
        let (status, body, close) = read_response(&mut stream).unwrap();
        assert_eq!((status, body.as_str(), close), (200, "hello", false));
        assert_eq!(stream.index, 2);
    }

    #[test]
    fn endless_interim_responses_are_an_error() {
        let raw = b"HTTP/1.1 103 Early Hints\r\n\r\n".repeat(MAX_INTERIM_RESPONSES + 1);
        assert!(read_response(&mut std::io::Cursor::new(raw)).is_err());
    }

    #[test]
    fn chunked_response_decodes_the_body() {
        let raw = wasmtime_like_chunked(b"hello\n");
        let (status, body, _) = read_response(&mut std::io::Cursor::new(raw)).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "hello\n");
    }

    #[test]
    fn chunked_response_is_read_when_body_arrives_after_headers() {
        let raw = wasmtime_like_chunked(b"hello\n");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("headers");
        let split = split + 4;
        let mut stream = SplitRead {
            parts: vec![raw[..split].to_vec(), raw[split..].to_vec()],
            index: 0,
        };
        let (status, body, _) = read_response(&mut stream).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "hello\n");
    }

    fn serve_chunked(mut stream: TcpStream) {
        let mut incoming = [0u8; 1024];
        loop {
            match stream.read(&mut incoming) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let body = BODY.as_bytes();
                    let headers = format!(
                        "{HTTP_VERSION} 200 OK\r\ncontent-type: text/plain\r\ntransfer-encoding: chunked\r\n\r\n"
                    );
                    if stream.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    // Flush headers first so the client must keep reading, like a
                    // real `wasmtime serve` response that arrives in more than one packet.
                    let _ = stream.flush();
                    let mut payload = format!("{:x}\r\n", body.len()).into_bytes();
                    payload.extend(body);
                    payload.extend(b"\r\n0\r\n\r\n");
                    if stream.write_all(&payload).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                }
            }
        }
    }

    fn spawn_chunked_server() -> (SocketAddr, JoinHandle<()>, Arc<AtomicBool>) {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        thread::spawn(move || serve_chunked(stream));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, handle, stop)
    }

    #[test]
    fn load_against_a_chunked_server_has_no_body_failures() {
        let (addr, server, stop) = spawn_chunked_server();
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let outcome = run_load(&LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: TEST_CONCURRENCY,
            duration: TEST_DURATION,
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        })
        .unwrap();
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        assert!(outcome.rps > 0.0);
    }
    fn serve_delayed_first_byte(mut stream: TcpStream, delay: Duration) {
        let mut incoming = [0u8; 1024];
        loop {
            match stream.read(&mut incoming) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    thread::sleep(delay);
                    let body = BODY.as_bytes();
                    let response = format!(
                        "{HTTP_VERSION} 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                        body.len()
                    );
                    if stream.write_all(response.as_bytes()).is_err() {
                        return;
                    }
                    if stream.write_all(body).is_err() {
                        return;
                    }
                    let _ = stream.flush();
                }
            }
        }
    }

    fn spawn_delayed_server(delay: Duration) -> (SocketAddr, JoinHandle<()>, Arc<AtomicBool>) {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        thread::spawn(move || serve_delayed_first_byte(stream, delay));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, handle, stop)
    }

    #[test]
    fn ttfb_tracks_a_known_delay_before_the_first_response_byte() {
        const DELAY: Duration = Duration::from_millis(200);
        const MIN: Duration = Duration::from_millis(150);
        let (addr, server, stop) = spawn_delayed_server(DELAY);
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let spec = LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: 1,
            duration: Duration::from_millis(400),
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        };
        let cold_start = Instant::now();
        let cold = cold_ttfb(&spec).unwrap();
        let cold_elapsed = cold_start.elapsed();
        assert!(
            cold >= u64::try_from(MIN.as_nanos()).unwrap(),
            "cold TTFB {cold} ns shorter than the delay"
        );
        assert!(
            u128::from(cold) <= cold_elapsed.as_nanos(),
            "cold TTFB exceeds the time spent in the request"
        );
        let run_start = Instant::now();
        let outcome = run_load(&spec).unwrap();
        let elapsed = run_start.elapsed().as_nanos() as f64;
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        let ttfb = outcome.ttfb_ns.expect("ttfb");
        assert!(
            ttfb.p50 >= MIN.as_nanos() as f64,
            "ttfb p50 {} shorter than the delay, {outcome:?}",
            ttfb.p50
        );
        assert!(
            ttfb.max <= elapsed,
            "ttfb max {} exceeds the time spent in the run, {outcome:?}",
            ttfb.max
        );
        let latency = outcome.latency_ns.expect("latency");
        // Request duration is write-to-last-byte, so it is at least the delay
        // before the first byte, and max is the single longest request.
        assert!(latency.p50 >= MIN.as_nanos() as f64, "{outcome:?}");
        assert!(latency.p95 >= latency.p50, "{outcome:?}");
        assert!(latency.p99 >= latency.p95, "{outcome:?}");
        assert!(latency.max >= latency.p99, "{outcome:?}");
        assert!(
            latency.max <= elapsed,
            "latency max {} exceeds the time spent in the run, {outcome:?}",
            latency.max
        );
    }

    #[test]
    fn request_duration_reports_percentiles_and_max_on_a_known_delay() {
        const DELAY: Duration = Duration::from_millis(200);
        const MIN: Duration = Duration::from_millis(150);
        let (addr, server, stop) = spawn_delayed_server(DELAY);
        wait_until_open(addr, Duration::from_secs(2), Duration::from_millis(5)).unwrap();
        let run_start = Instant::now();
        let outcome = run_load(&LoadSpec {
            addr,
            path: LOAD_PATH.to_owned(),
            concurrency: 1,
            duration: Duration::from_millis(400),
            expected_status: LOAD_EXPECTED_STATUS,
            expected_body: Some("hello".to_owned()),
        })
        .unwrap();
        let elapsed = run_start.elapsed().as_nanos() as f64;
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
        assert!(outcome.ok > 0, "{outcome:?}");
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        let duration = outcome.latency_ns.expect("request duration");
        assert!(duration.p50 >= MIN.as_nanos() as f64, "{outcome:?}");
        assert!(duration.p95 >= duration.p50, "{outcome:?}");
        assert!(duration.p99 >= duration.p95, "{outcome:?}");
        assert!(duration.max >= duration.p99, "{outcome:?}");
        assert!(
            duration.max <= elapsed,
            "duration max {} exceeds the time spent in the run, {outcome:?}",
            duration.max
        );
        // A single-concurrency window of a delayed server should not hide the delay in max.
        assert!(duration.max >= DELAY.as_nanos() as f64, "{outcome:?}");
    }
}
