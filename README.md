> [!WARNING]
> **In development.** This project has no stable release yet.

<h1><picture><source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg"><img src="assets/logo.svg" width="32" height="32" align="absmiddle" alt=""></picture> zbmk</h1>

A benchmark framework for any CLI, written in Rust.
It runs the same programs on any command-line tool (optional Wasm runtimes such as wasmtime,
Wasmer, wasm3, WasmEdge and [kwa](https://github.com/pyrlyn/kwa) are examples), checks that
every run printed the right answer, measures time, CPU and memory, records exactly what
produced the numbers, and writes an HTML report for people and a JSON report for agents.

## Install

Pre-built archives are published on [GitHub Releases](https://github.com/pyrlyn/zbmk/releases)
for macOS Apple Silicon, Linux x86_64 and Windows x86_64. Asset names follow ketch's
canonical `{os}-{arch}` form, for example `zbmk-v0.1.0-macos-aarch64.tar.gz`. How a
release is cut: [`docs/release.md`](docs/release.md). The Homebrew, mise and ketch
commands below work after that GitHub Release is published and the
[pyrlyn/homebrew-tap](https://github.com/pyrlyn/homebrew-tap) formula and
[pyrlyn/ketch-registry](https://github.com/pyrlyn/ketch-registry) entry are merged.

### Homebrew

```sh
brew tap pyrlyn/tap
brew install zbmk
zbmk --version
```

### mise

mise's `github` backend picks the asset from the release. No registry shorthand is
required:

```sh
mise use -g github:pyrlyn/zbmk
zbmk --version
```

Pin a version with `mise use -g github:pyrlyn/zbmk@0.1.0` (the tag without the
leading `v`).

### ketch

```sh
ketch install zbmk
zbmk --version
```

`ketch install pyrlyn/zbmk` also works: ketch infers the asset from the repository
and the standard `{os}-{arch}` archive names.

### Verify

```sh
zbmk --version    # zbmk 0.1.0
zbmk --help
zbmk validate suites/cli.toml   # from a clone; or any suite file
```

## Quick start

```sh
mise install            # pins from mise.toml: Rust 1.100.0, just, wasm-tools, wasmtime; mold on Linux
mise exec -- cargo build
target/debug/zbmk run suites/cli.toml                 # needs /bin/sh; on Windows, Git bash (or another sh) on PATH
target/debug/zbmk run suites/mobile.toml              # every Wasm runtime found on PATH
target/debug/zbmk run suites/server.toml --bin kwa=../kwa/cli/build/bin/macosArm64/releaseExecutable/kwa.kexe
```

zbmk runs on Linux, macOS (Apple Silicon) and Windows. On Windows, suites that name
`/bin/sh` (including `suites/cli.toml` and `suites/n2n.toml`) look up `sh` or `bash` on
`PATH` when the Unix path is missing; install [Git for Windows](https://git-scm.com/download/win)
or another port if you want those examples. Time, CPU and peak RSS on Windows come from
`GetProcessTimes` and `GetProcessMemoryInfo`; a job object is used so a timeout kills the
process tree.

Reports go to `zbmk-out/<suite>-<unix-ms>.{json,html}`.

| Exit code | Meaning |
| --- | --- |
| `0` | No case failed. Skipped runtimes do not count as failures. |
| `1` | Invalid suite, invalid run settings, failed case, timeout or other execution error. |
| `2` | Command-line syntax or argument error, such as an unsupported `--format`. |

## Commands

| Command | What it does |
| --- | --- |
| `zbmk run <suite> [-o DIR] [--format json,html] [--runtime NAME]... [--bench NAME]... [--bin NAME=PATH]... [--runs N] [--warmups N] [--quiet]` | Runs a suite. `--quiet` prints only the report paths (for agents). |
| `zbmk validate <suite>` | Parses and validates a suite without running it. |
| `zbmk init [PATH]` | Builds a suite file (`suite.toml` by default) by asking for a name, profile, runtimes and benchmarks (`invoke`, `http_load` or `n2n`). Refuses to overwrite. |
| `zbmk schema [--report] [--write FILE]` | Prints or writes the suite (or report) JSON Schema. |

## What is measured

Every benchmark runs on every runtime as one **cold-start run**, then `warmups` unmeasured
runs, then `runs` measured runs. Each run is a fresh process.

| Metric | How |
| --- | --- |
| Wall clock | `Instant` (monotonic, ns resolution) from just before `spawn` to the moment `wait4(2)` returns. The waiting thread blocks in `wait4`, so the time is not rounded to a polling interval. |
| CPU | User and system time from `wait4`'s `rusage`. `cpu_percent` = (user + sys) / wall × 100; `cores_used` is the same as a fraction (above 1 for multi-threaded runtimes). |
| Peak RSS (OS) | `ru_maxrss` from `wait4` (bytes on macOS, KiB × 1024 on Linux). Reliable even for runs too short to sample. |
| Sampled RSS | Every `sample_interval_ms`, a thread reads `proc_pidinfo` on macOS, `/proc/<pid>/statm` on Linux or `GetProcessMemoryInfo` on Windows. The report gives the minimum, maximum and mean across measured runs. |
| Cold start | Wall time of the first run: process start to exit, nothing warm. |
| TTFB | Time to first response, lower is better. For invoke cases: spawn to the first stdout byte (cold TTFB is that interval on the cold-start run, distinct from cold-start wall time). For HTTP: connect or request write to the first response byte; `cold_ttfb_ns` is the first request before warm-up. See [`docs/TTFB.md`](docs/TTFB.md). |
| n2n exchange time | For `kind = "n2n"` only: round-trip time from send to a complete matching reply (p50, p95, p99, max; lower is better), plus correctness (`ok` / mismatch / timeout / failed). See [`docs/N2N.md`](docs/N2N.md). |
| Statistics | Per metric over the measured runs: n, min, max, mean, sample stddev, p50, p95, p99 (linear interpolation between ranks). |
| Throughput | `ops_per_run` / mean wall seconds (runs per second when `ops_per_run` is unset). |
| Binary size | Size of the runtime executable after resolving symlinks, or of `size_path`. A script (a version-manager shim) is flagged in the report. |

**Verification.** Every run, cold start and warm-ups included, is checked against `expect`:
the exit code (default 0), and `stdout` / `stderr` when given, compared as `exact`,
`trimmed` (default), `contains` or `last_token`. `last_token` compares the last
whitespace-separated word, because runtimes decorate a function result differently
(`wasm3` prints `Result: 832040`, wasmtime prints `832040`). An unexpected exit code,
output mismatch, signal or timeout fails the case. A non-zero exit code succeeds when
it matches `expect.exit_code`, as in the `stderr-check` example.

**Provenance.** Each report records: the suite file path and SHA-256; SHA-256 of every guest
module; each runtime's resolved path, version (`--version`, configurable), binary SHA-256 and
size; the versions of the suite's `tools` (for example the compiler that built the guests);
the values of the suite's `record_env` variables (for example `RUSTFLAGS`); the host OS,
kernel, architecture, CPU, core counts and RAM; and zbmk's own version, rustc version,
target, profile and `RUSTFLAGS`.

## Profiles

`profile` sets the order of the HTML rows for invoke cases. Both profiles include the
same metrics. The JSON report always has every metric.

- `server`: mean, p50, p95, p99, stddev, throughput, CPU %, cores, peak RSS, cold start.
- `mobile`: cold start, peak RSS (p50 and max), sampled RSS, mean, p95, CPU %, and the
  runtimes table's binary sizes.

## Suites

Two formats describe the same structure, defined by the Rust types in `src/config.rs`.
Those types also generate [`schema/zbmk-suite.schema.json`](schema/zbmk-suite.schema.json)
for editors and agents (`zbmk schema`). Both TOML and JSON are deserialized into the same
types (`#[serde(deny_unknown_fields)]`, closed enums, newtypes for ranges) and then
`Suite::validate` collects every remaining problem with a JSON pointer: `runs`,
`timeout_ms`, `sample_interval_ms`, `ops_per_run`, `load.duration_ms`,
`n2n.exchange_timeout_ms` or `n2n.ready_timeout_ms` below 1, an empty `benchmarks` list or
empty `tools[].command`, duplicate names, references to unknown runtimes, a `cli` runtime
without `command`, `command` on a non-`cli` runtime, and a Wasm benchmark without
`module`/`export`. Unknown keys and unknown enum values are rejected by serde (the first
error, with the field name; JSON errors include line and column). Relative paths are
resolved against the suite file's directory, including paths to tool executables.
Bare tool names are looked up on `PATH`.

### Human mode: TOML with comments

```toml
name = "fib"
profile = "mobile"              # server | mobile
record_env = ["RUSTFLAGS"]      # environment recorded in the report

[defaults]
warmups = 1                     # unmeasured runs after the cold-start run
runs = 10                       # measured runs
timeout_ms = 30000              # a slower run is killed and the case fails
sample_interval_ms = 1          # RSS sampling interval, independent of the timeout

# Optional. Without [[runtimes]] the five built-in Wasm runtimes are looked up on PATH.
[[runtimes]]
name = "wasmtime"
kind = "wasmtime"               # wasmtime | wasmer | wasm3 | wasmedge | kwa | cli

[[runtimes]]
name = "wasmtime-pulley"
kind = "wasmtime"
args = ["--target", "pulley64"] # extra flags after the subcommand, before the module

[[runtimes]]
name = "kwa"
kind = "kwa"
binary = "../kwa/cli/build/bin/macosArm64/releaseExecutable/kwa.kexe"

[[tools]]                        # versions recorded in the report
name = "wasm-tools"
command = ["wasm-tools", "--version"]

[[benchmarks]]
name = "fib-25"
module = "../guests/fib.wasm"
export = "fib"
args = ["25"]
runtimes = ["wasmtime", "kwa"]  # optional: only these
runs = 20                       # optional per-benchmark overrides: warmups, runs, timeout_ms
expect = { stdout = "75025", mode = "last_token" }
```

Put `record_env` before the first table. Each `[[tools]]` starts a new tool entry.

### Agent mode: strict JSON

```json
{
  "$schema": "../schema/zbmk-suite.schema.json",
  "name": "mobile-agent",
  "profile": "mobile",
  "defaults": { "warmups": 1, "runs": 10, "timeout_ms": 30000, "sample_interval_ms": 1 },
  "runtimes": [
    { "name": "wasmtime", "kind": "wasmtime" },
    { "name": "kwa", "kind": "kwa", "binary": "kwa" }
  ],
  "benchmarks": [
    { "name": "fib-20", "module": "../guests/fib.wasm", "export": "fib", "args": ["20"],
      "expect": { "stdout": "6765", "mode": "last_token" } }
  ]
}
```

An agent writes JSON, runs `zbmk validate`, then `zbmk run --quiet --format json` and reads
the report, whose layout is described by
[`schema/zbmk-report.schema.json`](schema/zbmk-report.schema.json) (`format_version` 5).

### Any CLI

A `cli` runtime runs a command template. `{module}` and `{export}` are replaced inside any
item; `{args}` as a whole item is replaced by the benchmark's arguments.

```toml
[[runtimes]]
name = "sh"
kind = "cli"
command = ["/bin/sh", "-c", "{args}"]
version_args = []               # skip the version probe

[[benchmarks]]
name = "count-100k"
args = ["i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done; echo $i"]
expect = { stdout = "100000" }
```

### Node-to-node (`n2n`)

A process under test exchanges messages with a peer over TCP or stdio pipes
(not HTTP, not a one-shot command). zbmk is the peer by default. See
[`docs/N2N.md`](docs/N2N.md) and [`suites/n2n.toml`](suites/n2n.toml).

```toml
[[benchmarks]]
name = "echo-stdio"
kind = "n2n"

[benchmarks.n2n]
transport = "stdio"
command = ["/bin/sh", "-c", "while IFS= read -r line; do printf '%s\n' \"$line\"; done"]
count = 8
concurrency = 2

[[benchmarks.n2n.messages]]
send = "hello\n"
expect = "hello\n"
match = "line"
```

### Built-in runtime command lines

| Kind | Command |
| --- | --- |
| `wasmtime` | `wasmtime run [args] --invoke <export> <module> <args…>` (AOT: `precompile` runs `wasmtime compile` first and `args` typically includes `--allow-precompiled`) |
| `wasmer` | `wasmer run [args] --invoke <export> <module> <args…>` |
| `wasm3` | `wasm3 [args] --func <export> <module> <args…>` |
| `wasmedge` | `wasmedge --reactor [args] <module> <export> <args…>` |
| `kwa` | `kwa run [args] <module> <export> <args…>` (no version flag; identified by binary hash) |

Precompiled modules are cached next to the suite in `.zbmk-precompile/`. Changing the
module contents, compiler path, compiler binary or precompile settings selects a new artifact.
Only successful compilations populate the cache.

A runtime whose executable is not found is recorded as `unavailable` (or `pending`, when
the suite sets `on_missing = "pending"`) with a reason in the terminal and in both
reports; the run continues. A runtime can also be declared `status = "pending"` or
`status = "unavailable"` so it always appears in the side-by-side tables, even when it
cannot run yet (for example kwa AOT, roadmap T17).

HTML reports list runtimes as columns, grouped into compiled and non-compiled when the
suite sets `group`, so every config is visible next to the others.

## Example suites and guests

The `cli` and `n2n` suites need only a shell. The others are optional examples that compare Wasm runtimes.

| File | Profile | Benchmarks |
| --- | --- | --- |
| `suites/cli.toml` | server | two `/bin/sh` programs; the CI smoke test |
| `suites/n2n.toml` | server | A `kind = "n2n"` stdio line-echo against `/bin/sh` (see [`docs/N2N.md`](docs/N2N.md)). |
| `suites/server.toml` | server | `fib-30`, `fib-35`, `fib-40`, `xorshift-10m` (10 M loop iterations), `fnv-10mib` (FNV-1a over 1 MiB of linear memory, 10 rounds) |
| `suites/mobile.toml` | mobile | `fib-20`, `fib-25`, `fib-30` |
| `suites/mobile.json` | mobile | the same, in agent mode |
| `suites/four-engines.toml` | server | Wasmtime AOT, Wasmtime Pulley, kwa interpreter, kwa AOT (pending T17) and kwa register bytecode (pending until the step-1 build exists), on `fib-30`, `fib-40`, `blake3-1000x1kib` and an HTTP load. Every config is always a column; missing ones are `pending` or `unavailable` with a reason. |

The guests in `guests/` include hand-written WAT with no imports (so they run on kwa,
which has no WASI yet), a BLAKE3 guest compiled from `guests/blake3/` to
`wasm32-unknown-unknown`, and a `wasi:http` hello server in `guests/http_hello/`
(see [`docs/HTTP_LOAD.md`](docs/HTTP_LOAD.md)). The `.wasm` files, including
`http_hello.wasm`, are committed. `just guests` rebuilds the WAT modules and, when
the `wasm32-unknown-unknown` target is installed, `blake3.wasm`.
`just http-hello-wasm` rebuilds the HTTP component when `cargo-component` is installed.

Sample reports from one run on an Apple M3 Max (wasmtime 50.0.1 and kwa from
pyrlyn/kwa#5; Wasmer, wasm3 and WasmEdge were not installed and are skipped):
[`docs/sample/`](docs/sample/) (`server.html`/`.json`, `mobile.html`/`.json`).

Those committed JSON samples are `format_version` 1. The report schema is now
`format_version` 5 (`schema/zbmk-report.schema.json`). They are still valid input
for a consumer that accepts version 1, but they should be regenerated with a
current `zbmk run` so the samples match the schema (status spellings, `kind`,
TTFB, HTTP load and n2n blocks).

## Charts

zbmk writes HTML for people and JSON for agents. It does not write CSV or draw
charts itself. [pyrlyn/benchcharts](https://github.com/pyrlyn/benchcharts)
(`pyrlyn-charts`) reads the JSON report and draws deterministic SVG (and PNG)
charts in the Pyrlyn style:

```sh
python3 -m pip install "pyrlyn-charts @ git+https://github.com/pyrlyn/benchcharts@main"
zbmk run suites/mobile.toml --format json --quiet
pyrlyn-charts zbmk zbmk-out/mobile-<unix-ms>.json charts/ --ours kwa
```

`--ours` is the runtime drawn in the brand accent; every other successful runtime
is a gray baseline. The command writes one chart per benchmark kind that has an
`ok` case (`invoke`, `http_load`, `n2n`). Details, including how version 1 and
version 5 reports are handled: [pyrlyn/benchcharts#zbmk-reports](https://github.com/pyrlyn/benchcharts#zbmk-reports).

## Development

```sh
mise install
mise run check        # or `mise exec -- just check`: cargo fmt --check, clippy -D warnings, tests
mise run schema       # regenerate schema/*.json after changing the suite or report types
mise run smoke        # CI example suite: cargo run --locked -- run suites/cli.toml
mise run validate     # cargo run --locked -- validate suites/four-engines.toml
mise run bench -- mobile  # dev build + example suite (zbmk's own optimization does not affect results)
mise run dist         # stripped LTO binary for distribution (target/dist/zbmk)
mise run package      # host release archive under dist/ (same names as a GitHub Release)
```

A test fails when a committed schema is stale. CI (`.github/workflows/ci.yml`) installs tools
with mise and runs fmt and clippy, then the tests and `zbmk run suites/cli.toml` on Linux x86_64;
when those jobs are green, macOS arm64 and Windows x86_64 run in parallel. A pull request starts it
once, when it is opened or marked ready for review (not as a draft, not on later pushes); comment
`/ci` or `run ci` on the pull request to run it for the last commit. Crates and tools, each with its reason: [`toolchain.md`](toolchain.md).
What fills `target/` and what shrinks it, including the effect of dropping `jsonschema`:
[`docs/TARGET_SIZE.md`](docs/TARGET_SIZE.md).
Architecture, module and build notes start at [`docs/Home.md`](docs/Home.md).

## Limitations (first version)

- Windows suites that use `/bin/sh` need a Unix shell on `PATH` (Git for Windows is enough).
  Process groups are job objects; there is no `SIGTERM` equivalent, so a stop or timeout
  terminates the job.
- Each invoke run is a new process, so micro-benchmark "latency" includes process start,
  module load and (except Wasmtime AOT, which precompiles to `.cwasm` once) compilation.
  There is no in-process (embedding API) mode yet.
- The HTTP load case (`suites/four-engines.toml`, [`docs/HTTP_LOAD.md`](docs/HTTP_LOAD.md))
  is served by `wasmtime serve` from the committed `guests/http_hello.wasm`. kwa has no
  WASI yet, so those columns are unavailable until step 5; kwa AOT stays pending (T17).
- An `n2n` case (`suites/n2n.toml`, [`docs/N2N.md`](docs/N2N.md)) talks to a host
  process over TCP or stdio. It is not a Wasm guest; kwa sockets are out of scope.
- RSS sampling misses processes that finish within one interval; `peak_rss_bytes` (from the
  OS) covers them. The sampler adds a little CPU load of its own on the host.
- Binary size is the size of one file; a runtime that loads shared libraries (WasmEdge) is
  larger than reported unless `size_path` points at the main library.
- No YAML; TOML is the human format.
- No statistical comparison between runtimes (confidence intervals, outlier rejection) and no
  history across reports yet.
