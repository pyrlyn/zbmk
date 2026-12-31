---
title: Remaining work
tags:
  - zbmk
  - reference
---

# Remaining work

As of 2026-12-31, zbmk has the features listed for 0.1.0 in the
[changelog](../CHANGELOG.md), but it has never been released, so the install commands in the README
do not work yet. The last CI run on `main` passed on Linux and Windows; its macOS job was cancelled
because no hosted runner picked it up. No task files exist in this repository; this note is the
list.

## P1: blocks the first release

- [ ] **Publish 0.1.0.** Done when a dry run and a real run of the release workflow succeed, the
  draft release is published, the Homebrew formula exists, and Homebrew, mise and ketch installs
  were tried. The ketch entry is already in the registry. Source: [[release]],
  [README](../README.md).
- [ ] **Choose a license.** An owner decision, best made before archives are published. Done when
  `LICENSE` exists, `Cargo.toml` has `license` and the archives contain the file. Source:
  [`Cargo.toml`](../Cargo.toml).

## P2: planned scope

- [ ] **Run kwa AOT in the four-engines suite.** The suite and the notes still say that kwa has no
  AOT, register bytecode or WASI; it now has all three. Done when `kwa-aot` runs, the separate
  `kwa-register` entry is removed or explained, and README and [[HTTP_LOAD]] agree. The HTTP case
  stays unavailable until kwa has `wasi:http`. Source:
  [`four-engines.toml`](../suites/four-engines.toml),
  [kwa #10](https://github.com/pyrlyn/kwa/pull/10).
- [ ] **Regenerate the sample reports.** Done when the files in [`docs/sample/`](sample) have the
  current `format_version` 5 and the remarks about version 1 are gone. Source:
  [README](../README.md), [schema](../schema/zbmk-report.schema.json).

## P3: polish

- [ ] **Stop descendants that ignore `SIGTERM`.** When the leader of a measured server exits first,
  the rest of its process group is not killed. Done when the group is always stopped and a test
  covers it. Source: [`measure.rs`](../src/measure.rs).
- [ ] **Update `toolchain.md`.** It names older versions of just, wasm-tools and wasmtime than
  `mise.toml`. Done when they match. Source: [`toolchain.md`](../toolchain.md),
  [`mise.toml`](../mise.toml).
- [ ] **Correct the module comment on waiting.** The header of `measure.rs` names `wait4(2)` as the
  blocking call; `waitid` with `WNOWAIT` runs first. Done when the comment matches the code. Source:
  [`measure.rs`](../src/measure.rs).

## Not planned

The README names three limits without a decision to remove them: no in-process mode, no statistical
comparison between runtimes and no history across reports.

## In progress

No open pull requests. Dependency updates are listed in
[#25](https://github.com/pyrlyn/zbmk/issues/25).
