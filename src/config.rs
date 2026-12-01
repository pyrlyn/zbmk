//! Owns the suite configuration: the Rust types, loading from TOML (human mode, with
//! comments) or JSON (agent mode), validation against the JSON Schema generated from the same
//! types, the semantic checks a schema cannot express, and schema export. No other module
//! parses a config file.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::load::{LOAD_CONCURRENCY, LOAD_DURATION_MS, LOAD_EXPECTED_STATUS, LOAD_PATH};

/// `$id` written into the generated suite schema.
pub const SUITE_SCHEMA_ID: &str =
    "https://raw.githubusercontent.com/pyrlyn/zbmk/main/schema/zbmk-suite.schema.json";
/// Repository path of the committed suite schema.
pub const SUITE_SCHEMA_PATH: &str = "schema/zbmk-suite.schema.json";

/// Warm-up runs before the measured runs when a suite does not say.
pub const DEFAULT_WARMUPS: u32 = 3;
/// Measured runs when a suite does not say.
pub const DEFAULT_RUNS: u32 = 10;
/// Per-run timeout when a suite does not say: one minute.
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;
/// Interval between RSS samples of a running process when a suite does not say.
pub const DEFAULT_SAMPLE_INTERVAL_MS: u64 = 2;

const TOML_EXTENSION: &str = "toml";
const JSON_EXTENSION: &str = "json";

/// What a suite is tuned for; decides which metrics the report puts first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// Throughput, latency percentiles and CPU use.
    #[default]
    Server,
    /// Runtime binary size, peak RSS and cold start.
    Mobile,
}

/// Which adapter turns a benchmark into a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    /// `wasmtime run --invoke <export> <module> <args>`
    Wasmtime,
    /// `wasmer run --invoke <export> <module> <args>`
    Wasmer,
    /// `wasm3 --func <export> <module> <args>`
    Wasm3,
    /// `wasmedge --reactor <module> <export> <args>`
    Wasmedge,
    /// `kwa run <module> <export> <args>`
    Kwa,
    /// Any program; the command line comes from `command`.
    Cli,
}

impl RuntimeKind {
    /// The kinds that run a Wasm module (everything but `cli`).
    pub const WASM: [RuntimeKind; 5] = [
        RuntimeKind::Wasmtime,
        RuntimeKind::Wasmer,
        RuntimeKind::Wasm3,
        RuntimeKind::Wasmedge,
        RuntimeKind::Kwa,
    ];

    /// The name used in configs and reports.
    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeKind::Wasmtime => "wasmtime",
            RuntimeKind::Wasmer => "wasmer",
            RuntimeKind::Wasm3 => "wasm3",
            RuntimeKind::Wasmedge => "wasmedge",
            RuntimeKind::Kwa => "kwa",
            RuntimeKind::Cli => "cli",
        }
    }

    /// The executable looked up on `PATH` when a runtime sets no `binary`.
    pub fn default_binary(self) -> Option<&'static str> {
        match self {
            RuntimeKind::Cli => None,
            other => Some(other.as_str()),
        }
    }
}

/// How a runtime is grouped in side-by-side comparison tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeGroup {
    /// Ahead-of-time compiled native code (Wasmtime AOT, kwa AOT).
    Compiled,
    /// Interpreters (Wasmtime Pulley, kwa stock or register bytecode).
    NonCompiled,
}

/// Declared availability of a runtime, used before probing the machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeclaredStatus {
    /// Probe the binary (and optional target); the default.
    #[default]
    Auto,
    /// Not implemented yet; every case is recorded as pending with `reason`.
    Pending,
    /// Cannot be used, even if a binary is present; every case is unavailable with `reason`.
    Unavailable,
}

/// Status used when the runtime executable is not found and `status` is `auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MissingStatus {
    #[default]
    Unavailable,
    /// Use this for a runtime that is expected soon (for example kwa register bytecode).
    Pending,
}

/// Ahead-of-time compile step run once per module, before the measured invocations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrecompileConfig {
    /// Filename suffix of the artifact, including the dot (for example `.cwasm`).
    pub output_ext: String,
    /// Arguments passed to the runtime binary to compile the module. Placeholders:
    /// `{module}`, `{output}`. Example: `["compile", "-o", "{output}", "{module}"]`.
    pub args: Vec<String>,
}

/// What one benchmark does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkKind {
    /// Call an exported function (or run a CLI template). The default.
    #[default]
    Invoke,
    /// Start the module as an HTTP server and measure sustained load.
    HttpLoad,
    /// A node that exchanges messages with a peer over TCP or stdio (not HTTP,
    /// not a one-shot command). See [`N2nSettings`].
    N2n,
}

