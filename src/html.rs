//! Renders a [`Report`] as one self-contained HTML page (inline CSS, no scripts, no network)
//! for people. The JSON report stays the source of truth; this is a view of it.

use std::fmt::Write as _;

use crate::config::Profile;
use crate::config::RuntimeGroup;
use crate::report::{Availability, CaseResult, CaseStatus, Report};
use crate::units::{bytes, duration, rate};

const STYLE: &str = "\
body{font:14px/1.45 system-ui,-apple-system,sans-serif;margin:2rem auto;max-width:1200px;\
padding:0 1rem;color:#1d2433;background:#fafbfc}\
h1{margin-bottom:.2rem}h2{margin-top:2rem;border-bottom:1px solid #dde;padding-bottom:.3rem}\
table{border-collapse:collapse;width:100%;margin:.6rem 0;background:#fff}\
th,td{border:1px solid #e3e6ee;padding:.3rem .5rem;text-align:right;vertical-align:top}\
th{background:#f0f2f7}td:first-child,th:first-child{text-align:left}\
.ok{color:#137333}.failed{color:#b3261e;font-weight:600}.skipped{color:#7a7f8c}\
.bar{background:#c9d7f8;height:.55rem;border-radius:3px}.muted{color:#7a7f8c}\
code{font:12px ui-monospace,monospace;word-break:break-all}dl{display:grid;\
grid-template-columns:max-content 1fr;gap:.2rem 1rem}dt{font-weight:600}dd{margin:0}";

/// The report as an HTML page.
pub fn render(report: &Report) -> String {
    let mut out = String::new();
    let title = escape(&report.suite.name);
    let _ = write!(
        out,
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>zbmk: {title}</title><style>{STYLE}</style></head><body>"
    );
    let _ = write!(
        out,
        "<h1>zbmk: {title}</h1><p class=\"muted\">profile <b>{}</b> · {} ok · {} failed · \
         {} pending · {} unavailable</p>",
        profile_name(report.suite.profile),
        report.totals.ok,
        report.totals.failed,
        report.totals.pending,
        report.totals.unavailable
    );
    if let Some(description) = &report.suite.description {
        let _ = write!(out, "<p>{}</p>", escape(description));
    }
    runtimes_table(&mut out, report);
    let mut names: Vec<&str> = Vec::new();
    for case in &report.cases {
        if !names.contains(&case.benchmark.as_str()) {
            names.push(&case.benchmark);
        }
    }
    for name in names {
        let cases: Vec<&CaseResult> = report
            .cases
            .iter()
            .filter(|case| case.benchmark == name)
            .collect();
        benchmark_table(&mut out, report, name, &cases);
    }
    provenance(&mut out, report);
    out.push_str("</body></html>\n");
    out
}

fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Server => "server (throughput, latency, CPU)",
        Profile::Mobile => "mobile/embedded (binary size, peak RSS, cold start)",
    }
}

fn runtimes_table(out: &mut String, report: &Report) {
    out.push_str(
        "<h2>Runtimes</h2><table><tr><th>Runtime</th><th>Status</th><th>Version</th>\
         <th>Binary size</th><th>Path</th><th>Note</th></tr>",
    );
    for runtime in &report.runtimes {
        let (class, status) = availability_label(runtime.status);
        let _ = write!(
            out,
            "<tr><td>{}{}</td><td class=\"{class}\">{status}</td><td>{}</td><td>{}</td>\
             <td><code>{}</code></td><td>{}</td></tr>",
            escape(&runtime.name),
            group_suffix(runtime.group),
            escape(runtime.version.as_deref().unwrap_or("—")),
            runtime
                .binary_size_bytes
                .map_or_else(|| "—".to_owned(), |size| bytes(size as f64)),
            escape(runtime.path.as_deref().unwrap_or(&runtime.program)),
            escape(runtime.note.as_deref().unwrap_or("")),
        );
    }
    out.push_str("</table>");
}

