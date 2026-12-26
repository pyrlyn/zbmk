---
title: Overview
tags:
  - zbmk
  - overview
---

# Overview

zbmk is a benchmark framework for any command-line program. A suite file lists runtimes (the
programs under test) and benchmarks (what each program is asked to do). zbmk runs every
benchmark on every runtime, checks that each run produced the expected answer, measures time,
CPU and memory, records what produced the numbers, and writes two reports: HTML for people and
JSON for tools.

It is one Rust package (`zbmk`, version `0.1.0` in [`Cargo.toml`](../Cargo.toml)) with a
library crate and a `zbmk` binary. It is not published to crates.io (`publish = false`).

## Who it is for

- People comparing command-line tools or Wasm runtimes side by side. Suites are TOML with
  comments, and the HTML report puts runtimes in columns.
- Automated callers. Suites can be strict JSON validated against a JSON Schema, `--quiet`
  prints only the report paths, and the JSON report has its own schema.

## What works today

- Four commands: `run`, `validate`, `init` and `schema`. See [[Usage]].
- Three benchmark kinds:
  - `invoke` (the default): one process per run, as a cold-start run, unmeasured warm-ups and
    measured runs.
  - `http_load`: a server process under sustained HTTP load at several concurrency levels.
    See [[HTTP_LOAD]].
  - `n2n`: a node that exchanges scripted messages with a peer over TCP or stdio. See [[N2N]].
- Six runtime kinds: `cli` (any program, from a command template) and built-in adapters for
  the `wasmtime`, `wasmer`, `wasm3`, `wasmedge` and `kwa` command lines.
- Metrics: wall clock, user and system CPU, OS-reported peak RSS, sampled RSS, cold start,
  time to first response ([[TTFB]]), throughput and runtime binary size, summarized as min,
  max, mean, sample standard deviation, p50, p95 and p99.
- Verification of every run against the expected exit code, stdout and stderr.
- Provenance in every report: hashes of the suite, guest modules and runtime binaries, tool
  and runtime versions, selected environment variables, the host and the zbmk build.
- Linux, macOS on Apple Silicon and Windows. CI builds and tests all three.

## Limits

The README lists the limits of the first version in
[`README.md`](../README.md#limitations-first-version). The main ones:

- Each invoke run is a new process, so the measured time includes process start and module
  load. There is no in-process (embedding API) mode.
- There is no statistical comparison between runtimes and no history across reports.
- Only the `wasmtime` kind has a default HTTP serve command; another runtime serves only when
  its `serve_args` are set. The example suite marks the kwa configurations as `unavailable` or
  `pending` for the HTTP case.
- The committed sample reports in [`docs/sample/`](sample) are `format_version` 1, while the
  current report schema is `format_version` 5.

## Related pyrlyn projects

zbmk has no build-time dependency on another pyrlyn repository. The links are at the edges:

| Project | Relation |
| --- | --- |
| [pyrlyn/kwa](https://github.com/pyrlyn/kwa) | A Wasm runtime with a built-in adapter (`kind = "kwa"`), used in the example suites when its binary is available. |
| [pyrlyn/benchcharts](https://github.com/pyrlyn/benchcharts) | Reads the JSON report and draws charts. zbmk itself draws none. |
| [pyrlyn/homebrew-tap](https://github.com/pyrlyn/homebrew-tap), [pyrlyn/ketch-registry](https://github.com/pyrlyn/ketch-registry) | Where the install entries live after a release. See [[release]]. |
| [pyrlyn/.github](https://github.com/pyrlyn/.github) | Source of the shared Renovate configuration that [`renovate.json`](../renovate.json) extends. |

## Where to go next

- [[Usage]] to run a suite.
- [[Architecture]] and [[Modules]] to read the code.
- [[Build]] to build and test.
