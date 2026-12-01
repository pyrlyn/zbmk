//! A std-only HTTP load client: many threads, each holding a `TcpStream`, issue GET
//! requests for a measured duration. No extra crates. Used by the `http_load` benchmark
//! kind; also tested against a tiny in-process server.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    if spec.concurrency == 0 {
        return Err("http load concurrency must be at least 1".to_owned());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let shared: Arc<Mutex<WorkerAccum>> = Arc::new(Mutex::new(WorkerAccum::default()));
    let start_at = Instant::now() + Duration::from_millis(1);
    let mut handles = Vec::new();
    for _ in 0..spec.concurrency {
        let stop = Arc::clone(&stop);
        let shared = Arc::clone(&shared);
        let spec = spec.clone();
        handles.push(thread::spawn(move || {
            worker(spec, start_at, stop, shared);
        }));
    }
    let measure_start = {
        while Instant::now() < start_at {
            thread::sleep(Duration::from_millis(1));
        }
        Instant::now()
    };
    thread::sleep(spec.duration);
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
    })
}

/// Unmeasured warm-up: the same request pattern, results discarded.
pub fn warmup(spec: &LoadSpec, duration: Duration) -> Result<(), String> {
    let mut warm = spec.clone();
    warm.duration = duration;
    let _ = run_load(&warm)?;
    Ok(())
}

#[derive(Debug, Clone, Default)]
struct WorkerAccum {
    ok: u64,
    failed: u64,
    latencies_ns: Vec<f64>,
}

fn worker(
    spec: LoadSpec,
    start_at: Instant,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<WorkerAccum>>,
) {
    let mut stream = connect(&spec.addr);
    while Instant::now() < start_at {
        thread::sleep(Duration::from_millis(1));
    }
    let mut local = WorkerAccum::default();
    while !stop.load(Ordering::Relaxed) {
        if stream.is_none() {
            stream = connect(&spec.addr);
        }
        let Some(active) = stream.as_mut() else {
            local.failed += 1;
            continue;
        };
        let started = Instant::now();
        match one_request(active, &spec) {
            Ok(()) => {
                let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                local.ok += 1;
                local.latencies_ns.push(nanos as f64);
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
    }
}

fn connect(addr: &SocketAddr) -> Option<TcpStream> {
    let stream =
        TcpStream::connect_timeout(addr, Duration::from_millis(HTTP_READY_TIMEOUT_MS)).ok()?;
    stream.set_nodelay(true).ok()?;
    Some(stream)
}

fn one_request(stream: &mut TcpStream, spec: &LoadSpec) -> Result<(), String> {
    let host = match spec.addr {
        SocketAddr::V4(addr) => format!("{}:{}", addr.ip(), addr.port()),
        SocketAddr::V6(addr) => format!("[{}]:{}", addr.ip(), addr.port()),
    };
    let request = format!(
        "GET {} {HTTP_VERSION}\r\nHost: {host}\r\nConnection: keep-alive\r\n\r\n",
        spec.path
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())?;
    let (status, body) = read_response(stream)?;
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
    Ok(())
}

fn read_response(stream: &mut TcpStream) -> Result<(u16, String), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut chunk).map_err(|err| err.to_string())?;
        if n == 0 {
            return Err("server closed the connection before headers ended".to_owned());
        }
        buffer.extend_from_slice(&chunk[..n]);
        if buffer.len() > MAX_HEADER_BYTES {
            return Err("HTTP headers larger than the limit".to_owned());
        }
        if let Some(pos) = find_subsequence(&buffer, HEADER_END) {
            break pos;
        }
    };
    let header_text = std::str::from_utf8(&buffer[..header_end])
        .map_err(|_| "HTTP headers are not UTF-8".to_owned())?;
    let status = parse_status(header_text)?;
    let content_length = parse_content_length(header_text)?;
    let body_start = header_end + HEADER_END.len();
    if let Some(length) = content_length {
        if length > MAX_BODY_BYTES {
            return Err("HTTP body larger than the limit".to_owned());
        }
        while buffer.len() < body_start + length {
            let n = stream.read(&mut chunk).map_err(|err| err.to_string())?;
            if n == 0 {
                return Err("server closed the connection before the body ended".to_owned());
            }
            buffer.extend_from_slice(&chunk[..n]);
        }
        let body = String::from_utf8_lossy(&buffer[body_start..body_start + length]).into_owned();
        Ok((status, body))
    } else {
        // No Content-Length: use whatever arrived with the headers (typical for a
        // small fixed response that closes, or an empty body).
        let body = String::from_utf8_lossy(&buffer[body_start..]).into_owned();
        Ok((status, body))
    }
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
        assert_eq!(outcome.concurrency, TEST_CONCURRENCY);
        let latency = outcome.latency_ns.expect("latencies");
        assert!(latency.p50 > 0.0);
        assert!(latency.p95 >= latency.p50);
        assert!(latency.p99 >= latency.p95);
        assert!(outcome.rps > 0.0);
    }

    #[test]
    fn free_localhost_port_is_nonzero() {
        assert!(free_localhost_port().unwrap() != 0);
    }
}