fn default_load_path() -> String {
    LOAD_PATH.to_owned()
}
fn default_load_duration_ms() -> u64 {
    LOAD_DURATION_MS
}
fn default_load_status() -> u16 {
    LOAD_EXPECTED_STATUS
}
fn default_load_concurrency() -> Vec<u32> {
    LOAD_CONCURRENCY.to_vec()
}

/// Settings of an `http_load` benchmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoadSettings {
    /// Request path.
    #[serde(default = "default_load_path")]
    pub path: String,
    /// Concurrent connections. Empty means [`LOAD_CONCURRENCY`].
    #[serde(default = "default_load_concurrency")]
    pub concurrency: Vec<u32>,
    /// Measurement duration of each concurrency level, in milliseconds.
    #[serde(default = "default_load_duration_ms")]
    #[schemars(range(min = 1))]
    pub duration_ms: u64,
    /// Expected HTTP status.
    #[serde(default = "default_load_status")]
    pub expected_status: u16,
    /// If set, the response body must contain this text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_body: Option<String>,
}

impl Default for LoadSettings {
    fn default() -> Self {
        Self {
            path: default_load_path(),
            concurrency: default_load_concurrency(),
            duration_ms: default_load_duration_ms(),
            expected_status: default_load_status(),
            expected_body: None,
        }
    }
}

impl LoadSettings {
    /// Concurrency levels to measure, never empty.
    pub fn levels(&self) -> &[u32] {
        if self.concurrency.is_empty() {
            &LOAD_CONCURRENCY
        } else {
            &self.concurrency
        }
    }
}

/// Transport of an `n2n` benchmark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum N2nTransport {
    /// TCP on localhost. The node listens; `{addr}` and `{port}` are filled in `command`.
    #[default]
    Tcp,
    /// The node is spawned with piped stdin/stdout; zbmk is the peer.
    Stdio,
}

impl N2nTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Stdio => "stdio",
        }
    }
}

/// How an `n2n` reply is compared with `expect`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum N2nMatch {
    /// The whole reply must equal `expect` byte for byte.
    #[default]
    Exact,
    /// Compare as a line, ignoring a trailing CR/LF.
    Line,
}

/// One request/response in an `n2n` script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct N2nMessage {
    /// Bytes to send (typically ending in a newline).
    pub send: String,
    /// Expected reply.
    pub expect: String,
    /// How `expect` is compared. Serialized as `match`.
    #[serde(default, rename = "match")]
    pub match_mode: N2nMatch,
}

fn default_n2n_count() -> u32 {
    crate::n2n::N2N_DEFAULT_COUNT
}
fn default_n2n_concurrency() -> u32 {
    crate::n2n::N2N_DEFAULT_CONCURRENCY
}
fn default_n2n_exchange_timeout_ms() -> u64 {
    crate::n2n::N2N_DEFAULT_EXCHANGE_TIMEOUT_MS
}
fn default_n2n_ready_timeout_ms() -> u64 {
    crate::n2n::N2N_DEFAULT_READY_TIMEOUT_MS
}

/// Settings of a `kind = "n2n"` benchmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct N2nSettings {
    /// Command of the node under test. Placeholders: `{addr}`, `{port}`.
    pub command: Vec<String>,
    /// Optional second process (a real peer). When omitted, zbmk acts as the peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_command: Option<Vec<String>>,
    /// TCP or stdio pipes.
    #[serde(default)]
    pub transport: N2nTransport,
    /// Payloads and expected replies, played in order.
    pub messages: Vec<N2nMessage>,
    /// How many times to play `messages` on each connection.
    #[serde(default = "default_n2n_count")]
    #[schemars(range(min = 1))]
    pub count: u32,
    /// Parallel connections (TCP) or node processes (stdio).
    #[serde(default = "default_n2n_concurrency")]
    #[schemars(range(min = 1))]
    pub concurrency: u32,
    /// Per-exchange timeout, in milliseconds.
    #[serde(default = "default_n2n_exchange_timeout_ms")]
    #[schemars(range(min = 1))]
    pub exchange_timeout_ms: u64,
    /// How long to wait for a TCP node to accept connections, in milliseconds.
    #[serde(default = "default_n2n_ready_timeout_ms")]
    #[schemars(range(min = 1))]
    pub ready_timeout_ms: u64,
}

