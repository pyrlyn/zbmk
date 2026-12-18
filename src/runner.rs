//! Runs a loaded suite: resolves each runtime (skipping missing ones with a note), runs every
//! benchmark on every runtime as cold start, warm-ups and measured runs, verifies every run,
//! and assembles the [`Report`]. It prints nothing; progress goes to a callback.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::adapter::{self, Invocation, Runtime};
use crate::config::{
    Benchmark, BenchmarkKind, DeclaredStatus, LoadedSuite, MissingStatus, PositiveU32,
    PrecompileConfig, RunSettings, RuntimeConfig, RuntimeKind,
};
use crate::error::{Error, Result};
use crate::load::{
    self, HTTP_BIND_HOST, HTTP_READY_POLL_MS, HTTP_READY_TIMEOUT_MS, HTTP_SERVER_TIMEOUT_MS,
    LOAD_WARMUP_MS, LoadSpec,
};
use crate::measure::{self, Limits, Measurement, RunningChild};
use crate::provenance;
use crate::report::{
    Availability, CaseResult, CaseStatus, LoadLevel, LoadResult, Metrics, Report, RssSampled,
    RunRecord, RuntimeInfo, SuiteInfo, ToolInfo, Totals,
};
use crate::stats::summarize;
use crate::verify;

const PERCENT: f64 = 100.0;
const NANOS_PER_SEC: f64 = 1e9;
/// Timeout of one ahead-of-time compile, in milliseconds.
const PRECOMPILE_TIMEOUT_MS: u64 = 60_000;
/// Directory, next to the suite, that holds compiled artifacts (`.cwasm` and similar).
const PRECOMPILE_DIR: &str = ".zbmk-precompile";
/// Timeout of a Wasmtime target probe, in milliseconds.
const TARGET_PROBE_TIMEOUT_MS: u64 = 10_000;
/// Hex characters of the compilation cache key used in an artifact name.
const PRECOMPILE_HASH_CHARS: usize = 16;
const HTTP_REASON_NEEDS_WASI: &str = "needs WASI (step 5)";
const HTTP_REASON_GUEST_MISSING: &str = "HTTP guest is not built: rustup target wasm32-wasip2 and cargo-component are not installed (see docs/HTTP_LOAD.md)";

/// Command-line overrides of a suite.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Only these runtime names; empty means all.
    pub runtimes: Vec<String>,
    /// Only these benchmark names; empty means all.
    pub benchmarks: Vec<String>,
    /// Runtime name to executable, replacing the suite's `binary`.
    pub binaries: BTreeMap<String, String>,
    /// Replaces every benchmark's `runs`.
    pub runs: Option<u32>,
    /// Replaces every benchmark's `warmups`.
    pub warmups: Option<u32>,
}

/// Progress reported while a suite runs.
#[derive(Debug)]
pub enum Event<'a> {
    RuntimeReady {
        info: &'a RuntimeInfo,
    },
    RuntimeNotRun {
        info: &'a RuntimeInfo,
    },
    CaseStarted {
        benchmark: &'a str,
        runtime: &'a str,
    },
    CaseFinished {
        case: &'a CaseResult,
    },
}

struct ResolvedRuntime {
    adapter: Box<dyn Runtime>,
    info: RuntimeInfo,
    path: Option<PathBuf>,
    config: RuntimeConfig,
}