fn availability_label(status: Availability) -> (&'static str, &'static str) {
    match status {
        Availability::Ok => ("ok", "ok"),
        Availability::Pending => ("pending", "pending"),
        Availability::Unavailable => ("unavailable", "unavailable"),
    }
}

fn case_status_label(status: CaseStatus) -> (&'static str, &'static str) {
    match status {
        CaseStatus::Ok => ("ok", "ok"),
        CaseStatus::Failed => ("failed", "failed"),
        CaseStatus::Pending => ("pending", "pending"),
        CaseStatus::Unavailable => ("unavailable", "unavailable"),
    }
}

fn group_name(group: RuntimeGroup) -> &'static str {
    match group {
        RuntimeGroup::Compiled => "Compiled",
        RuntimeGroup::NonCompiled => "Non-compiled",
    }
}

fn group_suffix(group: Option<RuntimeGroup>) -> String {
    match group {
        Some(group) => format!(" <span class=\"muted\">({})</span>", group_name(group)),
        None => String::new(),
    }
}

fn benchmark_table(out: &mut String, report: &Report, name: &str, cases: &[&CaseResult]) {
    let _ = write!(out, "<h2>{}</h2><table>", escape(name));
    if cases
        .iter()
        .any(|case| runtime_group(report, case).is_some())
    {
        out.push_str("<tr><th></th>");
        let mut index = 0;
        while index < cases.len() {
            let group = runtime_group(report, cases[index]);
            let mut span = 1;
            while index + span < cases.len() && runtime_group(report, cases[index + span]) == group
            {
                span += 1;
            }
            let label = group.map(group_name).unwrap_or("");
            let _ = write!(
                out,
                "<th class=\"group\" colspan=\"{span}\">{}</th>",
                escape(label)
            );
            index += span;
        }
        out.push_str("</tr>");
    }
    out.push_str("<tr><th>Metric</th>");
    for case in cases {
        let _ = write!(
            out,
            "<th title=\"{}\">{}</th>",
            escape(&case.command.join(" ")),
            escape(&case.runtime)
        );
    }
    out.push_str("</tr>");

    emit_row(out, "Status", cases, |case| {
        let (class, status) = case_status_label(case.status);
        format!("<span class=\"{class}\">{status}</span>")
    });
    let has_load = cases
        .iter()
        .any(|case| case.load.is_some() || case.kind == crate::config::BenchmarkKind::HttpLoad);
    let has_n2n = cases
        .iter()
        .any(|case| case.n2n.is_some() || case.kind == crate::config::BenchmarkKind::N2n);
    if has_load {
        emit_load_rows(out, cases);
    } else if has_n2n {
        emit_n2n_rows(out, cases);
    } else {
        if report.suite.profile == Profile::Mobile {
            emit_cold_and_memory(out, cases);
        }
        emit_row(out, "Mean wall", cases, |case| {
            metric_cell(case, |m| duration(m.wall_ns.mean))
        });
        emit_row(out, "Median wall", cases, |case| {
            metric_cell(case, |m| duration(m.wall_ns.p50))
        });
        emit_row(out, "p95 wall", cases, |case| {
            metric_cell(case, |m| duration(m.wall_ns.p95))
        });
        emit_row(out, "p99 wall", cases, |case| {
            metric_cell(case, |m| duration(m.wall_ns.p99))
        });
        emit_row(out, "Wall stddev", cases, |case| {
            metric_cell(case, |m| duration(m.wall_ns.stddev))
        });
        emit_row(out, "Throughput", cases, |case| {
            metric_cell(case, |m| rate(m.throughput_per_s))
        });
        emit_row(out, "Mean CPU", cases, |case| {
            metric_cell(case, |m| format!("{:.2}%", m.cpu_percent.mean))
        });
        emit_row(out, "Mean cores", cases, |case| {
            metric_cell(case, |m| format!("{:.2}", m.cores_used_mean))
        });
        emit_row(out, "TTFB p50 (lower is better)", cases, |case| {
            metric_cell(case, |m| match &m.ttfb_ns {
                Some(summary) => duration(summary.p50),
                None => "—".to_owned(),
            })
        });
        emit_row(out, "TTFB p95", cases, |case| {
            metric_cell(case, |m| match &m.ttfb_ns {
                Some(summary) => duration(summary.p95),
                None => "—".to_owned(),
            })
        });
        emit_row(out, "TTFB p99", cases, |case| {
            metric_cell(case, |m| match &m.ttfb_ns {
                Some(summary) => duration(summary.p99),
                None => "—".to_owned(),
            })
        });
        if report.suite.profile == Profile::Server {
            emit_cold_and_memory(out, cases);
        }
    }
    out.push_str("</table>");
}