/// How expected output is compared with the actual output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    /// Byte-for-byte equality.
    Exact,
    /// Equality after trimming leading and trailing whitespace.
    #[default]
    Trimmed,
    /// The output contains the expected text.
    Contains,
    /// The last whitespace-separated token equals the expected text. Use it for a function
    /// result: runtimes decorate results differently (`wasm3` prints `Result: 42`).
    LastToken,
}

/// A benchmark suite: what to run, on which runtimes, how often and what output is correct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "zbmk suite")]
pub struct Suite {
    /// Optional schema reference for editors; ignored by zbmk.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Suite name, shown in reports.
    pub name: String,
    /// Free text shown in reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What the suite is tuned for.
    #[serde(default)]
    pub profile: Profile,
    /// Run settings for every benchmark unless the benchmark overrides them.
    #[serde(default)]
    pub defaults: RunSettings,
    /// Runtimes to run on. Empty means the five built-in Wasm runtimes with default binaries.
    #[serde(default)]
    pub runtimes: Vec<RuntimeConfig>,
    /// Extra tools (compilers, converters) whose versions go into the report.
    #[serde(default)]
    pub tools: Vec<ToolProbe>,
    /// Environment variables whose values go into the report (for example `RUSTFLAGS`).
    #[serde(default)]
    pub record_env: Vec<String>,
    /// The benchmarks.
    #[schemars(length(min = 1))]
    pub benchmarks: Vec<Benchmark>,
}

/// Repetition and limits of one benchmark on one runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSettings {
    /// Unmeasured runs after the cold-start run.
    #[serde(default = "default_warmups")]
    pub warmups: u32,
    /// Measured runs.
    #[serde(default = "default_runs")]
    #[schemars(range(min = 1))]
    pub runs: u32,
    /// A run that takes longer is killed and the case fails.
    #[serde(default = "default_timeout_ms")]
    #[schemars(range(min = 1))]
    pub timeout_ms: u64,
    /// Interval between RSS samples while a run is in progress.
    #[serde(default = "default_sample_interval_ms")]
    #[schemars(range(min = 1))]
    pub sample_interval_ms: u64,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            warmups: DEFAULT_WARMUPS,
            runs: DEFAULT_RUNS,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            sample_interval_ms: DEFAULT_SAMPLE_INTERVAL_MS,
        }
    }
}

fn default_warmups() -> u32 {
    DEFAULT_WARMUPS
}
fn default_runs() -> u32 {
    DEFAULT_RUNS
}
fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}
fn default_sample_interval_ms() -> u64 {
    DEFAULT_SAMPLE_INTERVAL_MS
}

/// One runtime: a built-in Wasm adapter or a plain CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfig {
    /// Unique name used in reports and in `benchmarks[].runtimes`.
    pub name: String,
    /// The adapter.
    pub kind: RuntimeKind,
    /// Executable: a name looked up on `PATH`, or a path (relative to the suite file).
    /// Defaults to the kind's name; required for `cli` unless `command` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Extra flags placed after the runtime's subcommand, before the module.
    #[serde(default)]
    pub args: Vec<String>,
    /// `cli` only: the program and its arguments. Placeholders: `{module}`, `{export}`, and
    /// `{args}` (as a whole item, replaced by the benchmark's arguments).
    #[serde(default)]
    pub command: Vec<String>,
    /// Arguments that print the version. Defaults to `--version`; empty skips the probe
    /// (`kwa` has no version flag, so its binary hash identifies it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_args: Option<Vec<String>>,
    /// File whose size is reported as the runtime's binary size, when `binary` is a shim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_path: Option<String>,
    /// Column group in comparison tables (`compiled` or `non_compiled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<RuntimeGroup>,
    /// Forced status. The default `auto` probes the machine.
    #[serde(default, skip_serializing_if = "is_auto_status")]
    pub status: DeclaredStatus,
    /// Why this runtime is pending or unavailable. Copied into the report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Status used when the executable is not found and `status` is `auto`.
    #[serde(default, skip_serializing_if = "is_default_missing")]
    pub on_missing: MissingStatus,
    /// Optional ahead-of-time compile step (Wasmtime `.cwasm` and similar).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precompile: Option<PrecompileConfig>,
    /// Command used to start an HTTP server for `http_load` benchmarks. Placeholders:
    /// `{addr}`, `{module}`. Empty means the kind's default (`wasmtime serve --addr {addr}`
    /// plus `args` and the module). A kind without a default cannot serve.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serve_args: Vec<String>,
    /// If set, the runtime is unavailable unless `program run --target <value>` is accepted
    /// (used to detect Wasmtime Pulley).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_target: Option<String>,
}

