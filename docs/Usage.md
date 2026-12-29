---
title: Usage
tags:
  - zbmk
  - guide
---

# Usage

This note is the short path from nothing to a report. The complete reference, including every
metric and the limitations, is [`README.md`](../README.md).

## Install

No published binary is available yet. [Get the source on GitHub](https://github.com/pyrlyn/zbmk), then build from a clone:

```sh
mise install
mise exec -- cargo build
target/debug/zbmk --version
```

Future pre-built archives and the Homebrew, mise and ketch installation commands are described in [[release]]. They require a published release and, where applicable, a verified package entry. See [[Status]] for availability.

## Commands

| Command | What it does |
| --- | --- |
| `zbmk run <suite>` | Runs a suite and writes the reports. |
| `zbmk validate <suite>` | Parses and validates a suite without running it. |
| `zbmk init [PATH]` | Builds a suite file by asking questions on stdin. `PATH` defaults to `suite.toml`; a `.json` path gets the JSON format. An existing file is not overwritten. |
| `zbmk schema [--report] [--write FILE]` | Prints or writes the JSON Schema of suites, or of reports with `--report`. |

Options of `zbmk run`:

| Option | Meaning |
| --- | --- |
| `-o`, `--out DIR` | Directory for the reports. Default `zbmk-out`. |
| `--format json,html` | Report formats to write. Default both. |
| `--runtime NAME` | Only this runtime. Repeatable. |
| `--bench NAME` | Only this benchmark. Repeatable. |
| `--bin NAME=PATH` | Use this executable for a runtime, replacing the suite's `binary`. A relative `PATH` is resolved against the working directory, not the suite file. Repeatable. |
| `--runs N` | Measured runs for every benchmark, overriding the suite. |
| `--warmups N` | Warm-up runs for every benchmark, overriding the suite. |
| `--quiet` | Print only the report paths, one per line. |

A `--runtime`, `--bench` or `--bin` name that is not in the suite is an error.

Exit codes:

| Code | Meaning |
| --- | --- |
| `0` | No case failed. Skipped runtimes do not count as failures. |
| `1` | Invalid suite, invalid run settings, failed case, timeout or other execution error. |
| `2` | Command-line syntax or argument error. |

## A first suite

[`suites/cli.toml`](../suites/cli.toml) needs only a shell. It defines one `cli` runtime and
two benchmarks:

```toml
name = "cli"
description = "Plain CLI programs: no Wasm involved"
profile = "server"

[defaults]
warmups = 1
runs = 5

[[runtimes]]
name = "sh"
kind = "cli"
command = ["/bin/sh", "-c", "{args}"]
version_args = []    # /bin/sh has no portable version flag

[[benchmarks]]
name = "count-100k"
args = ["i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done; echo $i"]
ops_per_run = 100000
expect = { stdout = "100000" }

[[benchmarks]]
name = "stderr-check"
args = ["echo oops >&2; exit 3"]
expect = { stderr = "oops", exit_code = 3 }
```

```sh
target/debug/zbmk validate suites/cli.toml
target/debug/zbmk run suites/cli.toml
```

The reports are written to `zbmk-out/<suite>-<unix-ms>.json` and `.html`.

## Writing a suite

A suite is TOML (`.toml`) or JSON (`.json`); both describe the same structure and any other
extension is rejected. Unknown keys are errors. Relative paths are resolved against the suite
file's directory, and runs execute with that directory as their working directory.

| Key | Meaning |
| --- | --- |
| `name`, `description` | The suite name is used in the report file names. |
| `profile` | `server` or `mobile`: the order of rows in the HTML report. |
| `record_env` | Environment variables whose values are recorded in the report. |
| `[defaults]` | `warmups` (default 3), `runs` (10), `timeout_ms` (60000), `sample_interval_ms` (2). |
| `[[runtimes]]` | The programs under test. Without this table the five built-in Wasm runtimes are looked up on `PATH`. |
| `[[tools]]` | Commands whose version output is recorded, for example the compiler that built the guests. |
| `[[benchmarks]]` | What to run. At least one is required. |

A runtime has a `name` and a `kind`: `cli`, `wasmtime`, `wasmer`, `wasm3`, `wasmedge` or `kwa`.
A `cli` runtime needs a `command` template, in which `{module}` and `{export}` are replaced
inside any item and `{args}` as a whole item is replaced by the benchmark's arguments. Other
runtime keys are `binary`, `args`, `version_args`, `size_path`, `group`, `status`, `reason`,
`on_missing`, `precompile`, `serve_args` and `require_target`.

A benchmark has a `name` and a `kind`:

| Kind | Needs | Details |
| --- | --- | --- |
| `invoke` (default) | `args`, plus `module` and `export` on a Wasm runtime | [`README.md`](../README.md#what-is-measured) |
| `http_load` | `module`, optional `[benchmarks.load]` | [[HTTP_LOAD]] |
| `n2n` | `[benchmarks.n2n]` with `command` and `messages` | [[N2N]] |

`expect` states what a correct run produces: `stdout`, `stderr`, `exit_code` (default 0) and
`mode`, one of `exact`, `trimmed` (default), `contains` or `last_token`. A benchmark can also
set `runtimes` (restrict it to those names), `ops_per_run`, `warmups`, `runs` and
`timeout_ms`.

The schema in [`schema/zbmk-suite.schema.json`](../schema/zbmk-suite.schema.json) describes
every key. More examples are in [`suites/`](../suites).

## Reading the reports

- The HTML report is one self-contained page with runtimes as columns.
- The JSON report follows
  [`schema/zbmk-report.schema.json`](../schema/zbmk-report.schema.json), `format_version` 5.
  Each entry of `cases` is one benchmark on one runtime, with a `status` of `ok`, `failed`,
  `pending` or `unavailable`, and the metric block that matches its `kind`: `metrics`, `runs`
  and `cold_start` for `invoke`, `load` for `http_load`, `n2n` for `n2n`.
- [[TTFB]] explains the time-to-first-response fields.

A runtime whose executable is not found is reported as `unavailable` (or `pending` with
`on_missing = "pending"`) and the run continues.

## Scripted use

Write the suite as JSON, check it, run it quietly and read the JSON report:

```sh
zbmk validate suite.json
zbmk run suite.json --quiet --format json
```

With `--quiet` the only output is the path of each report that was written.

## Using the library

The `zbmk` crate exposes the same steps the binary uses: `zbmk::config::load` returns a
`LoadedSuite`, `zbmk::runner::run_suite` takes it with `runner::Options` and an event callback
and returns a `Report`, and `Report::to_json` and `zbmk::html::render` produce the two
reports. Errors are `zbmk::Error`. [[Modules]] lists the entry points of each module.
