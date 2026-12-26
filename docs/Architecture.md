---
title: Architecture
tags:
  - zbmk
  - architecture
---

# Architecture

zbmk is a library crate plus a thin binary. The binary ([`src/main.rs`](../src/main.rs))
parses arguments, prints progress and writes report files. Everything else is in the library
([`src/lib.rs`](../src/lib.rs)), where each module owns one concept. [[Modules]] describes
them one by one.

## Components

```mermaid
flowchart TD
    main["main.rs<br>CLI, printing, report files"]
    config["config<br>suite types, load, validate, schema"]
    interactive["interactive<br>zbmk init prompts"]
    runner["runner<br>runs a suite, builds the Report"]
    adapter["adapter<br>Runtime trait, command lines"]
    measure["measure<br>one process: time, CPU, RSS, TTFB"]
    verify["verify<br>exit code and output checks"]
    load["load<br>HTTP load client"]
    n2n["n2n<br>TCP and stdio exchanges"]
    provenance["provenance<br>host, build, versions, hashes"]
    stats["stats<br>mean, stddev, percentiles"]
    report["report<br>Report types, JSON, schema"]
    html["html<br>HTML view of a Report"]
    sys["sys / win<br>OS probes"]

    main --> config
    main --> interactive
    main --> runner
    main --> report
    main --> html
    interactive --> config
    runner --> adapter
    runner --> measure
    runner --> verify
    runner --> load
    runner --> n2n
    runner --> provenance
    runner --> stats
    load --> stats
    n2n --> stats
    report --> stats
    runner --> report
    measure --> sys
    provenance --> sys
    html --> report
```

## Flow of `zbmk run`

1. `main.rs` calls `config::load`. The file extension picks the format: `.toml` or `.json`.
   Both deserialize into the same `Suite` type, then `Suite::validate` collects every remaining
   problem with a JSON pointer. The result is a `LoadedSuite` with the suite, its path, the
   absolute directory of the suite file and the SHA-256 of the file.
2. `main.rs` calls `runner::run_suite` with the command-line overrides (`runner::Options`) and
   a callback that receives `runner::Event` values. The runner prints nothing.
3. The runner resolves each runtime. `adapter::build` returns a `Box<dyn Runtime>`;
   `adapter::find_executable` looks the program up. A runtime declared `pending` or
   `unavailable`, one whose executable is missing, or one that fails its `require_target`
   probe is recorded with a reason and never run. For a usable runtime the runner records the
   version, the binary SHA-256 and the binary size.
4. For every benchmark and every runtime the runner builds one `CaseResult`, by kind:
   - `invoke`: optional precompile, then `Runtime::command_line`, then one cold-start run, the
     warm-ups and the measured runs. Each run is `measure::run` followed by `verify::check`.
     The first failing run ends the case as `failed` with a note that names the run.
   - `http_load`: optional precompile, a free localhost port, the server started as a
     long-running child (`measure::RunningChild`), then `load` drives one cold request, a
     warm-up and a measured window per concurrency level. See [[HTTP_LOAD]].
   - `n2n`: `n2n::run` starts the node, plays the scripted messages and counts matches,
     mismatches, timeouts and failures. See [[N2N]].
5. The runner adds totals, tool versions, the recorded environment variables, host
   information and zbmk's own build information, and returns a `Report`.
6. `main.rs` writes `<out>/<suite>-<unix-ms>.json` from `Report::to_json` and
   `<out>/<suite>-<unix-ms>.html` from `html::render`, prints a summary table (or only the
   paths with `--quiet`), and exits with `1` if any case failed.

Runs execute with the suite file's directory as their working directory, which is why
`config::load` makes that directory absolute and resolves relative paths against it.

## Measuring one process

[`src/measure.rs`](../src/measure.rs) starts the child and reaps it with `wait4(2)` on Unix, which
returns the exit status, user and system CPU time and the OS-reported peak RSS in one call.
The wall clock is therefore not rounded to a polling interval. A sampler thread reads the
child's RSS every `sample_interval_ms` and enforces the timeout. A reader thread timestamps the
first stdout byte for [[TTFB]].

On Windows the same figures come from `GetProcessTimes` and `GetProcessMemoryInfo`, and a job
object holds the process tree so that a timeout kills grandchildren too
([`src/win.rs`](../src/win.rs)).

## Precompile cache

A runtime may declare a `precompile` step (for example `wasmtime compile`). The runner runs it
once per module and stores the artifact in `.zbmk-precompile/` next to the suite. The file
name carries a hash of the module contents, the compiler path, the compiler binary hash and
the precompile settings, so a change to any of them selects a new artifact. The compiler
writes to a staging file that is renamed into place only after a successful exit.

## Design decisions

These are stated in the code, [`AGENTS.md`](../AGENTS.md) or [`toolchain.md`](../toolchain.md).

- **One parser.** `config.rs` is the only module that parses a suite. TOML and JSON share the
  Rust types, and the committed JSON Schemas are generated from those types. A test fails
  while a committed schema is stale.
- **Reject early.** Unknown keys and unknown enum values are rejected by serde
  (`deny_unknown_fields`, closed enums). Ranges use newtypes such as `PositiveU32`.
- **The library does not print.** It returns `zbmk::Error`; `anyhow` and `clap` are used only
  in `main.rs`. Progress reaches the binary through the event callback.
- **A wrong answer is a failure.** Every run, including the cold start and the warm-ups, is
  verified. A mismatch fails the case instead of counting as a slow success.
- **Nothing is silently omitted.** A runtime that cannot run still appears in both reports as
  `pending` or `unavailable`, with the reason.
- **The JSON report is the source of truth.** The HTML page is a self-contained view of it:
  inline CSS, no scripts, no network.
- **Few dependencies.** OS probes use `libc` on Unix and direct Win32 declarations on Windows
  instead of the `sysinfo`, `windows-sys` or `winapi` crates. The HTTP load client and the n2n
  code use only the standard library. [[TARGET_SIZE]] records what the dependency cuts saved.
- **No panics in production code.** `unwrap`, `expect`, `panic!`, `todo!` and
  `unimplemented!` are denied by `[lints.clippy]`; [`clippy.toml`](../clippy.toml) allows them
  in tests.
- **The build is recorded.** [`build.rs`](../build.rs) passes the rustc version, target,
  profile and `RUSTFLAGS` into the binary so that every report names the build that made it.
