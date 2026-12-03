//! The result document: the types serialized to JSON for agents and rendered to HTML for
//! people. A JSON Schema of this document is generated from the same types.

use std::collections::BTreeMap;

use schemars::{JsonSchema, schema_for};
use serde::Serialize;

use crate::config::{BenchmarkKind, Profile, RunSettings, RuntimeGroup, RuntimeKind};
use crate::error::{Error, Result};
use crate::provenance::{BuildInfo, HostInfo};
use crate::stats::Summary;

/// Version of the report layout; bumped on an incompatible change.
pub const REPORT_FORMAT_VERSION: u32 = 5;
/// `$id` written into the generated report schema.
pub const REPORT_SCHEMA_ID: &str =
    "https://raw.githubusercontent.com/pyrlyn/zbmk/main/schema/zbmk-report.schema.json";
/// Repository path of the committed report schema.
pub const REPORT_SCHEMA_PATH: &str = "schema/zbmk-report.schema.json";

/// One benchmark run of a whole suite.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[schemars(title = "zbmk report")]
pub struct Report {
    pub format_version: u32,
    pub suite: SuiteInfo,
    pub started_unix_ms: u64,
    pub finished_unix_ms: u64,
    pub zbmk: BuildInfo,
    pub host: HostInfo,
    /// Values of the suite's `record_env` variables; `null` when unset.
    pub env: BTreeMap<String, Option<String>>,
    pub tools: Vec<ToolInfo>,
    pub runtimes: Vec<RuntimeInfo>,
    pub cases: Vec<CaseResult>,
    pub totals: Totals,
}

/// The suite and its source file.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SuiteInfo {
    pub name: String,
    pub description: Option<String>,
    pub profile: Profile,
    pub path: String,
    pub sha256: String,
}

/// A recorded tool version.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolInfo {
    pub name: String,
    pub command: Vec<String>,
    /// `null` when the tool is missing or the probe failed.
    pub version: Option<String>,
}

/// Whether a runtime could be used. Always written for every configured runtime; a
/// config is never silently omitted from the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    /// Present and usable on this machine.
    Ok,
    /// Expected, but not implemented yet (for example kwa AOT / T17).
    Pending,
    /// Not usable here (missing binary, missing target, missing WASI, ...).
    Unavailable,
}

/// A runtime and what identifies it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RuntimeInfo {
    pub name: String,
    pub kind: RuntimeKind,
    /// As written in the suite.
    pub program: String,
    /// Resolved executable.
    pub path: Option<String>,
    pub status: Availability,
    /// Column group in comparison tables, when the suite set one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<RuntimeGroup>,
    /// Why it is pending or unavailable, or a caveat (for example a shim whose size is not the runtime's).
    pub note: Option<String>,
    pub version: Option<String>,
    pub binary_sha256: Option<String>,
    /// Size of the executable, or of `size_path` when set.
    pub binary_size_bytes: Option<u64>,
}

/// Outcome of one benchmark on one runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    /// Every run produced the expected output.
    Ok,
    /// A run failed verification, timed out or could not start.
    Failed,
    /// Not run: the runtime or this case is not implemented yet.
    Pending,
    /// Not run: the runtime or this case cannot be used on this machine.
    Unavailable,
}

/// One benchmark on one runtime.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CaseResult {
    pub benchmark: String,
    pub runtime: String,
    /// `invoke`, `http_load`, or `n2n`. Lets a report consumer know which metric
    /// block is meaningful; fields of other kinds are omitted or `null`.
    pub kind: BenchmarkKind,
    pub status: CaseStatus,
    pub note: Option<String>,
    /// Full command line, program first.
    pub command: Vec<String>,
    pub module: Option<String>,
    pub module_sha256: Option<String>,
    pub settings: RunSettings,
    /// The first invocation: process start to exit with nothing warm. Not in `metrics`.
    pub cold_start: Option<RunRecord>,
    /// Statistics over the measured runs; present when the case is `ok`.
    pub metrics: Option<Metrics>,
    /// Every measured run.
    pub runs: Vec<RunRecord>,
    /// Sustained-load results; present for a successful `http_load` case.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load: Option<LoadResult>,
    /// Node-to-node results; present for a successful `n2n` case. Invoke and
    /// HTTP fields stay absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n2n: Option<N2nResult>,
}

/// Result of a `kind = "n2n"` case. Lower exchange times are better.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct N2nResult {
    pub transport: String,
    pub concurrency: u32,
    /// Times the message list was played on each connection.
    pub count: u32,
    /// `ok + mismatch + timeout + failed`.
    pub exchanges: u64,
    pub ok: u64,
    pub mismatch: u64,
    pub timeout: u64,
    /// Connect/IO/crash errors that are not a clean timeout or a payload mismatch.
    pub failed: u64,
    /// `ok / exchanges`. 1.0 means every exchange matched.
    pub correctness_ratio: f64,
    /// Round-trip time from send to a complete matching reply, over `ok`
    /// exchanges. Lower is better. Includes p50, p95, p99 and `max`.
    /// `null` when no exchange succeeded.
    pub exchange_ns: Option<crate::stats::Summary>,
}

