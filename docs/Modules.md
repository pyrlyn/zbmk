---
title: Modules
tags:
  - zbmk
  - module
---

# Modules

zbmk is one Cargo package with a library and a binary. Every source file opens with a `//!`
header that says what it owns; the sections below follow those headers and the public items of
each file. [[Architecture]] shows how the modules work together.

## Binary

### `main.rs`

[`src/main.rs`](../src/main.rs). The `zbmk` command: argument parsing with `clap`, terminal
output and writing the report files. It defines the `run`, `validate`, `init` and `schema`
subcommands and maps a failed case to exit code `1`. It is the only place that prints and the
only user of `anyhow` and `clap`. Depends on `config`, `interactive`, `runner`, `report`,
`html`, `provenance` and `units`.

### `build.rs`

[`build.rs`](../build.rs). The build script. It sets `ZBMK_RUSTC_VERSION`, `ZBMK_TARGET`,
`ZBMK_PROFILE` and `ZBMK_RUSTFLAGS` for the compiler, which `provenance::build_info` puts in
every report.

## Suite and report

### `config`

[`src/config.rs`](../src/config.rs). The suite configuration: the Rust types (`Suite`,
`RunSettings`, `RuntimeConfig`, `Benchmark`, `Expect`, `LoadSettings`, `N2nSettings` and the
enums), loading from TOML or JSON, validation and schema export. No other module parses a
suite file.

- Entry points: `load(path) -> LoadedSuite`, `parse(path, text) -> Suite`, `Suite::validate`,
  `suite_schema`, `schema_text`, `builtin_runtimes`.
- Defaults: 3 warm-ups, 10 measured runs, a 60 000 ms timeout and a 2 ms RSS sample interval
  (`DEFAULT_WARMUPS`, `DEFAULT_RUNS`, `DEFAULT_TIMEOUT_MS`, `DEFAULT_SAMPLE_INTERVAL_MS`).
- Depends on `error`, and on `load` and `n2n` for their default constants.

### `report`

[`src/report.rs`](../src/report.rs). The result document: `Report`, `SuiteInfo`,
`RuntimeInfo`, `CaseResult`, `RunRecord`, `Metrics`, `LoadResult`, `LoadLevel`, `N2nResult`
and `Totals`, serialized to JSON. `REPORT_FORMAT_VERSION` is 5.

- Entry points: `Report::to_json`, `report_schema`.
- Depends on `config`, `provenance`, `stats` and `error`.

### `html`

[`src/html.rs`](../src/html.rs). Renders a `Report` as one self-contained HTML page with
inline CSS, no scripts and no network access.

- Entry points: `render(&Report) -> String`, `escape`.
- Depends on `report`, `config`, `measure`, `provenance`, `runner` and `units`.

### `interactive`

[`src/interactive.rs`](../src/interactive.rs). Suite authoring for `zbmk init`. A `Prompter`
asks the questions: `IoPrompter` uses a reader and a writer (stdin and stdout in the binary),
and `ScriptedPrompter` replays fixed answers in tests.

- Entry points: `collect_suite(&mut dyn Prompter)`, `write_suite(&Suite, path)`.
- Depends on `config` and `n2n`.

### `error`

[`src/error.rs`](../src/error.rs). The library's error type: one `Error` enum with a variant
per stage (`Read`, `Write`, `UnknownFormat`, `Toml`, `Json`, `Invalid`, `Spawn`, `Wait`,
`System`, `Serialize`) and the `Result` alias. Both are re-exported from the crate root.

## Running

### `runner`

[`src/runner.rs`](../src/runner.rs). Runs a loaded suite and assembles the `Report`. It
resolves each runtime, runs every benchmark on every runtime, handles the precompile cache and
dispatches `http_load` and `n2n` cases. It prints nothing; progress goes to a callback as
`Event` values.

- Entry points: `run_suite(&LoadedSuite, &Options, &mut dyn FnMut(Event))`, `Options`,
  `Event`, `metrics`.
- Depends on `adapter`, `config`, `measure`, `verify`, `load`, `n2n`, `provenance`, `stats`,
  `report` and `error`.

### `adapter`

[`src/adapter.rs`](../src/adapter.rs). Turns a benchmark into a command line for one runtime.
The `Runtime` trait is the extension point. `CliRuntime` runs any program from a command
template, and `WasmRuntime` covers the five built-in Wasm command lines. Also finds
executables on `PATH`.

- Entry points: `build(&RuntimeConfig, base_dir) -> Box<dyn Runtime>`,
  `Runtime::command_line`, `serve_command_line`, `expand_template`, `find_executable`.
- Placeholders: `{args}`, `{module}`, `{export}`, `{output}` and `{addr}`.
- Depends on `config`.

### `measure`

[`src/measure.rs`](../src/measure.rs). Runs one process and measures it: wall clock, user and
system CPU, OS-reported peak RSS, RSS samples, time to first stdout byte, exit code, signal
and timeout.

- Entry points: `run(program, args, cwd, Limits) -> Measurement` for a process that runs to
  completion; `RunningChild::spawn` and `RunningChild::stop` for a server that stays up during
  an HTTP load.
