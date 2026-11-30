# target/ size

What fills zbmk's `target/` directory, and what shrinks it, measured on 2026-12-01 on an
Apple M3 Max (macOS 27.0.1, aarch64-apple-darwin), Rust 1.100.0, at commit `9919736` plus the
CI change of pull request #1.

## Method

Every variant builds into its own fresh directory (`CARGO_TARGET_DIR=target/size/<variant>`)
with the same three commands, then `du -sk` per subdirectory:

```sh
cargo build --locked                 # dev binary
cargo test --locked --no-run         # test binaries
cargo build --locked --release       # release binary
```

Profile settings are switched with `CARGO_PROFILE_*` environment variables, so the committed
manifest is untouched while measuring. Times are wall-clock seconds with a warm registry
cache (all crates already downloaded) and do not include clippy.

Cargo 1.100 uses the new build-directory layout: dependency artifacts live in
`<profile>/build/<crate>/<hash>/out/` instead of `<profile>/deps/`, so there is no `deps/`
directory and `build/` holds nearly everything.

## Baseline

Dev profile as committed (`debug = "line-tables-only"`, dependencies without debug info),
release profile at Cargo defaults.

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

## Measured options

| Variant | Settings | Total | Δ | Build time | release binary |
| --- | --- | --- | --- | --- | --- |
| baseline | as committed | 692 MiB | — | 26 s | 7.5 MiB |
| no dev debug info | `CARGO_PROFILE_DEV_DEBUG=0` | 677 MiB | −2% | 27 s | 7.5 MiB |
| no incremental | `CARGO_INCREMENTAL=0` | 650 MiB | −6% | 27 s | 7.5 MiB |
| both of the above | | 634 MiB | −8% | 27 s | 7.5 MiB |
| slim release | `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"` | 690 MiB | −0.4% | 59 s | **4.0 MiB** |
| everything above | | 631 MiB | −9% | 56 s | 4.0 MiB |
| **dev only, no release build** | skip `cargo build --release` | **414 MiB** | **−40%** | ~13 s less | — |
| **without `jsonschema`** | dependency removed (experiment, see below) | **312 MiB** | **−55%** | **13 s** | **2.1 MiB** |

The "without `jsonschema`" row is an experiment in a scratch copy where suite validation was
stubbed out; it is not a change in this repository. It also cuts the normal dependency graph
from 115 to 61 crates and halves the clean build time.

## The three most effective changes

1. **Do not build the release profile for day-to-day work: −278 MiB (−40%).** zbmk measures
   child processes; its own optimization level does not change wall clock, CPU time or RSS
   of the runtimes it runs, so the example suites run fine from the dev build. **Applied:**
   `just bench` now runs the dev build.
2. **Drop `jsonschema` and validate with the types: −380 MiB (−55%), release binary 7.5 →
   2.1 MiB, clean build 26 → 13 s.** Serde with `deny_unknown_fields` already rejects
   unknown keys and bad enum values; the remaining schema constraints (`runs ≥ 1`,
   `timeout_ms ≥ 1`, `sample_interval_ms ≥ 1`, a non-empty benchmark list) would become
   checks in `config.rs`, or newtypes such as `NonZeroU32` that schemars also turns into
   `minimum: 1`. The committed JSON Schema stays generated and committed for agents and
   editors; zbmk would just stop running a generic validator over input. Errors would lose
   the JSON-pointer list (serde reports the first error with line and column). **Not
   applied:** it changes the validation behaviour that was asked for, so it needs the
   owner's decision.
3. **A separate `dist` profile for distributed binaries: release binary 7.5 → 4.0 MiB
   (−47%).** Fat LTO, one codegen unit, `strip`, `panic = "abort"` (zbmk has no
   `catch_unwind` and no panics outside tests, so abort changes nothing observable).
   It roughly doubles the release build time, so it is a separate profile instead of
   replacing `release` (the convention in `rust.md`). **Applied:** `[profile.dist]` in
   `Cargo.toml` and `just dist`; a `dist` build in a fresh directory took 47 s, produced a
   4 164 240-byte binary and ran `suites/cli.toml` successfully.

## Smaller or situational options

- **`CARGO_INCREMENTAL=0`** saves 53 MiB (−6%) but makes every edit-compile cycle rebuild
  the zbmk crate from scratch. Worth it in CI (where `Swatinem/rust-cache` already turns
  incremental off), not on a development machine. Not applied.
- **`debug = 0` in the dev profile** saves 14 MiB (−2%) on top of `line-tables-only`, at the
  price of panic backtraces without line numbers. Not applied.
- **`no-embed-metadata`** (nightly `-Zno-embed-metadata` or the `[unstable]` key already in
  `~/.cargo/config.toml`) would drop the duplicate metadata inside every `.rlib`; it does
  nothing on the stable 1.100.0 toolchain this project pins. Not measured.
- **Fewer features.** `jsonschema` is already built without default features (no network
  resolver) and `sysinfo` with only `system`; clap's default features (`color`, `suggestions`,
  `help`, `usage`, `error-context`) cost little (`clap_builder` is 9 MiB). Nothing left worth
  trimming short of option 2.
- **sccache** (installed through mise, 0.18.0) does not shrink `target/`: Cargo still copies
  every artifact into the target directory, and sccache adds its own cache (10 GiB limit by
  default). It speeds up rebuilds across worktrees and clean CI runs. Not applied.
- **A shared target directory** (`build.target-dir`, commented out in `~/.cargo/config.toml`)
  lets several projects reuse identical dependency builds, which saves disk across repos but
  not inside one. Builds then lock each other. Not applied.
- **Cleaning.** `cargo clean --release` drops `release/` (279 MiB) when a release build was
  made once; `cargo sweep` (in mise for other pyrlyn repos) removes artifacts unused for N
  days.

## Final state

With the changes applied here, the day-to-day cycle (`cargo build`, `cargo test`,
`just bench`) leaves **414 MiB** in `target/` instead of 692 MiB, and `just dist` produces a
4.0 MiB binary instead of 7.5 MiB. Removing `jsonschema` (option 2) would bring the dev-only
cycle to about 196 MiB (measured: 200 552 KiB for `debug/` without it).