fn emit_cold_and_memory(out: &mut String, cases: &[&CaseResult]) {
    emit_row(out, "Cold start (wall)", cases, |case| {
        case.cold_start
            .map_or_else(|| note_or_dash(case), |run| duration(run.wall_ns as f64))
    });
    emit_row(out, "Cold TTFB (lower is better)", cases, |case| {
        case.cold_start
            .and_then(|run| run.ttfb_ns)
            .map_or_else(|| note_or_dash(case), |ns| duration(ns as f64))
    });
    emit_row(out, "Peak RSS p50", cases, |case| {
        metric_cell(case, |m| bytes(m.peak_rss_bytes.p50))
    });
    emit_row(out, "Peak RSS max", cases, |case| {
        metric_cell(case, |m| bytes(m.peak_rss_bytes.max))
    });
    emit_row(out, "Sampled RSS mean", cases, |case| {
        metric_cell(case, |m| {
            m.rss_sampled
                .map_or_else(|| "—".to_owned(), |s| bytes(s.mean_bytes))
        })
    });
}

fn runtime_group(report: &Report, case: &CaseResult) -> Option<RuntimeGroup> {
    report
        .runtimes
        .iter()
        .find(|runtime| runtime.name == case.runtime)
        .and_then(|runtime| runtime.group)
}

fn emit_row(
    out: &mut String,
    label: &str,
    cases: &[&CaseResult],
    cell: impl Fn(&CaseResult) -> String,
) {
    let _ = write!(out, "<tr><td>{}</td>", escape(label));
    for case in cases {
        let _ = write!(out, "<td>{}</td>", cell(case));
    }
    out.push_str("</tr>");
}

fn metric_cell(case: &CaseResult, show: impl Fn(&crate::report::Metrics) -> String) -> String {
    match &case.metrics {
        Some(metrics) => show(metrics),
        None => note_or_dash(case),
    }
}

fn note_or_dash(case: &CaseResult) -> String {
    escape(case.note.as_deref().unwrap_or("—"))
}

