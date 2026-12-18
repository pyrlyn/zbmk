---
title: Build and test
tags:
  - zbmk
  - guide
---

# Build and test

## Toolchain

Tools are pinned in [`mise.toml`](../mise.toml). [`toolchain.md`](../toolchain.md) lists every
program, crate and GitHub Action with the reason it is here.

| Tool | Version | Needed for |
| --- | --- | --- |
| Rust (with rustfmt and clippy) | 1.100.0 | Building and testing zbmk. `Cargo.toml` sets edition 2024 and `rust-version = "1.100"`. |
| just | 1.59.0 | The task runner ([`Justfile`](../Justfile)). `mise run` forwards to its recipes. |
| mold | 3.0.0 | Linux only: a faster linker, turned on by `mise.toml` only where it is installed. |
| wasm-tools | 1.263.0 | `just guests`. Not needed to build or test zbmk. |
| wasmtime | 50.0.1 | Optional: a runtime for the example suites. |

`mise.toml` requires mise `2026.11.14` or newer.

```sh
mise install
```

## Build

```sh
mise exec -- cargo build
```

The debug binary is `target/debug/zbmk`. A dev build is enough for benchmarking: zbmk measures
child processes, so its own optimization level does not change the numbers.

## Tasks

Each task exists both as a `just` recipe and as a `mise run` task, except `smoke` and
`validate`, which are mise tasks only.

| Command | What it does |
| --- | --- |
| `mise run check` | `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets`. |
| `mise run schema` | Regenerates `schema/zbmk-suite.schema.json` and `schema/zbmk-report.schema.json` from the Rust types. |
| `mise run smoke` | `cargo run --locked -q -- run suites/cli.toml`. |
| `mise run validate` | `cargo run --locked -q -- validate suites/four-engines.toml`. |
| `mise run bench -- <suite>` | `cargo run -q --locked -- run suites/<suite>.toml`, with extra arguments passed through. |
| `mise run guests` | Rebuilds `guests/*.wasm` from the `.wat` sources, then runs `blake3-wasm`. |
| `mise run blake3-wasm` | Checks the BLAKE3 test vectors on the host and compiles `guests/blake3.wasm`. Needs the `wasm32-unknown-unknown` target. |
| `mise run http-hello-wasm` | Rebuilds `guests/http_hello.wasm`. Needs `cargo-component`; see [[HTTP_LOAD]]. |
| `mise run dist` | `cargo build --locked --profile dist`: a stripped binary with fat LTO in `target/dist/`. |
| `mise run package` | Builds the host release archive under `dist/`. See [[release]]. |

## Tests

`cargo test --all-targets` runs the unit tests in each module and the integration tests in
[`tests/`](../tests), which start the built binary. [[Modules#Tests]] lists them.

Two things fail the tests without a code change:

- A committed schema that no longer matches the Rust types. Run `mise run schema`.
- Documentation that tests read: parts of `README.md` and the `format_version` sentence in
  [[TTFB]] and [[N2N]].

## Lints

- `cargo clippy` runs with `-D warnings`.
- [`Cargo.toml`](../Cargo.toml) denies `unwrap_used`, `expect_used`, `panic`, `todo` and
  `unimplemented` for the package, and `unsafe_op_in_unsafe_fn` for rustc.
  [`clippy.toml`](../clippy.toml) allows `unwrap`, `expect` and `panic!` in tests.

## Before a pull request

[`AGENTS.md`](../AGENTS.md) asks for `mise run check` and a real run of an example suite
(`mise run bench -- cli`), with the commands and their output in the description.

## CI

[`.github/workflows/ci.yml`](../.github/workflows/ci.yml) runs on pushes to `main`, on pull
requests into `main` and on manual dispatch. The Linux x86_64 job is the gate; when it is green, macOS
arm64 (`macos-26`) and Windows x86_64 (`windows-latest`) run in parallel. Each job installs
the tools with mise and then runs:

1. `rustc --version`, checked against `1.100.0`.
2. `cargo fmt --check`.
3. `cargo clippy --all-targets --locked -- -D warnings`.
4. `cargo test --all-targets --locked`.
5. `mise run bench -- cli --out target/zbmk-smoke`.
6. `cargo run --locked -- validate suites/four-engines.toml`.

[`.github/workflows/release.yml`](../.github/workflows/release.yml) is started manually and
builds the release archives; [[release]] describes it.

## Build profiles and `target/`

The `dev` profile keeps only line tables for zbmk and no debug information for dependencies.
The `dist` profile inherits `release` and adds fat LTO, one codegen unit, stripped symbols and
`panic = "abort"`. [[TARGET_SIZE]] has the measurements behind these settings.
