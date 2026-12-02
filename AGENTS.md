# Agent notes

Start with [`README.md`](README.md): what zbmk measures, the config formats and the limits.

## Workflow

- Tools come from [`mise.toml`](mise.toml). After `mise install`, run checks with
  `mise run check` (or `mise exec -- just check`) and an example suite with
  `mise run bench -- cli`.
- One task, one branch, one pull request into `main`. Never push to `main` directly, never
  force-push, never merge: the owner merges on an explicit command.
- Before opening a pull request: `mise run check` (`cargo fmt --check`, `cargo clippy
  --all-targets -- -D warnings`, `cargo test --all-targets`) and a real run of an example
  suite (`mise run bench -- cli`). Put the commands and their output in the description.
- Conventional Commits in English. No agent co-author trailers.


## Releases

- The version is `version` in [`Cargo.toml`](Cargo.toml). How to cut a release,
  the archive names and the Homebrew / mise / ketch install commands are in
  [`docs/release.md`](docs/release.md).
- `mise run package` (or `just package`) builds the host archive only. The
  `release` workflow builds all three CI targets. Do not push a tag from a
  laptop: publishing the draft GitHub Release creates it.
- Do not invent Homebrew `url` or `sha256` values. The tap formula can be
  opened only after the GitHub Release assets exist.

## Standards

- Rust only; no Python, no shell scripts beyond one-line `Justfile` recipes.
- Every file opens with a `//!` header saying what it owns. No `unwrap`, `expect` or `panic!`
  outside tests (enforced by `[lints.clippy]`). No magic numbers: named `const` values.
- `config.rs` is the only module that parses a suite. A change to the suite or report types
  regenerates the committed schema (`just schema`); a test fails while it is stale.
- Only the binary prints. The library returns `zbmk::Error`; `anyhow` and `clap` stay in
  `main.rs`.
- A new crate needs the owner's approval and a row in [`toolchain.md`](toolchain.md).
- Install nothing on the owner's machine and delete nothing outside this repository without
  explicit permission.
