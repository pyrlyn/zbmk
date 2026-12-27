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

## Documentation

Docs and specs are kept in Obsidian format. The repository root is the vault (`.obsidian/`);
notes live in `docs/` and start from `docs/Home.md`.

- Every note starts with YAML frontmatter: `title` and `tags` (the repository name plus the note
  type: `moc`, `overview`, `architecture`, `module`, `guide`, `reference`, `spec`, `research` or
  `adr`).
- Link notes with wiki-links (`[[Note]]`, `[[Note#Heading]]`, `[[Note|text]]`) and embed with
  `![[file]]`. Use Markdown links only for URLs and for source files and folders.
- Every new note is linked from `docs/Home.md` or from a note it links to. No orphan notes and no
  broken wiki-links.
- `README.md`, `AGENTS.md`, `CONTRIBUTING.md`, the changelog and the plan files stay plain GitHub
  Markdown.
- A change that alters behavior a note describes updates that note in the same pull request.

## CI workflows

`.github/workflows/*.yml` are generated from the CUE package in `ci/cue`, which takes the shared
rules from [pyrlyn/ci](https://github.com/pyrlyn/ci). Edit the CUE, never the YAML:

```bash
bash ci/cue/gen.sh         # write the workflows
bash ci/cue/gen.sh check   # fail when they differ
bash ci/cue/gen.sh update  # take the newest pyrlyn/ci, then write them
```
