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

| Tool | Needed for |
| --- | --- |
| Rust (with rustfmt and clippy) | Building and testing zbmk. `Cargo.toml` sets the edition and the oldest supported Rust version. |
| just | The task runner ([`Justfile`](../Justfile)). `mise run` forwards to its recipes. |
| mold | Linux only: a faster linker, turned on by `mise.toml` only where it is installed. |
| wasm-tools | `just guests`. Not needed to build or test zbmk. |
| wasmtime | Optional: a runtime for the example suites. |

`mise.toml` also sets the oldest mise version that works (`min_version`).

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
requests and on manual dispatch. A pull request starts it once, when it is opened, reopened or
marked ready for review. A draft and a later push start nothing: comment `/ci` or `run ci` on
the pull request to run it for the last commit
([`ci-command.yml`](../.github/workflows/ci-command.yml); needs write access).

The jobs run in this order, and a failed job stops the ones after it:

1. `lint` on Linux: `cargo fmt --check` and `cargo clippy --all-targets --locked -- -D warnings`.
2. Linux x86_64: `cargo test --all-targets --locked`, then `mise run bench -- cli` as a smoke
   run, then `zbmk validate suites/four-engines.toml`.
3. macOS arm64 and Windows x86_64 in parallel: the checks of both steps above.

Every job installs the tools with mise and first checks that `rustc` is the pinned version.

[`.github/workflows/release.yml`](../.github/workflows/release.yml) is started manually and
builds the release archives; [[release]] describes it.

## Build profiles and `target/`

The `dev` profile keeps only line tables for zbmk and no debug information for dependencies.
The `dist` profile inherits `release` and adds fat LTO, one codegen unit, stripped symbols and
`panic = "abort"`. [[TARGET_SIZE]] has the measurements behind these settings.
