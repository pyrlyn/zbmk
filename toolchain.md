# Toolchain

Programs and crates zbmk uses, one row each, with the reason it is here. A new crate gets a
row in the pull request that adds it.

## Programs

| Program | How to install | Why here | Source |
| --- | --- | --- | --- |
| Rust 1.100.0 (rustfmt, clippy) | mise (`mise.toml`); CI reads the same pin | Builds and tests zbmk | https://github.com/rust-lang/rust |
| mold 3.0.0 | mise, Linux only | Faster Linux linking; turned on by `mise.toml` `[env]` only where installed | https://github.com/rui314/mold |
| just 1.59.0 | mise (`mise.toml`); `mise run` forwards to the `Justfile` recipes | Task runner (`Justfile`) | https://github.com/casey/just |
| wasm-tools 1.263.0 | mise | `just guests`: rebuilds `guests/*.wasm` from `.wat`; not needed to build or test zbmk | https://github.com/bytecodealliance/wasm-tools |
| wasmtime 50.0.1 | mise (optional) | A runtime for the example suites; zbmk skips any runtime it cannot find | https://github.com/bytecodealliance/wasmtime |

## Crates

| Crate | Kind | Why here | Source |
| --- | --- | --- | --- |
| `anyhow` 1 | binary only | Error type of `main.rs` | https://github.com/dtolnay/anyhow |
| `clap` 4 (`std`, `derive`, `help`, `usage`, `error-context`; no `color` or `suggestions`) | binary only | Command-line parsing | https://github.com/clap-rs/clap |
| `libc` 0.2 | normal | `wait4(2)`: exit status, CPU time and peak RSS of a child in one call; `kill(2)` of the process group on timeout; RSS samples (`proc_pidinfo` on macOS, `/proc/<pid>/statm` on Linux) and host OS, CPU and memory (`uname`, `sysctl`, `/proc`) | https://github.com/rust-lang/libc |
| `schemars` 1 | normal | Generates the suite and report JSON Schemas from the Rust types | https://github.com/GREsau/schemars |
| `serde` 1 (`derive`) | normal | (De)serialization of suites and reports | https://github.com/serde-rs/serde |
| `serde_json` 1 | normal | JSON suites (agent mode) and the JSON report | https://github.com/serde-rs/json |
| `sha2` 0.11 (no default features; the `oid` feature is unused) | normal | SHA-256 of the suite file, guest modules and runtime binaries | https://github.com/RustCrypto/hashes |
| `thiserror` 2 | normal | The library's error enum | https://github.com/dtolnay/thiserror |
| `toml` 1 (`parse`, `serde`, `std`, `display`; no default features) | normal | TOML suites (human mode, with comments) and `zbmk init` writing them | https://github.com/toml-rs/toml |
| `indoc` 2 | dev | Readable multi-line config fixtures in tests | https://github.com/dtolnay/indoc |

Not used although pre-approved: `serde_with`, `strum`, `derive_more`, `bon`, `maplit` — the
first version has no code they would shorten. YAML is not supported: TOML covers the human
mode with comments, and the maintained YAML crates add a dependency for no new capability.

## GitHub Actions

| Action | Why here | Source |
| --- | --- | --- |
| `actions/checkout` v7.0.1 | Checks the repository out | https://github.com/actions/checkout |
| `jdx/mise-action` v5.3.0 | Installs every tool pinned in `mise.toml`; later CI steps run under `mise exec` | https://github.com/jdx/mise-action |
| `pyrlyn/ci` (pinned commit) | Starts CI from a `/ci` comment on a pull request and copies the result of a manual run to its commit | https://github.com/pyrlyn/ci |
| `Swatinem/rust-cache` v2.9.2 | Caches `~/.cargo` and `target/` between runs | https://github.com/Swatinem/rust-cache |
| `actions/upload-artifact` v7.0.2 | Uploads per-target release archives from the `release` workflow | https://github.com/actions/upload-artifact |
| `actions/download-artifact` v8.0.2 | Collects those archives for the draft GitHub Release | https://github.com/actions/download-artifact |