fn is_auto_status(status: &DeclaredStatus) -> bool {
    *status == DeclaredStatus::Auto
}
fn is_default_missing(status: &MissingStatus) -> bool {
    *status == MissingStatus::Unavailable
}

/// A tool whose version is recorded, such as the compiler that built the guest modules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolProbe {
    /// Name shown in the report.
    pub name: String,
    /// Program and arguments that print the version.
    #[schemars(length(min = 1))]
    pub command: Vec<String>,
}

/// One program to measure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Benchmark {
    /// Unique name.
    pub name: String,
    /// What this benchmark does.
    #[serde(default, skip_serializing_if = "is_invoke_kind")]
    pub kind: BenchmarkKind,
    /// Wasm module (relative to the suite file). Required on Wasm runtimes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Exported function to call. Required on Wasm `invoke` benchmarks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<String>,
    /// Arguments of the function or the CLI.
    #[serde(default)]
    pub args: Vec<String>,
    /// Units of work one run performs (iterations, bytes); throughput is reported per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub ops_per_run: Option<u64>,
    /// Restrict the benchmark to these runtime names; empty means every runtime.
    #[serde(default)]
    pub runtimes: Vec<String>,
    /// Overrides `defaults.warmups`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmups: Option<u32>,
    /// Overrides `defaults.runs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub runs: Option<u32>,
    /// Overrides `defaults.timeout_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub timeout_ms: Option<u64>,
    /// What a correct run prints and returns.
    #[serde(default)]
    pub expect: Expect,
    /// Settings for `kind = "http_load"`. Defaults apply when this is omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<LoadSettings>,
    /// Settings for `kind = "n2n"`. Required when the kind is `n2n`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n2n: Option<N2nSettings>,
}

fn is_invoke_kind(kind: &BenchmarkKind) -> bool {
    *kind == BenchmarkKind::Invoke
}

impl Benchmark {
    /// The suite defaults with this benchmark's overrides applied.
    pub fn settings(&self, defaults: RunSettings) -> RunSettings {
        RunSettings {
            warmups: self.warmups.unwrap_or(defaults.warmups),
            runs: self.runs.unwrap_or(defaults.runs),
            timeout_ms: self.timeout_ms.unwrap_or(defaults.timeout_ms),
            sample_interval_ms: defaults.sample_interval_ms,
        }
    }
}

/// Expected result of every run. A mismatch fails the case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// Expected stdout; not checked when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    /// Expected stderr; not checked when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    /// How `stdout` and `stderr` are compared.
    #[serde(default)]
    pub mode: MatchMode,
    /// Expected exit code.
    #[serde(default)]
    pub exit_code: i32,
}

/// A suite read from disk, with what the report needs about its source.
#[derive(Debug, Clone)]
pub struct LoadedSuite {
    pub suite: Suite,
    /// The file it came from.
    pub path: PathBuf,
    /// Directory that relative paths in the suite are resolved against.
    pub base_dir: PathBuf,
    /// SHA-256 of the file's bytes.
    pub sha256: String,
}

impl LoadedSuite {
    /// Resolves a path written in the suite relative to the suite's directory.
    pub fn resolve(&self, path: &str) -> PathBuf {
        let candidate = Path::new(path);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.base_dir.join(candidate)
        }
    }

    /// The runtimes to use: the configured ones, or the built-in Wasm runtimes.
    pub fn runtimes(&self) -> Vec<RuntimeConfig> {
        if self.suite.runtimes.is_empty() {
            builtin_runtimes()
        } else {
            self.suite.runtimes.clone()
        }
    }
}

/// The five built-in Wasm runtimes with their default binaries.
pub fn builtin_runtimes() -> Vec<RuntimeConfig> {
    RuntimeKind::WASM
        .iter()
        .map(|kind| RuntimeConfig {
            name: kind.as_str().to_owned(),
            kind: *kind,
            binary: None,
            args: Vec::new(),
            command: Vec::new(),
            version_args: None,
            size_path: None,
            group: None,
            status: DeclaredStatus::Auto,
            reason: None,
            on_missing: MissingStatus::Unavailable,
            precompile: None,
            serve_args: Vec::new(),
            require_target: None,
        })
        .collect()
}