fn emit_load_rows(out: &mut String, cases: &[&CaseResult]) {
    let mut concurrencies: Vec<u32> = Vec::new();
    for case in cases {
        if let Some(load) = &case.load {
            for level in &load.levels {
                if !concurrencies.contains(&level.concurrency) {
                    concurrencies.push(level.concurrency);
                }
            }
        }
    }
    if concurrencies.is_empty() {
        // All configs pending/unavailable: still show the default levels as rows
        // so the table stays aligned, with the reason in every cell of the first row.
        emit_row(out, "Load", cases, note_or_dash);
        return;
    }
    for concurrency in concurrencies {
        let label_prefix = format!("c={concurrency} ");
        emit_row(out, &format!("{label_prefix}requests/s"), cases, |case| {
            load_cell(case, concurrency, |level| format!("{:.0}", level.rps))
        });
        emit_row(
            out,
            &format!("{label_prefix}request duration p50 (lower is better)"),
            cases,
            |case| {
                load_cell(case, concurrency, |level| {
                    level
                        .request_duration_or_latency()
                        .map(|summary| duration(summary.p50))
                        .unwrap_or_else(|| "—".to_owned())
                })
            },
        );
        emit_row(
            out,
            &format!("{label_prefix}request duration p95"),
            cases,
            |case| {
                load_cell(case, concurrency, |level| {
                    level
                        .request_duration_or_latency()
                        .map(|summary| duration(summary.p95))
                        .unwrap_or_else(|| "—".to_owned())
                })
            },
        );
        emit_row(
            out,
            &format!("{label_prefix}request duration p99"),
            cases,
            |case| {
                load_cell(case, concurrency, |level| {
                    level
                        .request_duration_or_latency()
                        .map(|summary| duration(summary.p99))
                        .unwrap_or_else(|| "—".to_owned())
                })
            },
        );
        emit_row(
            out,
            &format!("{label_prefix}request duration max"),
            cases,
            |case| {
                load_cell(case, concurrency, |level| {
                    level
                        .request_duration_or_latency()
                        .map(|summary| duration(summary.max))
                        .unwrap_or_else(|| "—".to_owned())
                })
            },
        );
        emit_row(
            out,
            &format!("{label_prefix}TTFB p50 (lower is better)"),
            cases,
            |case| {
                load_cell(case, concurrency, |level| {
                    level
                        .ttfb_ns
                        .map(|summary| duration(summary.p50))
                        .unwrap_or_else(|| "—".to_owned())
                })
            },
        );
        emit_row(out, &format!("{label_prefix}TTFB p95"), cases, |case| {
            load_cell(case, concurrency, |level| {
                level
                    .ttfb_ns
                    .map(|summary| duration(summary.p95))
                    .unwrap_or_else(|| "—".to_owned())
            })
        });
        emit_row(out, &format!("{label_prefix}TTFB p99"), cases, |case| {
            load_cell(case, concurrency, |level| {
                level
                    .ttfb_ns
                    .map(|summary| duration(summary.p99))
                    .unwrap_or_else(|| "—".to_owned())
            })
        });
        emit_row(out, &format!("{label_prefix}peak RSS"), cases, |case| {
            load_cell(case, concurrency, |level| {
                bytes(level.peak_rss_bytes as f64)
            })
        });
    }
    emit_row(out, "Cold TTFB (lower is better)", cases, |case| {
        case.load
            .as_ref()
            .and_then(|load| load.cold_ttfb_ns)
            .map_or_else(|| note_or_dash(case), |ns| duration(ns as f64))
    });
}

fn emit_n2n_rows(out: &mut String, cases: &[&CaseResult]) {
    emit_row(out, "Transport", cases, |case| {
        case.n2n
            .as_ref()
            .map(|n2n| escape(&n2n.transport))
            .unwrap_or_else(|| note_or_dash(case))
    });
    emit_row(out, "Correctness", cases, |case| {
        case.n2n
            .as_ref()
            .map(|n2n| format!("{:.3}", n2n.correctness_ratio))
            .unwrap_or_else(|| "—".to_owned())
    });
    emit_row(out, "ok / mismatch / timeout / failed", cases, |case| {
        case.n2n
            .as_ref()
            .map(|n2n| format!("{}/{}/{}/{}", n2n.ok, n2n.mismatch, n2n.timeout, n2n.failed))
            .unwrap_or_else(|| "—".to_owned())
    });
    emit_row(out, "Exchange p50 (lower is better)", cases, |case| {
        case.n2n
            .as_ref()
            .and_then(|n2n| n2n.exchange_ns)
            .map(|s| duration(s.p50))
            .unwrap_or_else(|| "—".to_owned())
    });
    emit_row(out, "Exchange p95", cases, |case| {
        case.n2n
            .as_ref()
            .and_then(|n2n| n2n.exchange_ns)
            .map(|s| duration(s.p95))
            .unwrap_or_else(|| "—".to_owned())
    });
    emit_row(out, "Exchange p99", cases, |case| {
        case.n2n
            .as_ref()
            .and_then(|n2n| n2n.exchange_ns)
            .map(|s| duration(s.p99))
            .unwrap_or_else(|| "—".to_owned())
    });
    emit_row(out, "Exchange max", cases, |case| {
        case.n2n
            .as_ref()
            .and_then(|n2n| n2n.exchange_ns)
            .map(|s| duration(s.max))
            .unwrap_or_else(|| "—".to_owned())
    });
}

