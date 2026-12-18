---
title: "target/ size"
tags:
  - zbmk
  - research
---

# target/ size

What fills zbmk's `target/` directory, and what shrinks it, measured on 2026-12-01 on an
Apple M3 Max (macOS 27.0.1, aarch64-apple-darwin), Rust 1.100.0. The baseline is commit
`a486e88` (pull request #1). Later rows are stacked on that commit: first dropping
`jsonschema`, then turning off unused default features of crates that remain, then
replacing `sysinfo` with `libc`, `sysctl` and `/proc`. Pull request #2 adds a `dist`
profile and switches `just bench` to a dev build; those workflow changes are applied
here, on top of the later measurements.

## Method

Every variant builds into its own fresh directory (`CARGO_TARGET_DIR=target/size/<variant>`)
with the same three commands, then `du -sk` per subdirectory:

```sh
cargo build --locked                 # dev binary
cargo test --locked --no-run         # test binaries
cargo build --locked --release       # release binary
```

Times are wall-clock seconds with a warm registry cache (all crates already downloaded) and
do not include clippy. Early options at the baseline were switched with `CARGO_PROFILE_*`
environment variables so the committed manifest stayed untouched while measuring. "Dist"
binaries in the later tables used the same flags as the `dist` profile now in `Cargo.toml`
(`lto = "fat"`, `codegen-units = 1`, `strip = true`, `panic = "abort"`), applied through
environment variables at the time so the manifest could stay unchanged until this change.

Cargo 1.100 uses the new build-directory layout: dependency artifacts live in
`<profile>/build/<crate>/<hash>/out/` instead of `<profile>/deps/`, so there is no `deps/`
directory and `build/` holds nearly everything.

Dependency counts below are unique crates from `cargo tree -e normal --prefix none` (the
normal graph, including zbmk itself) and the number of `[[package]]` entries in `Cargo.lock`.

## Baseline (pull request #1)

Dev profile as committed (`debug = "line-tables-only"`, dependencies without debug info),
release profile at Cargo defaults. The breakdown below was measured at commit `9919736`
plus the CI change of pull request #1 (a nearby snapshot of the same tree as `a486e88`);
totals can differ from later tables by about 1 MiB.

| Path | Size |
| --- | --- |
| `target/` total | **692 MiB** (709 012 KiB) |
| `debug/` | 414 MiB |
| `debug/build/` (all dependency and test artifacts) | 344 MiB |
| `debug/incremental/` | 53 MiB |
| `release/` | 279 MiB |
| `release/build/` | 269 MiB |
| `debug/zbmk` (binary) | 23.9 MiB |
| `release/zbmk` (binary) | 7.5 MiB |

The working tree's own `target/` was 780 MiB after a day of `build`, `test`, `clippy` and
`--release`: clippy adds its own metadata on top of the numbers above.

### Largest crates (`du -sk <profile>/build/* | sort -rn`)

| Crate | debug | release | Pulled in by |
| --- | --- | --- | --- |
| `zbmk` (binary, test binary, copies) | 67 MiB | 11 MiB | — |
| `jsonschema` | 40 MiB | 25 MiB | zbmk (suite validation) |
| `zerocopy` | 30 MiB | 32 MiB | `ahash` ← `jsonschema`, `referencing`, `jsonschema-value` |
| `syn` | 17 MiB | 17 MiB | the derive macros (serde, schemars, clap, thiserror) |
| `regex-automata` + `regex-syntax` | 24 MiB | 22 MiB | `jsonschema` (`pattern` keyword), `fancy-regex` |
| `serde_core` | 10 MiB | 11 MiB | serde |
| `clap_builder` | 9 MiB | — | clap |
| `typenum` | 7 MiB | 7 MiB | `sha2` → `digest` → `generic-array` |

Largest single files: `libjsonschema-*.rlib` 33 MiB (debug), the debug binary 24 MiB and the
debug test binary 21 MiB, `libzerocopy-*.rlib` and `.rmeta` 15–16 MiB **each**, and two
incremental `dep-graph.bin` files of 12 MiB.

### Growth culprits

1. **Two profiles.** A release build doubles the dependency artifacts: `release/` is 40% of
   the total.
2. **`jsonschema` and its tree.** 74 of the 115 crates in the normal dependency graph come
   from `jsonschema` (regex engines, `fancy-regex`, `ahash` → `zerocopy`, `num`, `fraction`,
   `referencing`, …). It is the largest crate, and `zerocopy` behind it is the second.
3. **rlib + rmeta duplicates.** Each library is stored twice (`.rlib` with embedded metadata
   and `.rmeta`). The `[unstable] no-embed-metadata = true` in `~/.cargo/config.toml` that
   is meant to stop this is ignored on stable Rust; it works only with a nightly toolchain.
4. **Incremental state** (`debug/incremental/`, 53 MiB): two sessions, the binary and the
   test target.

## Measured options at the baseline

These were measured on the baseline tree, before the dependency cuts below.

| Variant | Settings | Total | Δ | Build time | release binary |
| --- | --- | --- | --- | --- | --- |
| baseline | as committed | 692 MiB | — | 26 s | 7.5 MiB |
| no dev debug info | `CARGO_PROFILE_DEV_DEBUG=0` | 677 MiB | −2% | 27 s | 7.5 MiB |
| no incremental | `CARGO_INCREMENTAL=0` | 650 MiB | −6% | 27 s | 7.5 MiB |
| both of the above | | 634 MiB | −8% | 27 s | 7.5 MiB |
| slim release | `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"` | 690 MiB | −0.4% | 59 s | **4.0 MiB** |
| everything above | | 631 MiB | −9% | 56 s | 4.0 MiB |
| **dev only, no release build** | skip `cargo build --release` | **414 MiB** | **−40%** | ~13 s less | — |
| **without `jsonschema`** | dependency removed (scratch experiment) | **312 MiB** | **−55%** | **13 s** | **2.1 MiB** |

The "without `jsonschema`" row was an experiment in a scratch copy where suite validation was
stubbed out. The real drop, with validation moved onto the Rust types, is in the next
section; it also cuts the normal dependency graph and halves the clean build time.

## After dropping `jsonschema`

| | Before | After | Δ |
| --- | --- | --- | --- |
| Unique normal crates (`cargo tree -e normal`) | 101 | 54 | −47 |
| `Cargo.lock` packages | 137 | 78 | −59 |
| `target/` after dev + tests + release | 693 MiB (709 648 KiB) | 326 MiB (334 076 KiB) | **−367 MiB (−53%)** |
| `debug/` | 414 MiB | 209 MiB | −205 MiB |
| `release/` | 279 MiB | 117 MiB | −162 MiB |
| Clean build time (the three commands) | 29.3 s | 15.0 s | **−14.3 s (−49%)** |
| Dev build only | 9.8 s | 5.8 s | −4.0 s |
| Release build only | 17.0 s | 7.1 s | −9.9 s |
| `debug/zbmk` | 23.9 MiB | 8.5 MiB | −15.4 MiB |
| `release/zbmk` | 7.5 MiB | 2.3 MiB | **−5.2 MiB (−69%)** |
| Dist-equivalent `zbmk` (fat LTO, strip, abort) | 4.0 MiB (4 164 240 B) | 1.2 MiB (1 217 872 B) | **−2.8 MiB (−71%)** |
| Dist-equivalent build time | 54.4 s | 17.3 s | −37.1 s |

Suite validation no longer depends on the `jsonschema` crate. Serde with
`deny_unknown_fields` and closed enums rejects unknown keys and bad enum values; newtypes
(`PositiveU32`, `PositiveU64`, `NonEmpty`) and `Suite::validate` enforce ranges, non-empty
lists and the semantic rules, and collect every such problem with a JSON pointer. The
committed JSON Schema is still generated from the types with `schemars` (`zbmk schema`) for
agents and editors; a test fails while it is stale.

## After turning off unused default features

On top of the change above, `clap` keeps `std`, `derive`, `help`, `usage` and
`error-context`, and drops `color` and `suggestions`; `sha2` is used with no default
features (the unused `oid` feature pulled `const-oid`); `toml` keeps `parse`, `serde` and
`std`, and drops `display` because zbmk only reads TOML suites (the `display` feature is turned back on later, when `zbmk init` starts writing suites). The CLI is unchanged: the
same flags and help text, without colour and typo suggestions.

| | After dropping `jsonschema` | After unused features | Δ |
| --- | --- | --- | --- |
| Unique normal crates (`cargo tree -e normal`) | 54 | 45 | −9 |
| `Cargo.lock` packages | 78 | 67 | −11 |
| `target/` after dev + tests + release | 326 MiB (334 076 KiB) | 318 MiB (326 080 KiB) | **−8 MiB (−2%)** |
| `debug/` | 209 MiB (213 864 KiB) | 205 MiB (209 528 KiB) | −4 MiB |
| `release/` | 117 MiB (120 208 KiB) | 114 MiB (116 548 KiB) | −4 MiB |
| Clean build time (the three commands) | 15.0 s | 14.6 s | −0.4 s |
| Dev build only | 5.8 s | 5.9 s | +0.1 s |
| Release build only | 7.1 s | 6.9 s | −0.2 s |
| `debug/zbmk` | 8.5 MiB (8 872 456 B) | 8.2 MiB (8 649 944 B) | −0.2 MiB |
| `release/zbmk` | 2.3 MiB (2 411 696 B) | 2.2 MiB (2 328 160 B) | −84 KiB |
| Dist-equivalent `zbmk` (fat LTO, strip, abort) | 1.2 MiB (1 217 872 B) | 1.1 MiB (1 201 296 B) | −16 KiB |
| Dist-equivalent build time | 17.3 s | 16.9 s | −0.4 s |

The build-time differences are within run-to-run noise. The dependency cut is the point of
this step; most of the remaining `target/` size is still `sysinfo` and its Apple `objc2-*`
crates.

## After replacing `sysinfo` with `libc`

RSS samples of the running child and the host fields in the report (`os`, `os_version`,
`kernel`, `arch`, `cpu_brand`, core counts and total memory) now come from `libc`
(`wait4(2)` was already used for peak RSS): `proc_pidinfo` and `sysctl` on macOS, and
`/proc/<pid>/statm`, `/proc/cpuinfo`, `/proc/meminfo` and `/etc/os-release` on Linux.
The report schema is unchanged. Two tests cover the current process RSS and a filled host
snapshot.

| | After unused features | After dropping `sysinfo` | Δ |
| --- | --- | --- | --- |
| Unique normal crates (`cargo tree -e normal`) | 45 | 41 | −4 |
| `Cargo.lock` packages | 67 | 47 | −20 |
| `target/` after dev + tests + release | 318 MiB (326 080 KiB) | 302 MiB (308 892 KiB) | **−16 MiB (−5%)** |
| `debug/` | 205 MiB (209 528 KiB) | 197 MiB (201 348 KiB) | −8 MiB |
| `release/` | 114 MiB (116 548 KiB) | 105 MiB (107 540 KiB) | −9 MiB |
| `debug/zbmk` | 8.2 MiB (8 649 944 B) | 8.0 MiB (8 341 416 B) | −0.3 MiB |
| `release/zbmk` | 2.2 MiB (2 328 160 B) | 2.1 MiB (2 249 888 B) | −76 KiB |
| Dist-equivalent `zbmk` (fat LTO, strip, abort) | 1.1 MiB (1 201 296 B) | 1.1 MiB (1 166 320 B) | −34 KiB |
| Dist-equivalent build time | 16.9 s | 17.1 s | +0.2 s |

Clean three-command wall times on this step (20.1 s, then 22.7 s on a re-run) were taken
with a host load average around 20 and are not comparable to the 14.6 s figure above,
which was measured earlier on a quieter machine. This step compiles four fewer crates,
including the Apple `objc2-*` stack, so the longer wall clock is load, not the change.

## Applied build-workflow changes (pull request #2)

These do not change the dependency graph. They are applied in this change:

1. **`just bench` uses a dev build.** zbmk measures child processes; its own optimization
   level does not change wall clock, CPU time or RSS of the runtimes it runs, so the
   example suites run fine from the dev build. Skipping `cargo build --release` keeps
   `release/` out of a day-to-day `target/` (279 MiB at the baseline, 105 MiB after the
   dependency cuts).
2. **A separate `dist` profile** (fat LTO, one codegen unit, `strip`, `panic = "abort"`)
   for distributed binaries, plus `just dist` (`cargo build --locked --profile dist`).
   zbmk has no `catch_unwind` and no panics outside tests, so abort changes nothing
   observable. The profile is separate instead of replacing `release`, because it roughly
   doubles the release build time (the convention in `rust.md`). A `dist` build in a fresh
   directory at the baseline took 47 s, produced a 4 164 240-byte binary and ran
   `suites/cli.toml` successfully. After the dependency cuts the same flags produce a
   1.1 MiB (1 166 320 B) binary.

## Smaller or situational options

- **`CARGO_INCREMENTAL=0`** saves the incremental cache (53 MiB, −6% at the baseline) but
  makes every edit-compile cycle rebuild the zbmk crate from scratch. Worth it in CI (where
  `Swatinem/rust-cache` already turns incremental off), not on a development machine. Not
  applied.
- **`debug = 0` in the dev profile** saves 14 MiB (−2%) at the baseline on top of
  `line-tables-only`, at the price of panic backtraces without line numbers. Not applied.
- **`no-embed-metadata`** (nightly `-Zno-embed-metadata` or the `[unstable]` key already in
  `~/.cargo/config.toml`) would drop the duplicate metadata inside every `.rlib`; it does
  nothing on the stable 1.100.0 toolchain this project pins. Not measured.
- **sccache** (installed through mise, 0.18.0) does not shrink `target/`: Cargo still copies
  every artifact into the target directory, and sccache adds its own cache (10 GiB limit by
  default). It speeds up rebuilds across worktrees and clean CI runs. Not applied.
- **A shared target directory** (`build.target-dir`, commented out in `~/.cargo/config.toml`)
  lets several projects reuse identical dependency builds, which saves disk across repos but
  not inside one. Builds then lock each other. Not applied.
- **Cleaning.** `cargo clean --release` drops `release/` when a release build was made once;
  `cargo sweep` (in mise for other pyrlyn repos) removes artifacts unused for N days.

## Final state

With `jsonschema` removed, unused default features turned off, and `sysinfo` replaced, a
clean `cargo build`, `cargo test` and `cargo build --release` leaves **302 MiB** in
`target/` instead of 693 MiB, and produces a **2.1 MiB** release binary (1.1 MiB with the
`dist` profile) instead of 7.5 MiB (4.0 MiB). Unique normal crates are **41** instead of
101. Comparable quiet-machine clean build time after the feature trim was **15 s** instead
of 29 s. The day-to-day cycle (`cargo build`, `cargo test`, `just bench`) can skip the
release profile and leave about **197 MiB** (`debug/` after the dependency cuts) instead of
building `release/` as well; `just dist` produces the stripped 1.1 MiB binary.
