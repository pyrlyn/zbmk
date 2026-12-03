//! The `zbmk` command: argument parsing, terminal output and writing report files. Everything
//! else lives in the library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};

use zbmk::config::{self, SUITE_SCHEMA_PATH};
use zbmk::interactive::{self, IoPrompter};
use zbmk::report::{self, Availability, CaseStatus, REPORT_SCHEMA_PATH, Report};
use zbmk::runner::{self, Event, Options};
use zbmk::units::{bytes, duration, rate};
use zbmk::{html, provenance};

/// Exit code when every case ran but at least one failed verification or timed out.
const EXIT_CASES_FAILED: u8 = 1;
/// Default output directory of `zbmk run`.
const DEFAULT_OUT_DIR: &str = "zbmk-out";

#[derive(Parser)]
#[command(name = "zbmk", version, about = "Benchmark framework for any CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a suite and write the JSON and HTML reports.
    Run(RunArgs),
    /// Validate a suite (.toml or .json) without running it.
    Validate {
        /// Suite file.
        suite: PathBuf,
    },
    /// Build a suite file by answering prompts (stdin). For agents, write the suite as JSON or TOML instead.
    Init {
        /// Path to write. Refuses to overwrite an existing file.
        #[arg(default_value = "suite.toml")]
        path: PathBuf,
    },
    /// Print or write the JSON Schema of suites (default) or reports.
    Schema {
        /// The report schema instead of the suite schema.
        #[arg(long)]
        report: bool,
        /// Write to this file instead of stdout.
        #[arg(long)]
        write: Option<PathBuf>,
    },
}

#[derive(Parser)]
struct RunArgs {
    /// Suite file: .toml (human) or .json (agent).
    suite: PathBuf,
    /// Directory for the reports.
    #[arg(short, long, default_value = DEFAULT_OUT_DIR)]
    out: PathBuf,
    /// Report formats to write.
    #[arg(long, value_enum, value_delimiter = ',', default_values_t = [Format::Json, Format::Html])]
    format: Vec<Format>,
    /// Only this runtime (repeatable).
    #[arg(long = "runtime", value_name = "NAME")]
    runtimes: Vec<String>,
    /// Only this benchmark (repeatable).
    #[arg(long = "bench", value_name = "NAME")]
    benchmarks: Vec<String>,
    /// Use this executable for a runtime: NAME=PATH (repeatable).
    #[arg(long = "bin", value_name = "NAME=PATH", value_parser = parse_binding)]
    binaries: Vec<(String, String)>,
    /// Measured runs for every benchmark, overriding the suite.
    #[arg(long)]
    runs: Option<u32>,
    /// Warm-up runs for every benchmark, overriding the suite.
    #[arg(long)]
    warmups: Option<u32>,
    /// Print only the selected report paths, one per line (for agents).
    #[arg(long)]
    quiet: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Json,
    Html,
}

fn parse_binding(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .map(|(name, path)| (name.to_owned(), path.to_owned()))
        .ok_or_else(|| format!("expected NAME=PATH, got `{text}`"))
}