- `stop` leaves no process of the server's process group behind on Unix. The group gets
  `SIGTERM`; when the server itself has exited, or after two seconds, the rest gets `SIGKILL`.
  Descendants that hold the server's output open have 100 ms to finish first.
- Depends on `sys`, `win`, `adapter` and `error`.

### `verify`

[`src/verify.rs`](../src/verify.rs). Decides whether one run produced the expected exit code,
stdout and stderr.

- Entry points: `check(&Expect, &Measurement)`, `matches(MatchMode, expected, actual)`.
- Depends on `config` and `measure`.

### `load`

[`src/load.rs`](../src/load.rs). The HTTP load client used by `http_load` cases: one thread
per connection over `std::net::TcpStream`, issuing `GET` requests for a measured duration. No
extra crates. See [[HTTP_LOAD]].

- Entry points: `free_localhost_port`, `wait_until_open`, `cold_ttfb`, `warmup`, `run_load`,
  with `LoadSpec` in and `LoadOutcome` out.
- Defaults: concurrency levels 1, 8, 32 and 128, a 5000 ms measured window, a 1000 ms warm-up,
  path `/` and expected status 200.
- Depends on `stats`.

### `n2n`

[`src/n2n.rs`](../src/n2n.rs). Node-to-node exchanges over TCP or stdio pipes, with zbmk as
the peer by default and an optional peer process on TCP. No extra crates. See [[N2N]].

- Entry point: `run(&N2nSettings, cwd) -> N2nResult`.
- After a timeout a late reply is dropped; if none comes, the connection or the node process is
  replaced, so one lost reply does not fail the exchanges after it.
- Defaults: `count` 1, `concurrency` 1, a 1000 ms exchange timeout and a 10 000 ms ready
  timeout.
- Depends on `config`, `report`, `stats`, `adapter`, `load` and `win`.

## Support

### `provenance`

[`src/provenance.rs`](../src/provenance.rs). What produced a result: host hardware and OS, the
zbmk build, runtime and tool versions and file hashes.

- Entry points: `host_info`, `build_info`, `probe_version`, `sha256_file`, `is_script`,
  `unix_ms_now`.
- Depends on `sys`, `measure`, `config` and `error`.

### `stats`

[`src/stats.rs`](../src/stats.rs). Descriptive statistics over repeated runs: `summarize`
returns a `Summary`, and `percentile_sorted` interpolates linearly between ranks. Pure
functions with no dependencies on other modules.

### `units`

[`src/units.rs`](../src/units.rs). Human-readable `duration`, `bytes` and `rate` strings for
the HTML report and the terminal summary.

### `sys`

[`src/sys.rs`](../src/sys.rs). Crate-private OS probes: a process's resident set size
(`process_rss_bytes`) and the host's OS, kernel, CPU and memory (`host_snapshot`). Built on
`libc`, `sysctl` and `/proc` on Unix and on `win` on Windows.

### `win`

[`src/win.rs`](../src/win.rs). Crate-private Windows support: the job object that holds a
process tree (`Job`), CPU time and peak memory of a child (`process_resources`), RSS samples
and the host snapshot. It declares the Win32 functions itself (`extern "system"`) instead of
using a bindings crate.

## Tests

Unit tests live next to the code in each module. The integration tests in
[`tests/`](../tests) run the built binary:

| File | Checks |
| --- | --- |
| [`tests/cli_bin.rs`](../tests/cli_bin.rs) | A relative `--bin` path is resolved against the working directory. |
| [`tests/cli_exit.rs`](../tests/cli_exit.rs) | Exit codes `1` and `2`, and that the README documents them. |
| [`tests/cli_output.rs`](../tests/cli_output.rs) | `--quiet` prints the JSON and HTML report paths, and the help text says so. |
| [`tests/cli_n2n.rs`](../tests/cli_n2n.rs) | The terminal summary matches the percentiles in the n2n JSON report. |
| [`tests/cli_version.rs`](../tests/cli_version.rs) | `zbmk --version` prints the package version. |
| [`tests/blake3_guest.rs`](../tests/blake3_guest.rs) | Official BLAKE3 vectors against the guest's hash source. |

[`tests/fixtures/echo_node.rs`](../tests/fixtures/echo_node.rs) is a line echo node that the
n2n unit tests compile with the current `rustc`.

> [!note]
> Some unit tests read documentation with `include_str!`: `README.md` (the suite example, the
> exit-code table, the sampled RSS row) and the [[TTFB]] and [[N2N]] notes (the report
> `format_version` sentence). Editing those passages can fail the tests.

## Guests

[`guests/`](../guests) holds the example workloads, not part of the `zbmk` package:

| Path | What it is |
| --- | --- |
| `guests/fib.wat`, `guests/fnv.wat`, `guests/xorshift.wat` | Hand-written WAT with no imports, compiled to the committed `.wasm` files by `just guests`. |
| [`guests/blake3/`](../guests/blake3) | A no-dependency BLAKE3 implementation (`hash.rs`) and its Wasm entry point (`wasm.rs`), built to `guests/blake3.wasm` with `rustc --target wasm32-unknown-unknown`. |
| [`guests/http_hello/`](../guests/http_hello) | A separate Cargo package: a `wasi:http` proxy component that answers every request with a fixed body. Built with `cargo component`; see [[HTTP_LOAD]]. |