/// Reads, schema-validates and checks a suite. `.toml` is the human format, `.json` the agent
/// format; both are validated against the same schema.
pub fn load(path: &Path) -> Result<LoadedSuite> {
    let bytes = std::fs::read(path).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let suite = parse(path, &text)?;
    // Absolute, because runs execute with the suite directory as their working directory:
    // a relative module path would otherwise be resolved twice.
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_dir = std::path::absolute(parent).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(LoadedSuite {
        suite,
        path: path.to_path_buf(),
        base_dir,
        sha256: hex_digest(&bytes),
    })
}

/// Parses and validates suite text; the extension of `path` picks the format.
pub fn parse(path: &Path, text: &str) -> Result<Suite> {
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let value: serde_json::Value = match extension {
        TOML_EXTENSION => toml::from_str(text).map_err(|err| Error::Toml {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?,
        JSON_EXTENSION => serde_json::from_str(text).map_err(|source| Error::Json {
            path: path.to_path_buf(),
            source,
        })?,
        _ => {
            return Err(Error::UnknownFormat {
                path: path.to_path_buf(),
            });
        }
    };
    let errors = schema_errors(&value)?;
    if !errors.is_empty() {
        return Err(Error::Schema {
            path: path.to_path_buf(),
            errors,
        });
    }
    let suite: Suite = serde_json::from_value(value).map_err(|source| Error::Json {
        path: path.to_path_buf(),
        source,
    })?;
    check(&suite).map_err(|message| Error::Invalid {
        path: path.to_path_buf(),
        message,
    })?;
    Ok(suite)
}

/// Every place where `value` breaks the suite schema, as `<json pointer>: <reason>`.
pub fn schema_errors(value: &serde_json::Value) -> Result<Vec<String>> {
    let schema = suite_schema()?;
    let validator =
        jsonschema::validator_for(&schema).map_err(|err| Error::InternalSchema(err.to_string()))?;
    Ok(validator
        .iter_errors(value)
        .map(|err| {
            let pointer = err.instance_path().to_string();
            let location = if pointer.is_empty() {
                "/".to_owned()
            } else {
                pointer
            };
            format!("{location}: {err}")
        })
        .collect())
}

/// Rules the schema cannot express: unique names, known runtime references, and the inputs
/// each adapter needs.
fn check(suite: &Suite) -> std::result::Result<(), String> {
    let runtimes = if suite.runtimes.is_empty() {
        builtin_runtimes()
    } else {
        suite.runtimes.clone()
    };
    let mut runtime_names = BTreeSet::new();
    for runtime in &runtimes {
        if !runtime_names.insert(runtime.name.as_str()) {
            return Err(format!("duplicate runtime name `{}`", runtime.name));
        }
        if runtime.kind == RuntimeKind::Cli && runtime.command.is_empty() {
            return Err(format!(
                "runtime `{}` is kind `cli` and needs a non-empty `command`",
                runtime.name
            ));
        }
        if runtime.kind != RuntimeKind::Cli && !runtime.command.is_empty() {
            return Err(format!(
                "runtime `{}`: `command` is only for kind `cli`; use `args` for extra flags",
                runtime.name
            ));
        }
    }
    let mut bench_names = BTreeSet::new();
    for bench in &suite.benchmarks {
        if !bench_names.insert(bench.name.as_str()) {
            return Err(format!("duplicate benchmark name `{}`", bench.name));
        }
        for name in &bench.runtimes {
            if !runtime_names.contains(name.as_str()) {
                return Err(format!(
                    "benchmark `{}` names unknown runtime `{name}`",
                    bench.name
                ));
            }
        }
        let needs_module = runtimes.iter().any(|runtime| {
            runtime.kind != RuntimeKind::Cli
                && runtime.status == DeclaredStatus::Auto
                && (bench.runtimes.is_empty() || bench.runtimes.contains(&runtime.name))
        });
        if needs_module && bench.module.is_none() && bench.kind != BenchmarkKind::N2n {
            return Err(format!(
                "benchmark `{}` runs on a Wasm runtime and needs `module`",
                bench.name
            ));
        }
        if needs_module && bench.kind == BenchmarkKind::Invoke && bench.export.is_none() {
            return Err(format!(
                "benchmark `{}` runs on a Wasm runtime and needs `export`",
                bench.name
            ));
        }
        if bench.kind == BenchmarkKind::HttpLoad && bench.module.is_none() {
            return Err(format!(
                "benchmark `{}` is `http_load` and needs `module`",
                bench.name
            ));
        }
        if bench.load.is_some() && bench.kind != BenchmarkKind::HttpLoad {
            return Err(format!(
                "benchmark `{}` sets `load` but is not `kind = \"http_load\"`",
                bench.name
            ));
        }
        if bench.kind == BenchmarkKind::N2n {
            let Some(n2n) = &bench.n2n else {
                return Err(format!(
                    "benchmark `{}` is `n2n` and needs an `n2n` table",
                    bench.name
                ));
            };
            if n2n.command.is_empty() {
                return Err(format!(
                    "benchmark `{}` is `n2n` and needs a non-empty `n2n.command`",
                    bench.name
                ));
            }
            if n2n.messages.is_empty() {
                return Err(format!(
                    "benchmark `{}` is `n2n` and needs at least one message",
                    bench.name
                ));
            }
            if n2n.concurrency == 0 {
                return Err(format!(
                    "benchmark `{}` has n2n concurrency of 0",
                    bench.name
                ));
            }
            if n2n.count == 0 {
                return Err(format!("benchmark `{}` has n2n count of 0", bench.name));
            }
        }
        if bench.n2n.is_some() && bench.kind != BenchmarkKind::N2n {
            return Err(format!(
                "benchmark `{}` sets `n2n` but is not `kind = \"n2n\"`",
                bench.name
            ));
        }
        if let Some(load) = &bench.load
            && load.levels().contains(&0)
        {
            return Err(format!(
                "benchmark `{}` has a load concurrency of 0",
                bench.name
            ));
        }
    }
    Ok(())
}

/// The suite JSON Schema, generated from [`Suite`].
pub fn suite_schema() -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(schema_for!(Suite)).map_err(Error::Serialize)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("$id".to_owned(), SUITE_SCHEMA_ID.into());
    }
    Ok(value)
}