fn main() -> anyhow::Result<ExitCode> {
    match Cli::parse().command {
        Command::Run(args) => run(args),
        Command::Validate { suite } => {
            let loaded = config::load(&suite)?;
            println!(
                "{}: valid suite `{}` with {} benchmarks",
                suite.display(),
                loaded.suite.name,
                loaded.suite.benchmarks.len()
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Init { path } => {
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            let mut prompter = IoPrompter::new(stdin.lock(), stdout.lock());
            let suite = interactive::collect_suite(&mut prompter).map_err(anyhow::Error::msg)?;
            interactive::write_suite(&suite, &path).map_err(anyhow::Error::msg)?;
            println!("wrote {}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Command::Schema { report, write } => {
            let value = if report {
                report::report_schema()?
            } else {
                config::suite_schema()?
            };
            let text = config::schema_text(&value)?;
            match write {
                Some(path) => {
                    std::fs::write(&path, text)
                        .with_context(|| format!("cannot write {}", path.display()))?;
                    let default = if report {
                        REPORT_SCHEMA_PATH
                    } else {
                        SUITE_SCHEMA_PATH
                    };
                    eprintln!("wrote {} (committed copy: {default})", path.display());
                }
                None => print!("{text}"),
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn run(args: RunArgs) -> anyhow::Result<ExitCode> {
    if args.format.is_empty() {
        bail!("--format needs at least one of json, html");
    }
    let loaded = config::load(&args.suite)?;
    let options = Options {
        runtimes: args.runtimes,
        benchmarks: args.benchmarks,
        binaries: args.binaries.into_iter().collect::<BTreeMap<_, _>>(),
        runs: args.runs,
        warmups: args.warmups,
    };
    let quiet = args.quiet;
    let report = runner::run_suite(&loaded, &options, &mut |event| {
        if !quiet {
            print_event(&event);
        }
    })?;

    std::fs::create_dir_all(&args.out)
        .with_context(|| format!("cannot create {}", args.out.display()))?;
    let stem = format!(
        "{}-{}",
        sanitize(&report.suite.name),
        provenance::unix_ms_now()
    );
    let mut written = Vec::new();
    if args.format.contains(&Format::Json) {
        written.push(write(&args.out, &stem, "json", &report.to_json()?)?);
    }
    if args.format.contains(&Format::Html) {
        written.push(write(&args.out, &stem, "html", &html::render(&report))?);
    }
    if quiet {
        for path in &written {
            println!("{}", path.display());
        }
    } else {
        print_summary(&report);
        for path in &written {
            println!("report: {}", path.display());
        }
    }
    Ok(if report.totals.failed > 0 {
        ExitCode::from(EXIT_CASES_FAILED)
    } else {
        ExitCode::SUCCESS
    })
}

fn write(dir: &Path, stem: &str, extension: &str, text: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join(format!("{stem}.{extension}"));
    std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(path)
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn print_event(event: &Event<'_>) {
    match event {
        Event::RuntimeNotRun { info } => println!(
            "{:<5} {}: {}",
            match info.status {
                Availability::Pending => "pend",
                Availability::Unavailable => "unav",
                Availability::Ok => "skip",
            },
            info.name,
            info.note.as_deref().unwrap_or_default()
        ),
        Event::RuntimeReady { info } => println!(
            "use   {}: {} ({})",
            info.name,
            info.path.as_deref().unwrap_or_default(),
            info.version.as_deref().unwrap_or("version unknown")
        ),
        Event::CaseStarted { benchmark, runtime } => println!("run   {benchmark} on {runtime}"),
        Event::CaseFinished { case } => {
            if case.status != CaseStatus::Ok {
                println!(
                    "      {:?}: {}",
                    case.status,
                    case.note.as_deref().unwrap_or_default()
                );
            }
        }
    }
}

fn print_summary(report: &Report) {
    println!();
    println!(
        "{:<16} {:<10} {:>7} {:>12} {:>12} {:>12} {:>12} {:>10} {:>12} {:>12}",
        "benchmark",
        "runtime",
        "status",
        "mean",
        "p50",
        "p99",
        "throughput",
        "peak rss",
        "cold start",
        "cold TTFB"
    );
    for case in &report.cases {
        let status = match case.status {
            CaseStatus::Ok => "ok",
            CaseStatus::Failed => "FAILED",
            CaseStatus::Pending => "pending",
            CaseStatus::Unavailable => "unavail",
        };
        let cold = case
            .cold_start
            .map_or_else(|| "-".to_owned(), |run| duration(run.wall_ns as f64));
        let cold_ttfb = case
            .cold_start
            .and_then(|run| run.ttfb_ns)
            .map_or_else(|| "-".to_owned(), |ns| duration(ns as f64));
        match &case.metrics {
            Some(m) => {
                let ttfb = m
                    .ttfb_ns
                    .map(|summary| duration(summary.p50))
                    .unwrap_or_else(|| "-".to_owned());
                println!(
                    "{:<16} {:<10} {:>7} {:>12} {:>12} {:>12} {:>12} {:>10} {:>12} {:>12}  TTFB p50 {}",
                    case.benchmark,
                    case.runtime,
                    status,
                    duration(m.wall_ns.mean),
                    duration(m.wall_ns.p50),
                    duration(m.wall_ns.p99),
                    rate(m.throughput_per_s),
                    bytes(m.peak_rss_bytes.max),
                    cold,
                    cold_ttfb,
                    ttfb
                );
            }
            None if case.load.is_some() => {
                println!(
                    "{:<16} {:<10} {:>7} (see load table)",
                    case.benchmark, case.runtime, status
                );
            }
            None if case.n2n.is_some() => {
                println!(
                    "{:<16} {:<10} {:>7} (see n2n table)",
                    case.benchmark, case.runtime, status
                );
            }
            None => println!(
                "{:<16} {:<10} {:>7} {}",
                case.benchmark,
                case.runtime,
                status,
                case.note.as_deref().unwrap_or_default()
            ),
        }
    }
    print_load_summary(report);
    print_n2n_summary(report);
    println!(
        "\n{} ok, {} failed, {} pending, {} unavailable",
        report.totals.ok, report.totals.failed, report.totals.pending, report.totals.unavailable
    );
}

fn print_n2n_summary(report: &Report) {
    if !report.cases.iter().any(|case| case.n2n.is_some()) {
        return;
    }
    println!();
    println!(
        "{:<16} {:<16} {:>8} {:>8} {:>10} {:>10} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12} {:>12}",
        "benchmark",
        "runtime",
        "transp",
        "c",
        "ok",
        "mismatch",
        "timeout",
        "failed",
        "correct",
        "ex p50",
        "ex p95",
        "ex p99",
        "ex max"
    );
    for case in &report.cases {
        let Some(n2n) = &case.n2n else {
            continue;
        };
        let summary = n2n.exchange_ns;
        println!(
            "{:<16} {:<16} {:>8} {:>8} {:>10} {:>10} {:>10} {:>10} {:>12.3} {:>12} {:>12} {:>12} {:>12}",
            case.benchmark,
            case.runtime,
            n2n.transport,
            n2n.concurrency,
            n2n.ok,
            n2n.mismatch,
            n2n.timeout,
            n2n.failed,
            n2n.correctness_ratio,
            summary
                .map(|s| duration(s.p50))
                .unwrap_or_else(|| "-".into()),
            summary
                .map(|s| duration(s.p95))
                .unwrap_or_else(|| "-".into()),
            summary
                .map(|s| duration(s.p99))
                .unwrap_or_else(|| "-".into()),
            summary
                .map(|s| duration(s.max))
                .unwrap_or_else(|| "-".into()),
        );
    }
}

fn print_load_summary(report: &Report) {
    if !report.cases.iter().any(|case| case.load.is_some()) {
        return;
    }
    println!();
    println!(
        "{:<16} {:<16} {:>5} {:>10} {:>12} {:>12} {:>12} {:>12} {:>12} {:>12} {:>10}",
        "benchmark",
        "runtime",
        "c",
        "rps",
        "dur p50",
        "dur p95",
        "dur p99",
        "dur max",
        "TTFB p50",
        "TTFB p99",
        "peak rss"
    );
    for case in &report.cases {
        let Some(load) = &case.load else {
            continue;
        };
        for (index, level) in load.levels.iter().enumerate() {
            let dur = level.request_duration_or_latency();
            let ttfb = level.ttfb_ns;
            let cold = if index == 0 {
                load.cold_ttfb_ns
                    .map(|ns| format!("  cold TTFB {}", duration(ns as f64)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            println!(
                "{:<16} {:<16} {:>5} {:>10.0} {:>12} {:>12} {:>12} {:>12} {:>12} {:>12} {:>10}{}",
                case.benchmark,
                case.runtime,
                level.concurrency,
                level.rps,
                dur.map(|s| duration(s.p50)).unwrap_or_else(|| "-".into()),
                dur.map(|s| duration(s.p95)).unwrap_or_else(|| "-".into()),
                dur.map(|s| duration(s.p99)).unwrap_or_else(|| "-".into()),
                dur.map(|s| duration(s.max)).unwrap_or_else(|| "-".into()),
                ttfb.map(|s| duration(s.p50)).unwrap_or_else(|| "-".into()),
                ttfb.map(|s| duration(s.p99)).unwrap_or_else(|| "-".into()),
                bytes(level.peak_rss_bytes as f64),
                cold
            );
        }
    }
}