fn load_cell(
    case: &CaseResult,
    concurrency: u32,
    show: impl Fn(&crate::report::LoadLevel) -> String,
) -> String {
    match &case.load {
        Some(load) => load
            .levels
            .iter()
            .find(|level| level.concurrency == concurrency)
            .map_or_else(|| "—".to_owned(), show),
        None => note_or_dash(case),
    }
}

fn provenance(out: &mut String, report: &Report) {
    let host = &report.host;
    let build = &report.zbmk;
    out.push_str("<h2>Provenance</h2><dl>");
    let rows = [
        (
            "Suite file",
            format!("{} (sha256 {})", report.suite.path, report.suite.sha256),
        ),
        (
            "Host",
            format!(
                "{} {} · kernel {} · {} · {} · {} physical / {} logical cores · {} RAM",
                host.os,
                host.os_version,
                host.kernel,
                host.arch,
                host.cpu_brand,
                host.physical_cores
                    .map_or_else(|| "?".to_owned(), |n| n.to_string()),
                host.logical_cores
                    .map_or_else(|| "?".to_owned(), |n| n.to_string()),
                bytes(host.total_memory_bytes as f64)
            ),
        ),
        (
            "zbmk",
            format!(
                "{} · {} · {} · profile {} · RUSTFLAGS \"{}\"",
                build.version, build.rustc, build.target, build.profile, build.rustflags
            ),
        ),
    ];
    for (key, value) in rows {
        let _ = write!(
            out,
            "<dt>{key}</dt><dd><code>{}</code></dd>",
            escape(&value)
        );
    }
    for tool in &report.tools {
        let _ = write!(
            out,
            "<dt>{}</dt><dd><code>{}</code></dd>",
            escape(&tool.name),
            escape(tool.version.as_deref().unwrap_or("not found"))
        );
    }
    for (name, value) in &report.env {
        let _ = write!(
            out,
            "<dt>${}</dt><dd><code>{}</code></dd>",
            escape(name),
            escape(value.as_deref().unwrap_or("(unset)"))
        );
    }
    let mut modules: Vec<(&str, &str)> = report
        .cases
        .iter()
        .filter_map(|case| Some((case.module.as_deref()?, case.module_sha256.as_deref()?)))
        .collect();
    modules.sort_unstable();
    modules.dedup();
    for (module, sha) in modules {
        let _ = write!(
            out,
            "<dt>Module</dt><dd><code>{} sha256 {}</code></dd>",
            escape(module),
            escape(sha)
        );
    }
    for runtime in &report.runtimes {
        if let Some(sha) = &runtime.binary_sha256 {
            let _ = write!(
                out,
                "<dt>{}</dt><dd><code>binary sha256 {}</code></dd>",
                escape(&runtime.name),
                escape(sha)
            );
        }
    }
    out.push_str("</dl>");
}