/// Runs the suite and returns the report. Errors only on bad options; failing runs are
/// recorded as failed cases.
pub fn run_suite(
    loaded: &LoadedSuite,
    options: &Options,
    on_event: &mut dyn FnMut(Event<'_>),
) -> Result<Report> {
    let started_unix_ms = provenance::unix_ms_now();
    let suite = &loaded.suite;
    let configs = loaded.runtimes();
    check_names(loaded, options, &configs)?;
    let runs_override = match options.runs {
        Some(value) => Some(PositiveU32::try_from(value).map_err(|err| Error::Invalid {
            path: loaded.path.clone(),
            errors: vec![format!("--runs: {err}")],
        })?),
        None => None,
    };

    let mut runtimes = Vec::new();
    for mut config in configs {
        if !options.runtimes.is_empty() && !options.runtimes.contains(&config.name) {
            continue;
        }
        if let Some(binary) = options.binaries.get(&config.name) {
            config.binary = Some(from_working_dir(binary));
        }
        let adapter = adapter::build(&config, &loaded.base_dir);
        let size_path = config.size_path.as_deref().map(|path| loaded.resolve(path));
        let resolved = resolve_runtime(&config, adapter, size_path.as_deref(), &loaded.base_dir);
        match resolved.info.status {
            Availability::Ok => on_event(Event::RuntimeReady {
                info: &resolved.info,
            }),
            Availability::Pending | Availability::Unavailable => on_event(Event::RuntimeNotRun {
                info: &resolved.info,
            }),
        }
        runtimes.push(resolved);
    }

    let mut module_hashes: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut cases = Vec::new();
    for bench in &suite.benchmarks {
        if !options.benchmarks.is_empty() && !options.benchmarks.contains(&bench.name) {
            continue;
        }
        let mut settings = bench.settings(suite.defaults);
        settings.runs = runs_override.unwrap_or(settings.runs);
        settings.warmups = options.warmups.unwrap_or(settings.warmups);
        let module = bench.module.as_deref().map(|path| loaded.resolve(path));
        let module_sha256 = module.as_ref().and_then(|path| {
            module_hashes
                .entry(path.clone())
                .or_insert_with(|| provenance::sha256_file(path).ok())
                .clone()
        });
        for runtime in &runtimes {
            if !bench.runtimes.is_empty() && !bench.runtimes.contains(&runtime.info.name) {
                continue;
            }
            on_event(Event::CaseStarted {
                benchmark: &bench.name,
                runtime: &runtime.info.name,
            });
            let case = run_case(
                bench,
                runtime,
                module.as_deref(),
                module_sha256.clone(),
                settings,
                &loaded.base_dir,
            );
            on_event(Event::CaseFinished { case: &case });
            cases.push(case);
        }
    }

    let totals = cases.iter().fold(Totals::default(), |mut totals, case| {
        match case.status {
            CaseStatus::Ok => totals.ok += 1,
            CaseStatus::Failed => totals.failed += 1,
            CaseStatus::Pending => totals.pending += 1,
            CaseStatus::Unavailable => totals.unavailable += 1,
        }
        totals
    });
    let tools = suite
        .tools
        .iter()
        .map(|tool| ToolInfo {
            name: tool.name.clone(),
            command: tool.command.clone(),
            version: tool.command.split_first().and_then(|(program, args)| {
                let resolved = if adapter::is_relative_path_spec(program) {
                    loaded.resolve(program).display().to_string()
                } else {
                    program.clone()
                };
                adapter::find_executable(&resolved)
                    .and_then(|path| provenance::probe_version(&path, args))
            }),
        })
        .collect();
    let env = suite
        .record_env
        .iter()
        .map(|name| (name.clone(), std::env::var(name).ok()))
        .collect();

    Ok(Report {
        format_version: crate::report::REPORT_FORMAT_VERSION,
        suite: SuiteInfo {
            name: suite.name.clone(),
            description: suite.description.clone(),
            profile: suite.profile,
            path: loaded.path.display().to_string(),
            sha256: loaded.sha256.clone(),
        },
        started_unix_ms,
        finished_unix_ms: provenance::unix_ms_now(),
        zbmk: provenance::build_info(),
        host: provenance::host_info(),
        env,
        tools,
        runtimes: runtimes.into_iter().map(|runtime| runtime.info).collect(),
        cases,
        totals,
    })
}

/// A `--bin` executable is typed on the command line, so a relative path names a file under
/// the working directory. It is made absolute here because paths in the runtime config are
/// resolved against the suite directory.
fn from_working_dir(spec: &str) -> String {
    if !adapter::is_relative_path_spec(spec) {
        return spec.to_owned();
    }
    std::path::absolute(spec).map_or_else(|_| spec.to_owned(), |path| path.display().to_string())
}

fn check_names(
    loaded: &LoadedSuite,
    options: &Options,
    configs: &[crate::config::RuntimeConfig],
) -> Result<()> {
    let invalid = |message: String| Error::Invalid {
        path: loaded.path.clone(),
        errors: vec![message],
    };
    for name in options.runtimes.iter().chain(options.binaries.keys()) {
        if !configs.iter().any(|config| &config.name == name) {
            return Err(invalid(format!("no runtime named `{name}` in the suite")));
        }
    }
    for name in &options.benchmarks {
        if !loaded
            .suite
            .benchmarks
            .iter()
            .any(|bench| &bench.name == name)
        {
            return Err(invalid(format!("no benchmark named `{name}` in the suite")));
        }
    }
    Ok(())
}

fn resolve_runtime(
    config: &RuntimeConfig,
    adapter: Box<dyn Runtime>,
    size_path: Option<&Path>,
    cwd: &Path,
) -> ResolvedRuntime {
    let mut info = RuntimeInfo {
        name: adapter.name().to_owned(),
        kind: adapter.kind(),
        program: adapter.program().to_owned(),
        path: None,
        status: Availability::Unavailable,
        group: config.group,
        note: config.reason.clone(),
        version: None,
        binary_sha256: None,
        binary_size_bytes: None,
    };

    match config.status {
        DeclaredStatus::Pending => {
            info.status = Availability::Pending;
            if info.note.is_none() {
                info.note = Some(format!(
                    "pending: runtime `{}` is not implemented yet",
                    info.name
                ));
            }
            return ResolvedRuntime {
                adapter,
                info,
                path: None,
                config: config.clone(),
            };
        }
        DeclaredStatus::Unavailable => {
            info.status = Availability::Unavailable;
            if info.note.is_none() {
                info.note = Some(format!(
                    "unavailable: runtime `{}` cannot be used",
                    info.name
                ));
            }
            return ResolvedRuntime {
                adapter,
                info,
                path: None,
                config: config.clone(),
            };
        }
        DeclaredStatus::Auto => {}
    }

    let path = adapter::find_executable(adapter.program());
    info.path = path.as_ref().map(|found| found.display().to_string());
    let Some(found) = path.clone() else {
        info.status = match config.on_missing {
            MissingStatus::Pending => Availability::Pending,
            MissingStatus::Unavailable => Availability::Unavailable,
        };
        let missing = format!(
            "`{}` not found (not on PATH or not executable)",
            adapter.program()
        );
        info.note = Some(match &config.reason {
            Some(reason) => format!("{reason} ({missing})"),
            None => missing,
        });
        return ResolvedRuntime {
            adapter,
            info,
            path,
            config: config.clone(),
        };
    };

    if let Some(target) = &config.require_target
        && let Err(reason) = probe_target(&found, target, cwd)
    {
        info.status = Availability::Unavailable;
        info.note = Some(reason);
        return ResolvedRuntime {
            adapter,
            info,
            path,
            config: config.clone(),
        };
    }

    info.status = Availability::Ok;
    let version_args = adapter.version_args();
    if !version_args.is_empty() {
        info.version = provenance::probe_version(&found, &version_args);
    }
    let real = std::fs::canonicalize(&found).unwrap_or_else(|_| found.clone());
    let sized = size_path.map_or_else(|| real.clone(), Path::to_path_buf);
    info.binary_sha256 = provenance::sha256_file(&real).ok();
    info.binary_size_bytes = std::fs::metadata(&sized).ok().map(|meta| meta.len());
    if size_path.is_none() && provenance::is_script(&real) {
        let shim = "the executable is a script (a version-manager shim?); its size is not the \
             runtime's: set `size_path` or `binary` to the real file";
        info.note = Some(match info.note {
            Some(reason) => format!("{reason}; {shim}"),
            None => shim.to_owned(),
        });
    }
    ResolvedRuntime {
        adapter,
        info,
        path,
        config: config.clone(),
    }
}

fn probe_target(program: &Path, target: &str, cwd: &Path) -> std::result::Result<(), String> {
    let limits = Limits {
        timeout: Duration::from_millis(TARGET_PROBE_TIMEOUT_MS),
        sample_interval: Duration::from_millis(50),
    };
    let args = vec!["run".to_owned(), "--target".to_owned(), target.to_owned()];
    let run = measure::run(program, &args, cwd, limits).map_err(|err| err.to_string())?;
    let text = format!("{}\n{}", run.stdout, run.stderr).to_ascii_lowercase();
    if text.contains("unknown target")
        || text.contains("invalid target")
        || text.contains("unrecognized target")
        || text.contains("unknown option")
        || text.contains("unsupported target")
    {
        return Err(format!(
            "installed runtime does not support --target {target}: {}",
            run.stderr.trim()
        ));
    }
    Ok(())
}

fn run_case(
    bench: &Benchmark,
    runtime: &ResolvedRuntime,
    module: Option<&Path>,
    module_sha256: Option<String>,
    settings: RunSettings,
    cwd: &Path,
) -> CaseResult {
    let mut case = CaseResult {
        benchmark: bench.name.clone(),
        runtime: runtime.info.name.clone(),
        kind: bench.kind,
        status: CaseStatus::Unavailable,
        note: None,
        command: Vec::new(),
        module: module.map(|path| path.display().to_string()),
        module_sha256,
        settings,
        cold_start: None,
        metrics: None,
        runs: Vec::new(),
        load: None,
        n2n: None,
    };
    match runtime.info.status {
        Availability::Pending => {
            case.status = CaseStatus::Pending;
            case.note = runtime.info.note.clone();
            return case;
        }
        Availability::Unavailable => {
            case.status = CaseStatus::Unavailable;
            case.note = runtime.info.note.clone();
            return case;
        }
        Availability::Ok => {}
    }
    if bench.kind == BenchmarkKind::HttpLoad {
        return run_http_case(bench, runtime, module, case, cwd);
    }
    if bench.kind == BenchmarkKind::N2n {
        return run_n2n_case(bench, case, cwd);
    }
    let Some(program) = runtime.path.as_ref() else {
        case.note = runtime.info.note.clone();
        return case;
    };
    case.status = CaseStatus::Failed;
    if let Some(module_path) = module
        && !module_path.is_file()
    {
        case.note = Some(format!("module {} not found", module_path.display()));
        return case;
    }
    let compiled = match maybe_precompile(runtime, module, cwd, settings) {
        Ok(path) => path,
        Err(reason) => {
            case.note = Some(reason);
            return case;
        }
    };
    let invoke_module = compiled.as_deref().or(module);
    let args = match runtime.adapter.command_line(&Invocation {
        module: invoke_module,
        export: bench.export.as_deref(),
        args: &bench.args,
    }) {
        Ok(args) => args,
        Err(reason) => {
            case.note = Some(reason);
            case.status = CaseStatus::Unavailable;
            return case;
        }
    };
    case.command = std::iter::once(program.display().to_string())
        .chain(args.iter().cloned())
        .collect();

    let limits = Limits {
        timeout: Duration::from_millis(settings.timeout_ms.get()),
        sample_interval: Duration::from_millis(settings.sample_interval_ms.get()),
    };
    let once = || -> std::result::Result<Measurement, String> {
        let run = measure::run(program, &args, cwd, limits).map_err(|err| err.to_string())?;
        verify::check(&bench.expect, &run)?;
        Ok(run)
    };

    match once() {
        Ok(cold) => case.cold_start = Some(record(&cold)),
        Err(reason) => {
            case.note = Some(format!("cold start: {reason}"));
            return case;
        }
    }
    for index in 0..settings.warmups {
        if let Err(reason) = once() {
            case.note = Some(format!("warm-up {}: {reason}", index + 1));
            return case;
        }
    }
    let mut runs = Vec::new();
    for index in 0..settings.runs.get() {
        match once() {
            Ok(run) => {
                case.runs.push(record(&run));
                runs.push(run);
            }
            Err(reason) => {
                case.note = Some(format!("run {}: {reason}", index + 1));
                return case;
            }
        }
    }
    case.metrics = metrics(&runs, bench.ops_per_run.map(|ops| ops.get()));
    case.status = if case.metrics.is_some() {
        CaseStatus::Ok
    } else {
        CaseStatus::Failed
    };
    case
}

fn run_n2n_case(bench: &Benchmark, mut case: CaseResult, cwd: &Path) -> CaseResult {
    let Some(settings) = bench.n2n.clone() else {
        case.status = CaseStatus::Failed;
        case.note = Some("n2n needs an `n2n` table".to_owned());
        return case;
    };
    case.command = settings.command.clone();
    match crate::n2n::run(&settings, cwd) {
        Ok(result) => {
            let failed_exchanges = result.mismatch + result.timeout + result.failed;
            case.n2n = Some(result);
            if failed_exchanges == 0 {
                case.status = CaseStatus::Ok;
            } else {
                case.status = CaseStatus::Failed;
                case.note = Some("one or more n2n exchanges did not match".to_owned());
            }
        }
        Err(reason) => {
            case.status = CaseStatus::Failed;
            case.note = Some(reason);
        }
    }
    case
}

fn record(run: &Measurement) -> RunRecord {
    RunRecord {
        wall_ns: run.wall_ns,
        user_cpu_ns: run.user_cpu_ns,
        sys_cpu_ns: run.sys_cpu_ns,
        cpu_percent: run.cores_used() * PERCENT,
        peak_rss_bytes: run.peak_rss_bytes,
        rss_samples: run.rss_samples.len(),
        exit_code: run.exit_code,
        signal: run.signal,
        ttfb_ns: run.ttfb_ns,
    }
}

fn maybe_precompile(
    runtime: &ResolvedRuntime,
    module: Option<&Path>,
    cwd: &Path,
    settings: RunSettings,
) -> std::result::Result<Option<PathBuf>, String> {
    let Some(precompile) = &runtime.config.precompile else {
        return Ok(None);
    };
    let Some(module) = module else {
        return Err("precompile is set but the benchmark has no module".to_owned());
    };
    let Some(program) = runtime.path.as_ref() else {
        return Err("cannot precompile: runtime binary not found".to_owned());
    };
    precompile_module(
        program,
        runtime.info.binary_sha256.as_deref(),
        precompile,
        module,
        cwd,
        settings,
    )
}

fn precompile_module(
    program: &Path,
    binary_sha256: Option<&str>,
    precompile: &PrecompileConfig,
    module: &Path,
    cwd: &Path,
    settings: RunSettings,
) -> std::result::Result<Option<PathBuf>, String> {
    let module_sha256 = provenance::sha256_file(module).map_err(|err| err.to_string())?;
    let binary_sha256 = binary_sha256.ok_or("cannot identify the precompiler binary")?;
    let key = serde_json::to_vec(&(module_sha256, program, binary_sha256, precompile))
        .map_err(|err| err.to_string())?;
    let digest = crate::config::hex_digest(&key);
    let short = &digest[..PRECOMPILE_HASH_CHARS.min(digest.len())];
    let stem = module
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("module path {} has no file name", module.display()))?;
    let cache_dir = cwd.join(PRECOMPILE_DIR);
    std::fs::create_dir_all(&cache_dir)
        .map_err(|err| format!("cannot create {}: {err}", cache_dir.display()))?;
    let output = cache_dir.join(format!("{stem}-{short}{}", precompile.output_ext));
    if output.is_file() {
        return Ok(Some(output));
    }
    // Publish only complete artifacts. Parallel callers must not share a staging file.
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let staging = cache_dir.join(format!(
        ".{stem}-{short}-{}-{}-{}{}",
        std::process::id(),
        provenance::unix_ms_now(),
        NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        precompile.output_ext,
    ));
    let args = adapter::expand_template(
        &precompile.args,
        &module.display().to_string(),
        &staging.display().to_string(),
        "",
    );
    let limits = Limits {
        timeout: Duration::from_millis(PRECOMPILE_TIMEOUT_MS.max(settings.timeout_ms.get())),
        sample_interval: Duration::from_millis(settings.sample_interval_ms.get()),
    };
    let result = measure::run(program, &args, cwd, limits);
    if !matches!(&result, Ok(run) if !run.timed_out && run.exit_code == Some(0)) {
        let _ = std::fs::remove_file(&staging);
    }
    let run = result.map_err(|err| err.to_string())?;
    if run.timed_out {
        return Err(format!(
            "precompile timed out: {} {}",
            program.display(),
            args.join(" ")
        ));
    }
    if run.exit_code != Some(0) {
        return Err(format!(
            "precompile failed (exit {:?}): {}",
            run.exit_code,
            run.stderr.trim()
        ));
    }
    if !staging.is_file() {
        return Err(format!("precompile did not write {}", staging.display()));
    }
    if let Err(err) = std::fs::rename(&staging, &output) {
        let _ = std::fs::remove_file(&staging);
        if !output.is_file() {
            return Err(format!("cannot publish {}: {err}", output.display()));
        }
    }
    Ok(Some(output))
}

