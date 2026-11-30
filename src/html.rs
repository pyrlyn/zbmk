//! Renders a [`Report`] as one self-contained HTML page (inline CSS, no scripts, no network)
//! for people. The JSON report stays the source of truth; this is a view of it.

use std::fmt::Write as _;

use crate::config::Profile;
use crate::report::{Availability, CaseResult, CaseStatus, Report};
use crate::units::{bytes, duration, rate};

const PERCENT: f64 = 100.0;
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
         {} skipped</p>",
        profile_name(report.suite.profile),
        report.totals.ok,
        report.totals.failed,
        report.totals.skipped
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
        benchmark_table(&mut out, report.suite.profile, name, &cases);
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
        let (class, status) = match runtime.status {
            Availability::Available => ("ok", "available"),
            Availability::Skipped => ("skipped", "skipped"),
        };
        let _ = write!(
            out,
            "<tr><td>{}</td><td class=\"{class}\">{status}</td><td>{}</td><td>{}</td>\
             <td><code>{}</code></td><td>{}</td></tr>",
            escape(&runtime.name),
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

fn benchmark_table(out: &mut String, profile: Profile, name: &str, cases: &[&CaseResult]) {
    let fastest = cases
        .iter()
        .filter_map(|case| case.metrics.as_ref().map(|m| m.wall_ns.mean))
        .fold(f64::INFINITY, f64::min);
    let _ = write!(
        out,
        "<h2>{}</h2><table><tr><th>Runtime</th><th>Status</th>",
        escape(name)
    );
    let headers: &[&str] = match profile {
        Profile::Server => &[
            "Mean",
            "p50",
            "p95",
            "p99",
            "Stddev",
            "Throughput",
            "CPU %",
            "Cores",
            "Peak RSS",
            "Cold start",
            "Relative",
        ],
        Profile::Mobile => &[
            "Cold start",
            "Peak RSS (p50)",
            "Peak RSS (max)",
            "Sampled RSS (mean)",
            "Mean",
            "p95",
            "CPU %",
            "Relative",
        ],
    };
    for header in headers {
        let _ = write!(out, "<th>{header}</th>");
    }
    out.push_str("</tr>");
    for case in cases {
        let (class, status) = match case.status {
            CaseStatus::Ok => ("ok", "ok"),
            CaseStatus::Failed => ("failed", "failed"),
            CaseStatus::Skipped => ("skipped", "skipped"),
        };
        let _ = write!(
            out,
            "<tr><td title=\"{}\">{}</td><td class=\"{class}\">{status}</td>",
            escape(&case.command.join(" ")),
            escape(&case.runtime)
        );
        let cold = case
            .cold_start
            .map_or_else(|| "—".to_owned(), |run| duration(run.wall_ns as f64));
        match &case.metrics {
            Some(m) => {
                let width = if m.wall_ns.mean > 0.0 {
                    (fastest / m.wall_ns.mean * PERCENT).clamp(1.0, PERCENT)
                } else {
                    PERCENT
                };
                let relative = format!(
                    "<div class=\"bar\" style=\"width:{width:.0}%\"></div>{:.2}×",
                    m.wall_ns.mean / fastest
                );
                let cells: Vec<String> = match profile {
                    Profile::Server => vec![
                        duration(m.wall_ns.mean),
                        duration(m.wall_ns.p50),
                        duration(m.wall_ns.p95),
                        duration(m.wall_ns.p99),
                        duration(m.wall_ns.stddev),
                        rate(m.throughput_per_s),
                        format!("{:.0}", m.cpu_percent.mean),
                        format!("{:.2}", m.cores_used_mean),
                        bytes(m.peak_rss_bytes.max),
                        cold,
                        relative,
                    ],
                    Profile::Mobile => vec![
                        cold,
                        bytes(m.peak_rss_bytes.p50),
                        bytes(m.peak_rss_bytes.max),
                        m.rss_sampled
                            .map_or_else(|| "—".to_owned(), |s| bytes(s.mean_bytes)),
                        duration(m.wall_ns.mean),
                        duration(m.wall_ns.p95),
                        format!("{:.0}", m.cpu_percent.mean),
                        relative,
                    ],
                };
                for cell in cells {
                    let _ = write!(out, "<td>{cell}</td>");
                }
            }
            None => {
                let _ = write!(
                    out,
                    "<td colspan=\"{}\" style=\"text-align:left\">{}</td>",
                    headers.len(),
                    escape(case.note.as_deref().unwrap_or(""))
                );
            }
        }
        out.push_str("</tr>");
    }
    out.push_str("</table>");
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
}