/// Escapes text for HTML element content and attribute values.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_neutralizes_markup() {
        assert_eq!(
            escape(r#"<a href="x">&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
        );
    }

    fn example_report() -> Report {
        use crate::config::{Profile, RunSettings, RuntimeGroup, RuntimeKind};
        use crate::provenance::{BuildInfo, HostInfo};
        use crate::report::{CaseResult, CaseStatus, Report, RuntimeInfo, SuiteInfo, Totals};
        use std::collections::BTreeMap;

        Report {
            format_version: 5,
            suite: SuiteInfo {
                name: "four".into(),
                description: None,
                profile: Profile::Server,
                path: "suites/four-engines.toml".into(),
                sha256: "abc".into(),
            },
            started_unix_ms: 0,
            finished_unix_ms: 0,
            zbmk: BuildInfo {
                version: "0.1.0".into(),
                rustc: "rustc".into(),
                target: "aarch64-apple-darwin".into(),
                profile: "debug".into(),
                rustflags: String::new(),
            },
            host: HostInfo {
                os: "macos".into(),
                os_version: "1".into(),
                kernel: "1".into(),
                arch: "arm64".into(),
                cpu_brand: "test".into(),
                physical_cores: Some(1),
                logical_cores: Some(1),
                total_memory_bytes: 1,
            },
            env: BTreeMap::new(),
            tools: Vec::new(),
            runtimes: vec![
                RuntimeInfo {
                    name: "wasmtime-aot".into(),
                    kind: RuntimeKind::Wasmtime,
                    program: "wasmtime".into(),
                    path: None,
                    status: Availability::Ok,
                    group: Some(RuntimeGroup::Compiled),
                    note: None,
                    version: None,
                    binary_sha256: None,
                    binary_size_bytes: None,
                },
                RuntimeInfo {
                    name: "kwa-aot".into(),
                    kind: RuntimeKind::Kwa,
                    program: "kwa".into(),
                    path: None,
                    status: Availability::Pending,
                    group: Some(RuntimeGroup::Compiled),
                    note: Some("pending (T17): kwa AOT compilation is not built yet".into()),
                    version: None,
                    binary_sha256: None,
                    binary_size_bytes: None,
                },
            ],
            cases: vec![
                CaseResult {
                    benchmark: "fib-30".into(),
                    runtime: "wasmtime-aot".into(),
                    kind: crate::config::BenchmarkKind::Invoke,
                    status: CaseStatus::Ok,
                    note: None,
                    command: Vec::new(),
                    module: None,
                    module_sha256: None,
                    settings: RunSettings::default(),
                    cold_start: None,
                    metrics: None,
                    runs: Vec::new(),
                    load: None,
                    n2n: None,
                },
                CaseResult {
                    benchmark: "fib-30".into(),
                    runtime: "kwa-aot".into(),
                    kind: crate::config::BenchmarkKind::Invoke,
                    status: CaseStatus::Pending,
                    note: Some("pending (T17): kwa AOT compilation is not built yet".into()),
                    command: Vec::new(),
                    module: None,
                    module_sha256: None,
                    settings: RunSettings::default(),
                    cold_start: None,
                    metrics: None,
                    runs: Vec::new(),
                    load: None,
                    n2n: None,
                },
            ],
            totals: Totals {
                ok: 1,
                failed: 0,
                pending: 1,
                unavailable: 0,
            },
        }
    }

    #[test]
    fn invoke_profile_orders_documented_metrics() {
        let mut report = example_report();
        const ONE_MS_NS: u64 = 1_000_000;
        const ONE_KIB: u64 = 1024;
        let run = crate::measure::Measurement {
            wall_ns: ONE_MS_NS,
            rss_samples: vec![ONE_KIB],
            ..Default::default()
        };
        report.cases[0].metrics = crate::runner::metrics(&[run], None);
        let server = render(&report);
        assert!(server.contains("<td>Throughput</td><td>1.00k/s</td>"));
        assert!(server.find("Mean wall").unwrap() < server.find("Cold start (wall)").unwrap());
        report.suite.profile = Profile::Mobile;
        let mobile = render(&report);
        assert!(mobile.contains("<td>Sampled RSS mean</td><td>1.0 KiB</td>"));
        assert!(mobile.find("Cold start (wall)").unwrap() < mobile.find("Mean wall").unwrap());
    }

    #[test]
    fn comparison_table_lists_every_runtime_including_pending() {
        let report = example_report();
        let html = render(&report);
        assert!(html.contains("wasmtime-aot"), "{html}");
        assert!(html.contains("kwa-aot"), "{html}");
        assert!(html.contains("pending (T17)"), "{html}");
        assert!(html.contains("Compiled"), "{html}");
        assert!(html.contains("pending"), "{html}");
    }
}