/// Pretty-printed schema text with a trailing newline, as committed in the repository.
pub fn schema_text(value: &serde_json::Value) -> Result<String> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(Error::Serialize)
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use indoc::indoc;

    const COMMITTED_SCHEMA: &str = include_str!("../schema/zbmk-suite.schema.json");

    fn toml_path() -> &'static Path {
        Path::new("suite.toml")
    }

    fn json_path() -> &'static Path {
        Path::new("suite.json")
    }

    #[test]
    fn committed_suite_schema_is_current() {
        let fresh = schema_text(&suite_schema().unwrap()).unwrap();
        assert_eq!(
            fresh, COMMITTED_SCHEMA,
            "run `cargo run -- schema --write {SUITE_SCHEMA_PATH}`"
        );
    }

    #[test]
    fn toml_suite_with_comments_parses_and_fills_defaults() {
        let suite = parse(
            toml_path(),
            indoc! {r#"
                # human mode: comments are fine
                name = "fib"
                profile = "mobile"

                [[benchmarks]]
                name = "fib-20"
                module = "fib.wasm"   # relative to this file
                export = "fib"
                args = ["20"]
                expect = { stdout = "6765", mode = "last_token" }
            "#},
        )
        .unwrap();
        assert_eq!(suite.profile, Profile::Mobile);
        assert_eq!(suite.defaults, RunSettings::default());
        assert_eq!(suite.benchmarks[0].expect.mode, MatchMode::LastToken);
        assert_eq!(suite.benchmarks[0].expect.exit_code, 0);
    }

    #[test]
    fn json_suite_with_schema_reference_parses() {
        let suite = parse(
            json_path(),
            indoc! {r#"
                {
                  "$schema": "../schema/zbmk-suite.schema.json",
                  "name": "cli",
                  "runtimes": [{"name": "echo", "kind": "cli", "command": ["echo", "{args}"]}],
                  "benchmarks": [{"name": "hello", "args": ["hi"], "expect": {"stdout": "hi"}}]
                }
            "#},
        )
        .unwrap();
        assert_eq!(suite.runtimes[0].kind, RuntimeKind::Cli);
    }

    #[test]
    fn unknown_key_is_rejected_by_the_schema_with_its_location() {
        let err = parse(
            json_path(),
            r#"{"name": "x", "benchmarks": [{"name": "b", "module": "m", "export": "f", "iters": 3}]}"#,
        )
        .unwrap_err();
        let Error::Schema { errors, .. } = err else {
            panic!("expected a schema error, got {err}");
        };
        assert!(
            errors.iter().any(|e| e.starts_with("/benchmarks/0")),
            "{errors:?}"
        );
    }

    #[test]
    fn zero_runs_is_rejected_by_the_schema() {
        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                defaults = { runs = 0 }
                [[benchmarks]]
                name = "b"
                module = "m.wasm"
                export = "f"
            "#},
        )
        .unwrap_err();
        assert!(matches!(err, Error::Schema { .. }), "{err}");
    }

    #[test]
    fn unknown_runtime_kind_is_rejected_by_the_schema() {
        let err = parse(
            json_path(),
            r#"{"name": "x", "runtimes": [{"name": "w", "kind": "wazero"}], "benchmarks": [{"name": "b"}]}"#,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Schema { .. }), "{err}");
    }

    #[test]
    fn empty_benchmark_list_is_rejected() {
        let err = parse(json_path(), r#"{"name": "x", "benchmarks": []}"#).unwrap_err();
        assert!(matches!(err, Error::Schema { .. }), "{err}");
    }

    #[test]
    fn wasm_benchmark_without_export_is_invalid() {
        let err = parse(
            json_path(),
            r#"{"name": "x", "benchmarks": [{"name": "b", "module": "m.wasm"}]}"#,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Invalid { .. }), "{err}");
    }

    #[test]
    fn benchmark_naming_an_unknown_runtime_is_invalid() {
        let err = parse(
            json_path(),
            r#"{"name": "x", "benchmarks": [{"name": "b", "module": "m", "export": "f", "runtimes": ["nope"]}]}"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown runtime `nope`"), "{err}");
    }

    #[test]
    fn cli_runtime_without_command_is_invalid() {
        let err = parse(
            json_path(),
            r#"{"name": "x", "runtimes": [{"name": "c", "kind": "cli"}], "benchmarks": [{"name": "b"}]}"#,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Invalid { .. }), "{err}");
    }

    #[test]
    fn unsupported_extension_is_rejected() {
        let err = parse(Path::new("suite.ini"), "").unwrap_err();
        assert!(matches!(err, Error::UnknownFormat { .. }));
    }

    #[test]
    fn benchmark_overrides_replace_defaults() {
        let bench = Benchmark {
            name: "b".into(),
            kind: BenchmarkKind::Invoke,
            module: None,
            export: None,
            args: Vec::new(),
            ops_per_run: None,
            runtimes: Vec::new(),
            warmups: Some(0),
            runs: Some(2),
            timeout_ms: None,
            expect: Expect::default(),
            load: None,
            n2n: None,
        };
        let settings = bench.settings(RunSettings::default());
        assert_eq!(settings.warmups, 0);
        assert_eq!(settings.runs, 2);
        assert_eq!(settings.timeout_ms, DEFAULT_TIMEOUT_MS);
    }

    #[test]
    fn every_committed_example_suite_is_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("suites");
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            // Skip artifacts such as `.zbmk-precompile/` left next to the suite.
            let is_suite = path
                .extension()
                .is_some_and(|ext| ext == "toml" || ext == "json");
            if !is_suite {
                continue;
            }
            load(&path).unwrap_or_else(|err| panic!("{err}"));
            count += 1;
        }
        assert!(count > 0, "no suites in {}", dir.display());
    }

    #[test]
    fn relative_suite_path_gets_an_absolute_base_dir() {
        // Regression: runs use the suite directory as cwd, so a relative base dir made
        // `suites/../guests/fib.wasm` resolve against `suites/` a second time.
        let loaded = load(Path::new("suites/mobile.toml")).unwrap();
        assert!(loaded.base_dir.is_absolute());
        assert!(loaded.resolve("../guests/fib.wasm").is_file());
    }

    #[test]
    fn hex_digest_matches_known_sha256() {
        assert_eq!(
            hex_digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pending_runtime_and_http_load_parse() {
        let suite = parse(
            toml_path(),
            indoc! {r#"
                name = "four"
                [[runtimes]]
                name = "kwa-aot"
                kind = "kwa"
                group = "compiled"
                status = "pending"
                reason = "pending (T17): kwa AOT compilation is not built yet"
                [[runtimes]]
                name = "kwa-register"
                kind = "kwa"
                group = "non_compiled"
                binary = "kwa-register"
                on_missing = "pending"
                reason = "kwa register bytecode (step 1) is not available yet"
                [[benchmarks]]
                name = "http-hello"
                kind = "http_load"
                module = "../guests/http_hello.wasm"
                load = { expected_body = "hello" }
            "#},
        )
        .unwrap();
        assert_eq!(suite.runtimes[0].status, DeclaredStatus::Pending);
        assert_eq!(suite.runtimes[0].group, Some(RuntimeGroup::Compiled));
        assert_eq!(suite.runtimes[1].on_missing, MissingStatus::Pending);
        assert_eq!(suite.benchmarks[0].kind, BenchmarkKind::HttpLoad);
        assert_eq!(
            suite.benchmarks[0].load.as_ref().unwrap().levels(),
            &LOAD_CONCURRENCY
        );
        assert!(suite.benchmarks[0].export.is_none());
    }

    #[test]
    fn n2n_suite_parses_from_toml_and_json() {
        let toml = parse(
            toml_path(),
            indoc! {r#"
                name = "n2n"
                [[runtimes]]
                name = "sh"
                kind = "cli"
                command = ["/bin/sh", "-c", "{args}"]
                [[benchmarks]]
                name = "echo"
                kind = "n2n"
                [benchmarks.n2n]
                transport = "stdio"
                command = ["/bin/echo-node", "--stdio"]
                count = 4
                concurrency = 2
                [[benchmarks.n2n.messages]]
                send = "ping\n"
                expect = "ping\n"
                match = "line"
            "#},
        )
        .unwrap();
        assert_eq!(toml.benchmarks[0].kind, BenchmarkKind::N2n);
        let n2n = toml.benchmarks[0].n2n.as_ref().unwrap();
        assert_eq!(n2n.transport, N2nTransport::Stdio);
        assert_eq!(n2n.count, 4);
        assert_eq!(n2n.concurrency, 2);
        assert_eq!(n2n.messages[0].match_mode, N2nMatch::Line);
        assert_eq!(
            n2n.messages[0].send,
            "ping
"
        );

        let json = parse(
            Path::new("suite.json"),
            r#"{
                "name": "n2n",
                "runtimes": [{"name": "sh", "kind": "cli", "command": ["/bin/sh", "-c", "{args}"]}],
                "benchmarks": [{
                    "name": "echo",
                    "kind": "n2n",
                    "n2n": {
                        "transport": "tcp",
                        "command": ["./node", "--listen", "{addr}"],
                        "messages": [{"send": "a\n", "expect": "a\n"}]
                    }
                }]
            }"#,
        )
        .unwrap();
        let n2n = json.benchmarks[0].n2n.as_ref().unwrap();
        assert_eq!(n2n.transport, N2nTransport::Tcp);
        assert_eq!(n2n.count, crate::n2n::N2N_DEFAULT_COUNT);
        assert_eq!(n2n.messages[0].match_mode, N2nMatch::Exact);
    }

    #[test]
    fn n2n_without_table_or_messages_is_invalid() {
        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                [[runtimes]]
                name = "sh"
                kind = "cli"
                command = ["/bin/sh", "-c", "{args}"]
                [[benchmarks]]
                name = "echo"
                kind = "n2n"
            "#},
        )
        .unwrap_err();
        assert!(err.to_string().contains("needs an `n2n` table"), "{err}");

        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                [[runtimes]]
                name = "sh"
                kind = "cli"
                command = ["/bin/sh", "-c", "{args}"]
                [[benchmarks]]
                name = "echo"
                kind = "n2n"
                n2n = { command = ["/bin/true"], messages = [] }
            "#},
        )
        .unwrap_err();
        assert!(err.to_string().contains("at least one message"), "{err}");
    }

    #[test]
    fn n2n_table_on_invoke_and_unknown_kind_are_rejected() {
        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                [[runtimes]]
                name = "sh"
                kind = "cli"
                command = ["/bin/sh", "-c", "{args}"]
                [[benchmarks]]
                name = "oops"
                n2n = { command = ["/bin/true"], messages = [{ send = "a", expect = "a" }] }
            "#},
        )
        .unwrap_err();
        assert!(err.to_string().contains("sets `n2n`"), "{err}");

        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                [[runtimes]]
                name = "sh"
                kind = "cli"
                command = ["/bin/sh", "-c", "{args}"]
                [[benchmarks]]
                name = "oops"
                kind = "command"
            "#},
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("command")
                || text.contains("unknown")
                || text.contains("unknown variant"),
            "{err}"
        );
    }

    #[test]
    fn http_load_without_module_is_invalid() {
        let err = parse(
            toml_path(),
            indoc! {r#"
                name = "x"
                [[runtimes]]
                name = "wasmtime"
                kind = "wasmtime"
                [[benchmarks]]
                name = "h"
                kind = "http_load"
            "#},
        )
        .unwrap_err();
        assert!(err.to_string().contains("needs `module`"), "{err}");
    }
}
