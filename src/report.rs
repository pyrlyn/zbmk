//! The result document: the types serialized to JSON for agents and rendered to HTML for
//! people. A JSON Schema of this document is generated from the same types.

use std::collections::BTreeMap;

use schemars::{JsonSchema, schema_for};
use serde::Serialize;

use crate::config::{Profile, RunSettings, RuntimeKind};
use crate::error::{Error, Result};
use crate::provenance::{BuildInfo, HostInfo};
use crate::stats::Summary;

/// Version of the report layout; bumped on an incompatible change.
pub const REPORT_FORMAT_VERSION: u32 = 1;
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

/// Whether a runtime could be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Skipped,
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
    /// Why it was skipped, or a caveat (for example a shim whose size is not the runtime's).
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
    /// Not run: the runtime is missing or cannot run this benchmark.
    Skipped,
}

/// One benchmark on one runtime.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CaseResult {
    pub benchmark: String,
    pub runtime: String,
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
    pub skipped: usize,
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
    fn committed_report_schema_is_current() {
        let fresh = schema_text(&report_schema().unwrap()).unwrap();
        assert_eq!(
            fresh, COMMITTED_SCHEMA,
            "run `cargo run -- schema --report --write {REPORT_SCHEMA_PATH}`"
        );
    }
}