/// Sustained HTTP load against one runtime.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LoadResult {
    /// URL that was requested, for example `http://127.0.0.1:8080/`.
    pub url: String,
    /// Time to first byte of the first HTTP request after the server was accepting
    /// connections, including that request's TCP connect. Measured once, before
    /// warm-up. Lower is better. `null` when the cold request could not be made.
    pub cold_ttfb_ns: Option<u64>,
    /// One entry per concurrency level, in suite order.
    pub levels: Vec<LoadLevel>,
}

/// One concurrency level of an HTTP load.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LoadLevel {
    pub concurrency: u32,
    /// Actual measurement window, in milliseconds.
    pub duration_ms: u64,
    pub requests: u64,
    pub ok: u64,
    pub failed: u64,
    pub rps: f64,
    /// Full request duration (write of the request to the last byte of the
    /// response) over successful requests in the measured window. Lower is better.
    /// Same data as `request_duration_ns`. `null` when no request succeeded.
    pub latency_ns: Option<crate::stats::Summary>,
    /// Full request duration over successful requests in the measured window,
    /// HTTP cases only (not present on invoke cases). Lower is better.
    /// p50 / p95 / p99 and `max` (the single longest request). `null` when no
    /// request succeeded.
    pub request_duration_ns: Option<crate::stats::Summary>,
    /// Time to first response byte, from connect start (new connection) or request
    /// write start (keep-alive), over successful requests in the measured window.
    /// Lower is better. `null` when no request succeeded.
    pub ttfb_ns: Option<crate::stats::Summary>,
    /// Peak RSS of the server process during this level, in bytes.
    pub peak_rss_bytes: u64,
}

impl LoadLevel {
    /// Request duration summary; prefers `request_duration_ns`, falls back to `latency_ns`.
    pub fn request_duration_or_latency(&self) -> Option<crate::stats::Summary> {
        self.request_duration_ns.or(self.latency_ns)
    }
}

/// Raw numbers of one run.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub struct RunRecord {
    pub wall_ns: u64,
    pub user_cpu_ns: u64,
    pub sys_cpu_ns: u64,
    /// (user + sys) / wall × 100; above 100 on more than one core.
    pub cpu_percent: f64,
    /// OS-reported peak RSS (`ru_maxrss`).
    pub peak_rss_bytes: u64,
    pub rss_samples: usize,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// Nanoseconds from process spawn to the first stdout byte. Lower is better.
    /// `null` when this run wrote nothing to stdout.
    pub ttfb_ns: Option<u64>,
}

/// Statistics over the measured runs of a case.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Metrics {
    /// Latency: wall clock per run.
    pub wall_ns: Summary,
    pub user_cpu_ns: Summary,
    pub sys_cpu_ns: Summary,
    pub cpu_percent: Summary,
    /// Mean of (user + sys) / wall: average busy cores.
    pub cores_used_mean: f64,
    /// OS-reported peak RSS per run.
    pub peak_rss_bytes: Summary,
    /// Over every RSS sample of every measured run; `null` when runs were too short to sample.
    pub rss_sampled: Option<RssSampled>,
    /// Units of work per run (`ops_per_run`, or 1 run).
    pub ops_per_run: u64,
    /// `ops_per_run` / mean wall seconds.
    pub throughput_per_s: f64,
    /// Time to first stdout byte over measured runs that produced stdout.
    /// Lower is better. Distinct from `wall_ns` (spawn to exit). `null` when no
    /// measured run wrote to stdout.
    pub ttfb_ns: Option<Summary>,
}

/// Minimum, maximum and mean of the RSS samples.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub struct RssSampled {
    pub count: usize,
    pub min_bytes: u64,
    pub max_bytes: u64,
    pub mean_bytes: f64,
}

/// Case counts by status.
#[derive(Debug, Clone, Copy, Default, Serialize, JsonSchema)]
pub struct Totals {
    pub ok: usize,
    pub failed: usize,
    pub pending: usize,
    pub unavailable: usize,
}

impl Report {
    /// The report as pretty JSON.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map(|text| text + "\n")
            .map_err(Error::Serialize)
    }
}

/// The report JSON Schema, generated from [`Report`].
pub fn report_schema() -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(schema_for!(Report)).map_err(Error::Serialize)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("$id".to_owned(), REPORT_SCHEMA_ID.into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema_text;

    const COMMITTED_SCHEMA: &str = include_str!("../schema/zbmk-report.schema.json");

    #[test]
    fn report_guides_identify_the_current_format() {
        let version = format!("Report `format_version` is {REPORT_FORMAT_VERSION}");
        for guide in [
            include_str!("../docs/TTFB.md"),
            include_str!("../docs/N2N.md"),
        ] {
            assert!(guide.contains(&version), "missing {version}");
        }
    }

    #[test]
    fn committed_report_schema_is_current() {
        let fresh = schema_text(&report_schema().unwrap()).unwrap();
        assert!(
            !fresh.contains('\r'),
            "schema_text must use Unix newlines so the committed file stays stable"
        );
        assert_eq!(
            crate::config::normalize_newlines(&fresh),
            crate::config::normalize_newlines(COMMITTED_SCHEMA),
            "run `cargo run -- schema --report --write {REPORT_SCHEMA_PATH}`"
        );
    }
}