fn run_http_case(
    bench: &Benchmark,
    runtime: &ResolvedRuntime,
    module: Option<&Path>,
    mut case: CaseResult,
    cwd: &Path,
) -> CaseResult {
    case.status = CaseStatus::Unavailable;
    if runtime.info.kind == RuntimeKind::Kwa {
        case.note = Some(HTTP_REASON_NEEDS_WASI.to_owned());
        return case;
    }
    let Some(module_path) = module else {
        case.note = Some("http_load needs a module".to_owned());
        return case;
    };
    if !module_path.is_file() {
        case.note = Some(HTTP_REASON_GUEST_MISSING.to_owned());
        return case;
    }
    let Some(program) = runtime.path.as_ref() else {
        case.note = runtime.info.note.clone();
        return case;
    };
    let settings = case.settings;
    let compiled = match maybe_precompile(runtime, Some(module_path), cwd, settings) {
        Ok(path) => path,
        Err(reason) => {
            case.status = CaseStatus::Failed;
            case.note = Some(reason);
            return case;
        }
    };
    let served = compiled.as_deref().unwrap_or(module_path);
    let port = match load::free_localhost_port() {
        Ok(port) => port,
        Err(reason) => {
            case.status = CaseStatus::Failed;
            case.note = Some(reason);
            return case;
        }
    };
    let addr = format!("{HTTP_BIND_HOST}:{port}");
    let args = match adapter::serve_command_line(&runtime.config, served, &addr) {
        Ok(args) => args,
        Err(reason) => {
            case.note = Some(reason);
            return case;
        }
    };
    case.command = std::iter::once(program.display().to_string())
        .chain(args.iter().cloned())
        .collect();
    let child = match RunningChild::spawn(
        program,
        &args,
        cwd,
        Duration::from_millis(settings.sample_interval_ms.get()),
        Duration::from_millis(HTTP_SERVER_TIMEOUT_MS),
    ) {
        Ok(child) => child,
        Err(err) => {
            case.status = CaseStatus::Failed;
            case.note = Some(err.to_string());
            return case;
        }
    };
    let socket = load::server_addr(port);
    if let Err(reason) = load::wait_until_open(
        socket,
        Duration::from_millis(HTTP_READY_TIMEOUT_MS),
        Duration::from_millis(HTTP_READY_POLL_MS),
    ) {
        let stopped = child.stop();
        case.status = CaseStatus::Failed;
        let stderr = stopped.ok().map(|s| s.stderr).unwrap_or_default();
        case.note = Some(format!("{reason}: {stderr}"));
        return case;
    }

    let load_settings = bench.load.clone().unwrap_or_default();
    let path = if load_settings.path.is_empty() {
        load::LOAD_PATH.to_owned()
    } else {
        load_settings.path.clone()
    };
    let url = format!("http://{addr}{path}");
    let cold_spec = LoadSpec {
        addr: socket,
        path: path.clone(),
        concurrency: 1,
        duration: Duration::from_millis(load_settings.duration_ms),
        expected_status: load_settings.expected_status,
        expected_body: load_settings.expected_body.clone(),
    };
    let cold_ttfb_ns = match load::cold_ttfb(&cold_spec) {
        Ok(ns) => Some(ns),
        Err(reason) => {
            let _ = child.stop();
            case.status = CaseStatus::Failed;
            case.note = Some(format!("cold TTFB request: {reason}"));
            return case;
        }
    };
    let mut levels = Vec::new();
    let warmup = Duration::from_millis(LOAD_WARMUP_MS);
    for &concurrency in load_settings.levels() {
        let spec = LoadSpec {
            addr: socket,
            path: path.clone(),
            concurrency,
            duration: Duration::from_millis(load_settings.duration_ms),
            expected_status: load_settings.expected_status,
            expected_body: load_settings.expected_body.clone(),
        };
        if let Err(reason) = load::warmup(&spec, warmup) {
            let _ = child.stop();
            case.status = CaseStatus::Failed;
            case.note = Some(format!(
                "load warm-up (concurrency {concurrency}): {reason}"
            ));
            return case;
        }
        let start_index = child.peak_sampled_rss_since(0).0;
        match load::run_load(&spec) {
            Ok(outcome) => {
                let (_, window_peak) = child.peak_sampled_rss_since(start_index);
                levels.push(LoadLevel {
                    concurrency,
                    duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
                    requests: outcome.requests,
                    ok: outcome.ok,
                    failed: outcome.failed,
                    rps: outcome.rps,
                    latency_ns: outcome.latency_ns,
                    request_duration_ns: outcome.latency_ns,
                    ttfb_ns: outcome.ttfb_ns,
                    peak_rss_bytes: if window_peak > 0 {
                        window_peak
                    } else {
                        child.peak_sampled_rss()
                    },
                });
            }
            Err(reason) => {
                let _ = child.stop();
                case.status = CaseStatus::Failed;
                case.note = Some(format!("load (concurrency {concurrency}): {reason}"));
                return case;
            }
        }
    }
    let stopped = match child.stop() {
        Ok(stopped) => stopped,
        Err(err) => {
            case.status = CaseStatus::Failed;
            case.note = Some(err.to_string());
            return case;
        }
    };
    if stopped.timed_out {
        case.status = CaseStatus::Failed;
        case.note = Some(format!("HTTP guest timed out: {}", stopped.stderr.trim()));
        return case;
    }
    case.load = Some(LoadResult {
        url,
        cold_ttfb_ns,
        levels,
    });
    case.status = CaseStatus::Ok;
    case
}

