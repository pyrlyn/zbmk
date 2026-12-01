# target/ size

What fills zbmk's `target/` directory, and what shrinks it, measured on 2026-12-01 on an
Apple M3 Max (macOS 27.0.1, aarch64-apple-darwin), Rust 1.100.0. The baseline is commit
`a486e88` (pull request #1). Later rows are stacked on that commit: first dropping
`jsonschema`, then turning off unused default features of crates that remain, then
replacing `sysinfo` with `libc`, `sysctl` and `/proc`.

## Method

Every variant builds into its own fresh directory (`CARGO_TARGET_DIR=target/size/<variant>`)
with the same three commands, then `du -sk` per subdirectory:

```sh
cargo build --locked                 # dev binary
cargo test --locked --no-run         # test binaries
cargo build --locked --release       # release binary
```

Times are wall-clock seconds with a warm registry cache (all crates already downloaded) and
do not include clippy. "Dist" binaries were measured in a separate directory with the same
flags as the `dist` profile proposed in pull request #2, applied through environment
variables so this repository's manifest stays unchanged:

`CARGO_PROFILE_RELEASE_LTO=fat`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`,
`CARGO_PROFILE_RELEASE_STRIP=true`, `CARGO_PROFILE_RELEASE_PANIC=abort`.

Cargo 1.100 uses the new build-directory layout: dependency artifacts live in
`<profile>/build/<crate>/<hash>/out/` instead of `<profile>/deps/`, so there is no `deps/`
directory and `build/` holds nearly everything.

Dependency counts below are unique crates from `cargo tree -e normal --prefix none` (the
normal graph, including zbmk itself) and the number of `[[package]]` entries in `Cargo.lock`.

## Before and after dropping `jsonschema`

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

## Other ways to shrink `target/`

These were measured earlier on the same machine (pull request #2) and are not applied in
this change:

1. **Do not build the release profile for day-to-day work.** Skipping
   `cargo build --release` drops `release/` (279 MiB before this change, 117 MiB after).
   zbmk measures child processes; its own optimization level does not change wall clock,
   CPU time or RSS of the runtimes it runs.
2. **A separate `dist` profile** (fat LTO, one codegen unit, `strip`, `panic = "abort"`)
   for distributed binaries. That profile lives in pull request #2; the dist-equivalent
   sizes in the table above use the same flags.
3. **`CARGO_INCREMENTAL=0`** saves the incremental cache (about 50 MiB in the earlier
   measurement) but makes every edit-compile cycle rebuild the zbmk crate from scratch.
   Worth it in CI, not on a development machine.
4. **`debug = 0` in the dev profile** saves a little on top of `line-tables-only`, at the
   price of panic backtraces without line numbers.

## After turning off unused default features

On top of the change above, `clap` keeps `std`, `derive`, `help`, `usage` and
`error-context`, and drops `color` and `suggestions`; `sha2` is used with no default
features (the unused `oid` feature pulled `const-oid`); `toml` keeps `parse`, `serde` and
`std`, and drops `display` because zbmk only reads TOML suites. The CLI is unchanged: the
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

## Final state

With `jsonschema` removed, unused default features turned off, and `sysinfo` replaced, a
clean `cargo build`, `cargo test` and `cargo build --release` leaves **302 MiB** in
`target/` instead of 693 MiB, and produces a **2.1 MiB** release binary (1.1 MiB with the
dist-equivalent flags) instead of 7.5 MiB (4.0 MiB). Unique normal crates are **41**
instead of 101. Comparable quiet-machine clean build time after the feature trim was
**15 s** instead of 29 s.
