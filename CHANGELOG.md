# Changelog

All notable changes to zbmk are documented in this file.

## 0.1.0

First release of zbmk, a benchmark framework for any CLI.

- Run the same programs on any command-line tool (optional Wasm runtimes such as
  wasmtime, Wasmer, wasm3, WasmEdge and kwa are examples).
- Check that every run printed the right answer.
- Measure wall clock, CPU, peak RSS, sampled RSS, cold start, TTFB and n2n
  exchange time, and write an HTML report for people and a JSON report for agents.
- Commands: `run`, `validate`, `init` and `schema`.
- Runs on Linux, macOS (Apple Silicon) and Windows.

Release archives use ketch's canonical `{os}-{arch}` names
(`zbmk-v0.1.0-macos-aarch64.tar.gz`, `zbmk-v0.1.0-linux-x86_64.tar.gz`,
`zbmk-v0.1.0-windows-x86_64.zip`). After the GitHub Release is published, install
with Homebrew (`brew tap pyrlyn/tap` then `brew install zbmk`), mise
(`mise use github:pyrlyn/zbmk`) or ketch (`ketch install zbmk`). See the README
and [`docs/release.md`](docs/release.md).
