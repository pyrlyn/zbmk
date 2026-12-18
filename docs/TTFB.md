---
title: "Time to first response (TTFB)"
tags:
  - zbmk
  - reference
---

# Time to first response (TTFB)

TTFB is the time from the start of a run or request to the first byte of the
response. **Lower is better.** It is reported next to, and is distinct from,
total wall time (process spawn to exit) and full HTTP request duration
(request write to the last response byte).

Percentiles (p50, p95, p99) use the same method as the other zbmk summaries:
sort the samples, then linearly interpolate between ranks, with
`rank = (p / 100) * (n - 1)` (the default method in spreadsheets and NumPy).
See `src/stats.rs`.

Report `format_version` is 5. TTFB first appeared in version 3.
In JSON the field is `ttfb_ns` (nanoseconds).
A `null` value means that run or window produced no first byte (empty stdout,
or no successful HTTP request). Schema: `schema/zbmk-report.schema.json`.

## Function-call / invoke cases

Clock start: the `Instant` taken just before `Command::spawn`.

Clock end: the moment the first byte appears on the child's **stdout**
(stderr does not count). The reader thread records this from the same
monotonic clock.

Reported:

- `metrics.ttfb_ns` — p50 / p95 / p99 (and min, max, mean, stddev) over
  measured runs that wrote at least one stdout byte
- `cold_start.ttfb_ns` — the cold-start run only: spawn to first result byte,
  with nothing warm
- `runs[].ttfb_ns` — each measured run

`metrics.wall_ns` remains spawn-to-`wait4` and is not a substitute for TTFB.

## HTTP load cases

Clock start, per request:

- a **new connection**: just before `connect`
- a **keep-alive** reuse: just before the request is written

Clock end: the first byte of the HTTP response (the first `read` that returns
a non-zero length), before the rest of the headers or body is parsed.

Reported:

- `load.cold_ttfb_ns` — one request on a fresh connection, issued after the
  server is accepting TCP and **before** the warm-up. This is the cold
  first-request TTFB. It does not include guest process start; the server is
  already listening.
- `load.levels[].ttfb_ns` — p50 / p95 / p99 of TTFB over successful requests
  in that concurrency level's measured window (warm-up is not included)

Full request duration stays in `load.levels[].latency_ns` (request write to
the last byte of the response) and is not TTFB.

## Human reports

The HTML table adds TTFB p50 / p95 / p99 rows labelled as lower-is-better,
plus a Cold TTFB row. The text summary has a `cold TTFB` column for invoke
cases and a load table with TTFB p50 / p99 (and the cold TTFB next to the
first concurrency row).
