//! Tiny line-oriented echo node for zbmk `n2n` tests. No extra crates.
//!
//! Transports: `--stdio`, `--listen HOST:PORT`, or `--connect HOST:PORT`.
//! Optional: `--delay-ms N` before each reply, `--start-delay-ms N` once at the start,
//! `--ignore TEXT` (never answer that line), `--crash-after N`, `--mismatch`, `--verbose`.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process;
use std::thread;
use std::time::Duration;

struct Options {
    listen: Option<String>,
    connect: Option<String>,
    stdio: bool,
    delay: Duration,
    start_delay: Duration,
    ignore: Option<String>,
    crash_after: Option<u64>,
    mismatch: bool,
    verbose: bool,
}

fn parse_args() -> Options {
    let mut opts = Options {
        listen: None,
        connect: None,
        stdio: false,
        delay: Duration::from_millis(0),
        start_delay: Duration::from_millis(0),
        ignore: None,
        crash_after: None,
        mismatch: false,
        verbose: false,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stdio" => opts.stdio = true,
            "--verbose" => opts.verbose = true,
            "--mismatch" => opts.mismatch = true,
            "--listen" => {
                opts.listen = Some(args.next().expect("--listen needs HOST:PORT"));
            }
            "--connect" => {
                opts.connect = Some(args.next().expect("--connect needs HOST:PORT"));
            }
            "--delay-ms" => {
                let ms: u64 = args
                    .next()
                    .expect("--delay-ms needs a number")
                    .parse()
                    .expect("delay-ms");
                opts.delay = Duration::from_millis(ms);
            }
            "--start-delay-ms" => {
                let ms: u64 = args
                    .next()
                    .expect("--start-delay-ms needs a number")
                    .parse()
                    .expect("start-delay-ms");
                opts.start_delay = Duration::from_millis(ms);
            }
            "--ignore" => {
                opts.ignore = Some(args.next().expect("--ignore needs a line"));
            }
            "--crash-after" => {
                opts.crash_after = Some(
                    args.next()
                        .expect("--crash-after needs a number")
                        .parse()
                        .expect("crash-after"),
                );
            }
            other => panic!("unknown echo_node argument: {other}"),
        }
    }
    opts
}

fn main() {
    let opts = parse_args();
    thread::sleep(opts.start_delay);
    if opts.verbose {
        const LOG_BYTES: usize = 2 * 1024 * 1024;
        std::io::stderr().write_all(&vec![b'x'; LOG_BYTES]).unwrap();
    }
    if opts.stdio {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        serve(BufReader::new(stdin.lock()), stdout.lock(), &opts, &mut 0);
        return;
    }
    if let Some(addr) = opts.listen.clone() {
        let listener = TcpListener::bind(&addr).expect("bind");
        // Print a ready line so a caller can wait; tests also probe the port.
        eprintln!("listening on {addr}");
        let _ = std::io::stderr().flush();
        for incoming in listener.incoming() {
            let stream = incoming.expect("accept");
            let mut seen = 0;
            let reader = BufReader::new(stream.try_clone().expect("clone"));
            serve(reader, stream, &opts, &mut seen);
        }
        return;
    }
    if let Some(addr) = opts.connect.clone() {
        let stream = TcpStream::connect(&addr).expect("connect");
        let mut seen = 0;
        let reader = BufReader::new(stream.try_clone().expect("clone"));
        serve(reader, stream, &opts, &mut seen);
        return;
    }
    panic!("echo_node needs --stdio, --listen, or --connect");
}

fn serve<R: BufRead, W: Write>(mut reader: R, mut writer: W, opts: &Options, seen: &mut u64) {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(_) => return,
        }
        *seen += 1;
        if let Some(limit) = opts.crash_after
            && *seen > limit
        {
            process::exit(2);
        }
        if opts.ignore.as_deref() == Some(line.trim_end()) {
            continue;
        }
        if !opts.delay.is_zero() {
            thread::sleep(opts.delay);
        }
        let reply = if opts.mismatch {
            "NOPE\n".to_owned()
        } else {
            line.clone()
        };
        if writer.write_all(reply.as_bytes()).is_err() {
            return;
        }
        if writer.flush().is_err() {
            return;
        }
    }
}