/// Statistics over measured runs; `None` without runs.
pub fn metrics(runs: &[Measurement], ops_per_run: Option<u64>) -> Option<Metrics> {
    let column = |f: &dyn Fn(&Measurement) -> f64| runs.iter().map(f).collect::<Vec<_>>();
    let wall = summarize(&column(&|run| run.wall_ns as f64))?;
    let user = summarize(&column(&|run| run.user_cpu_ns as f64))?;
    let sys = summarize(&column(&|run| run.sys_cpu_ns as f64))?;
    let cpu_percent = summarize(&column(&|run| run.cores_used() * PERCENT))?;
    let peak = summarize(&column(&|run| run.peak_rss_bytes as f64))?;
    let samples: Vec<u64> = runs
        .iter()
        .flat_map(|run| run.rss_samples.iter().copied())
        .collect();
    let rss_sampled = match (samples.iter().min(), samples.iter().max()) {
        (Some(min), Some(max)) => Some(RssSampled {
            count: samples.len(),
            min_bytes: *min,
            max_bytes: *max,
            mean_bytes: samples.iter().map(|v| *v as f64).sum::<f64>() / samples.len() as f64,
        }),
        _ => None,
    };
    let ops_per_run = ops_per_run.unwrap_or(1);
    let throughput_per_s = if wall.mean > 0.0 {
        ops_per_run as f64 * NANOS_PER_SEC / wall.mean
    } else {
        0.0
    };
    let ttfb_values: Vec<f64> = runs
        .iter()
        .filter_map(|run| run.ttfb_ns.map(|ns| ns as f64))
        .collect();
    Some(Metrics {
        cores_used_mean: cpu_percent.mean / PERCENT,
        wall_ns: wall,
        user_cpu_ns: user,
        sys_cpu_ns: sys,
        cpu_percent,
        peak_rss_bytes: peak,
        rss_sampled,
        ops_per_run,
        throughput_per_s,
        ttfb_ns: summarize(&ttfb_values),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;
    use indoc::indoc;

    fn loaded(toml: &str) -> LoadedSuite {
        let path = std::env::temp_dir().join("zbmk-runner-test.toml");
        LoadedSuite {
            suite: parse(&path, toml).unwrap(),
            base_dir: std::env::temp_dir(),
            path,
            sha256: String::new(),
        }
    }

    fn run(toml: &str, options: &Options) -> Report {
        run_suite(&loaded(toml), options, &mut |_| {}).unwrap()
    }

    const ECHO_SUITE: &str = indoc! {r#"
        name = "cli"
        defaults = { warmups = 1, runs = 3 }

        [[runtimes]]
        name = "echo"
        kind = "cli"
        command = ["echo", "{args}"]

        [[runtimes]]
        name = "missing"
        kind = "cli"
        command = ["zbmk-definitely-missing-binary"]

        [[benchmarks]]
        name = "hello"
        args = ["hello"]
        ops_per_run = 2
        expect = { stdout = "hello" }

        [[benchmarks]]
        name = "wrong"
        args = ["bye"]
        runtimes = ["echo"]
        expect = { stdout = "hello" }
    "#};

    #[cfg(unix)]
    #[test]
    fn precompile_cache_distinguishes_compiler_arguments() {
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("precompile-{}", std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let module = cwd.join("guest.wasm");
        std::fs::write(&module, b"guest").unwrap();
        let compile = |flag: &str| {
            let config = PrecompileConfig {
                output_ext: ".compiled".into(),
                args: vec![
                    "-c".into(),
                    r#"printf '%s' "$1" > "$2""#.into(),
                    "compiler".into(),
                    flag.into(),
                    "{output}".into(),
                ],
            };
            precompile_module(
                Path::new("/bin/sh"),
                Some("compiler-hash"),
                &config,
                &module,
                &cwd,
                RunSettings::default(),
            )
            .unwrap()
            .unwrap()
        };
        let first = compile("first");
        assert_eq!(compile("first"), first);
        let second = compile("second");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "second");
        assert_eq!(std::fs::read_to_string(first).unwrap(), "first");
    }

    #[cfg(unix)]
    #[test]
    fn failed_precompile_never_becomes_a_cache_hit() {
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("failed-precompile-{}", std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        let module = cwd.join("guest.wasm");
        std::fs::write(&module, b"guest").unwrap();
        let config = PrecompileConfig {
            output_ext: ".compiled".into(),
            args: vec![
                "-c".into(),
                r#"echo partial > "$1"; exit 1"#.into(),
                "compiler".into(),
                "{output}".into(),
            ],
        };
        let compile = || {
            precompile_module(
                Path::new("/bin/sh"),
                Some("compiler-hash"),
                &config,
                &module,
                &cwd,
                RunSettings::default(),
            )
        };
        assert!(compile().unwrap_err().contains("precompile failed"));
        assert!(compile().unwrap_err().contains("precompile failed"));
    }

    #[test]
    fn relative_tool_program_is_resolved_from_the_suite_directory() {
        let executable = std::env::current_exe().unwrap();
        let mut loaded = loaded(ECHO_SUITE);
        loaded.base_dir = executable.parent().unwrap().to_owned();
        let program = format!("./{}", executable.file_name().unwrap().to_string_lossy());
        loaded.suite.tools.push(crate::config::ToolProbe {
            name: "test-harness".into(),
            command: vec![program, "--help".into()],
        });
        let options = Options {
            runtimes: vec!["missing".into()],
            ..Options::default()
        };
        let report = run_suite(&loaded, &options, &mut |_| {}).unwrap();
        assert!(
            report.tools[0]
                .version
                .as_deref()
                .is_some_and(|line| line.contains("Usage"))
        );
    }

    #[test]
    fn echo_adapter_runs_verifies_and_summarizes() {
        let report = run(ECHO_SUITE, &Options::default());
        let case = &report.cases[0];
        assert_eq!(
            (case.benchmark.as_str(), case.runtime.as_str()),
            ("hello", "echo")
        );
        assert_eq!(case.status, CaseStatus::Ok, "{:?}", case.note);
        assert_eq!(case.runs.len(), 3);
        assert!(case.cold_start.is_some());
        let metrics = case.metrics.as_ref().unwrap();
        assert_eq!(metrics.wall_ns.n, 3);
        assert_eq!(metrics.ops_per_run, 2);
        assert!(metrics.throughput_per_s > 0.0);
    }

    #[test]
    fn missing_runtime_is_skipped_with_a_note_not_an_error() {
        let report = run(ECHO_SUITE, &Options::default());
        let missing = report
            .runtimes
            .iter()
            .find(|r| r.name == "missing")
            .unwrap();
        assert_eq!(missing.status, Availability::Unavailable);
        assert!(missing.note.as_deref().unwrap().contains("not found"));
        let case = report
            .cases
            .iter()
            .find(|c| c.runtime == "missing")
            .unwrap();
        assert_eq!(case.status, CaseStatus::Unavailable);
    }

    #[test]
    fn wrong_output_fails_the_case_at_cold_start() {
        let report = run(ECHO_SUITE, &Options::default());
        let case = report
            .cases
            .iter()
            .find(|c| c.benchmark == "wrong")
            .unwrap();
        assert_eq!(case.status, CaseStatus::Failed);
        assert!(case.note.as_deref().unwrap().contains("stdout mismatch"));
        assert!(case.metrics.is_none());
        assert_eq!(report.totals.failed, 1);
    }

    #[test]
    fn options_filter_and_override_runs() {
        let options = Options {
            runtimes: vec!["echo".into()],
            benchmarks: vec!["hello".into()],
            runs: Some(1),
            warmups: Some(0),
            ..Options::default()
        };
        let report = run(ECHO_SUITE, &options);
        assert_eq!(report.cases.len(), 1);
        assert_eq!(report.cases[0].runs.len(), 1);
        assert_eq!(report.runtimes.len(), 1);
    }

    #[test]
    fn zero_runs_override_is_rejected() {
        let options = Options {
            runs: Some(0),
            ..Options::default()
        };
        let err = run_suite(&loaded(ECHO_SUITE), &options, &mut |_| {}).unwrap_err();
        let Error::Invalid { errors, .. } = err else {
            panic!("expected Invalid, got {err}");
        };
        assert!(
            errors.iter().any(|e| e.starts_with("--runs:")),
            "{errors:?}"
        );
    }

    #[test]
    fn unknown_runtime_in_options_is_an_error() {
        let options = Options {
            runtimes: vec!["nope".into()],
            ..Options::default()
        };
        assert!(run_suite(&loaded(ECHO_SUITE), &options, &mut |_| {}).is_err());
    }

    #[test]
    fn missing_module_fails_the_case() {
        let suite = indoc! {r#"
            name = "wasm"
            [[runtimes]]
            name = "sh-as-kwa"
            kind = "kwa"
            binary = "/bin/sh"
            [[benchmarks]]
            name = "b"
            module = "zbmk-no-such-module.wasm"
            export = "f"
        "#};
        let report = run(suite, &Options::default());
        assert_eq!(report.cases[0].status, CaseStatus::Failed);
        assert!(
            report.cases[0]
                .note
                .as_deref()
                .unwrap()
                .contains("not found")
        );
    }

    #[test]
    fn metrics_of_no_runs_is_none() {
        assert!(metrics(&[], None).is_none());
    }

    #[test]
    fn pending_runtime_appears_on_every_benchmark() {
        let suite = indoc! {r#"
            name = "p"
            [[runtimes]]
            name = "echo"
            kind = "cli"
            command = ["/bin/echo", "{args}"]
            [[runtimes]]
            name = "kwa-aot"
            kind = "kwa"
            group = "compiled"
            status = "pending"
            reason = "pending (T17): kwa AOT compilation is not built yet"
            [[benchmarks]]
            name = "hello"
            args = ["hi"]
            expect = { stdout = "hi" }
            [[benchmarks]]
            name = "hello2"
            args = ["hi"]
            expect = { stdout = "hi" }
        "#};
        let report = run(suite, &Options::default());
        assert_eq!(report.runtimes.len(), 2);
        assert_eq!(report.runtimes[1].status, Availability::Pending);
        let pending: Vec<&CaseResult> = report
            .cases
            .iter()
            .filter(|case| case.runtime == "kwa-aot")
            .collect();
        assert_eq!(pending.len(), 2);
        assert!(
            pending
                .iter()
                .all(|case| case.status == CaseStatus::Pending)
        );
        assert!(
            pending
                .iter()
                .all(|case| case.note.as_deref().unwrap().contains("T17"))
        );
        assert_eq!(report.totals.pending, 2);
        assert_eq!(report.totals.ok, 2);
    }

    #[test]
    fn missing_binary_with_on_missing_pending_is_pending() {
        let suite = indoc! {r#"
            name = "p"
            [[runtimes]]
            name = "kwa-register"
            kind = "kwa"
            binary = "zbmk-definitely-missing-kwa-register"
            on_missing = "pending"
            reason = "kwa register bytecode (step 1) is not available yet"
            [[benchmarks]]
            name = "b"
            module = "zbmk-no-such-module.wasm"
            export = "f"
        "#};
        let report = run(suite, &Options::default());
        assert_eq!(report.runtimes[0].status, Availability::Pending);
        assert_eq!(report.cases[0].status, CaseStatus::Pending);
        assert!(
            report.cases[0]
                .note
                .as_deref()
                .unwrap()
                .contains("register bytecode")
        );
        assert_eq!(report.totals.pending, 1);
        assert_eq!(report.totals.failed, 0);
    }

    const SH_RUNTIME: &str = r#"
        [[runtimes]]
        name = "sh"
        kind = "cli"
        command = ["/bin/sh", "-c", "{args}"]
        version_args = []
    "#;

    fn sh_suite(body: &str) -> String {
        format!("name = \"kinds\"\n{SH_RUNTIME}\n{body}")
    }

    #[test]
    fn invoke_records_wall_stdout_and_leaves_http_and_n2n_absent() {
        let suite = sh_suite(indoc! {r#"
            [defaults]
            warmups = 1
            runs = 3
            [[benchmarks]]
            name = "hello"
            args = ["printf 'hi\\n'"]
            expect = { stdout = "hi", mode = "trimmed" }
        "#});
        let report = run(&suite, &Options::default());
        assert_eq!(report.cases.len(), 1);
        let case = &report.cases[0];
        assert_eq!(case.kind, BenchmarkKind::Invoke);
        assert_eq!(case.status, CaseStatus::Ok, "{:?}", case.note);
        assert_eq!(case.runs.len(), 3);
        let metrics = case.metrics.as_ref().expect("invoke metrics");
        assert_eq!(metrics.wall_ns.n, 3);
        assert!(metrics.wall_ns.p50 > 0.0);
        assert!(case.load.is_none());
        assert!(case.n2n.is_none());
        // stdout was checked; TTFB may be present because printf writes a byte
        assert!(case.cold_start.is_some());
    }

    #[test]
    fn invoke_nonzero_exit_and_stderr_are_verified() {
        let suite = sh_suite(indoc! {r#"
            [defaults]
            warmups = 0
            runs = 1
            [[benchmarks]]
            name = "oops"
            args = ["echo oops >&2; exit 3"]
            expect = { stderr = "oops", exit_code = 3 }
        "#});
        let report = run(&suite, &Options::default());
        assert_eq!(
            report.cases[0].status,
            CaseStatus::Ok,
            "{:?}",
            report.cases[0].note
        );
        assert_eq!(report.cases[0].metrics.as_ref().unwrap().wall_ns.n, 1);
    }

    #[test]
    fn invoke_timeout_fails_the_case() {
        let suite = sh_suite(indoc! {r#"
            [defaults]
            warmups = 0
            runs = 1
            timeout_ms = 200
            [[benchmarks]]
            name = "slow"
            args = ["sleep 2"]
        "#});
        let report = run(&suite, &Options::default());
        assert_eq!(report.cases[0].status, CaseStatus::Failed);
        let note = report.cases[0].note.as_deref().unwrap_or("");
        assert!(
            note.contains("timeout") || note.contains("timed out") || note.contains("killed"),
            "{note}"
        );
        assert!(report.cases[0].metrics.is_none());
    }

    #[test]
    fn n2n_metrics_are_present_and_other_kinds_are_absent() {
        let suite = sh_suite(indoc! {r#"
            [[benchmarks]]
            name = "echo-stdio"
            kind = "n2n"
            [benchmarks.n2n]
            transport = "stdio"
            command = ["/bin/sh", "-c", "while IFS= read -r line; do printf '%s\n' \"$line\"; done"]
            count = 2
            concurrency = 2
            [[benchmarks.n2n.messages]]
            send = "hello\n"
            expect = "hello\n"
            match = "line"
        "#});
        let report = run(&suite, &Options::default());
        let case = &report.cases[0];
        assert_eq!(case.kind, BenchmarkKind::N2n);
        assert_eq!(case.status, CaseStatus::Ok, "{:?}", case.note);
        assert!(case.metrics.is_none());
        assert!(case.load.is_none());
        let n2n = case.n2n.as_ref().expect("n2n metrics");
        assert_eq!(n2n.ok, 4); // 2 count * 2 concurrency * 1 message
        assert_eq!(n2n.mismatch + n2n.timeout + n2n.failed, 0);
        assert_eq!(n2n.correctness_ratio, 1.0);
        let summary = n2n.exchange_ns.as_ref().unwrap();
        assert!(summary.p50 > 0.0 && summary.max >= summary.p99);
    }

    #[test]
    fn cases_are_ordered_by_benchmark_then_runtime() {
        let suite = indoc! {r#"
            name = "order"
            [[runtimes]]
            name = "sh-a"
            kind = "cli"
            command = ["/bin/echo", "{args}"]
            version_args = []
            [[runtimes]]
            name = "sh-b"
            kind = "cli"
            command = ["/bin/echo", "{args}"]
            version_args = []
            [defaults]
            warmups = 0
            runs = 1
            [[benchmarks]]
            name = "one"
            args = ["one"]
            expect = { stdout = "one" }
            [[benchmarks]]
            name = "two"
            args = ["two"]
            expect = { stdout = "two" }
        "#};
        let report = run(suite, &Options::default());
        let names: Vec<(&str, &str)> = report
            .cases
            .iter()
            .map(|case| (case.benchmark.as_str(), case.runtime.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("one", "sh-a"),
                ("one", "sh-b"),
                ("two", "sh-a"),
                ("two", "sh-b")
            ]
        );
    }

    #[test]
    fn report_json_records_kind_and_format_version() {
        let suite = sh_suite(indoc! {r#"
            [defaults]
            warmups = 0
            runs = 1
            [[benchmarks]]
            name = "hello"
            args = ["printf hi"]
            expect = { stdout = "hi" }
        "#});
        let report = run(&suite, &Options::default());
        assert_eq!(report.format_version, crate::report::REPORT_FORMAT_VERSION);
        let json = report.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["format_version"], 5);
        assert_eq!(value["cases"][0]["kind"], "invoke");
        assert!(value["cases"][0]["metrics"].is_object());
        assert!(value["cases"][0]["n2n"].is_null() || value["cases"][0].get("n2n").is_none());
        assert!(value["cases"][0]["load"].is_null() || value["cases"][0].get("load").is_none());
        // Writing the JSON to a file under target/ is the same document agents read.
        let dir =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/zbmk-report-tests");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hello.json");
        std::fs::write(&path, &json).unwrap();
        let reread: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(reread["totals"]["ok"], 1);
    }
}
