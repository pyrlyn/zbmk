# zbmk task runner. `just` lists the recipes.

default:
    @just --list

# Format, lint with warnings as errors, and test.
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test --all-targets

# Regenerate the committed JSON Schemas from the Rust types.
schema:
    cargo run -q -- schema --write schema/zbmk-suite.schema.json
    cargo run -q -- schema --report --write schema/zbmk-report.schema.json

# Rebuild guests/*.wasm from the .wat sources (needs wasm-tools from mise).
guests:
    for f in guests/*.wat; do wasm-tools parse "$f" -o "${f%.wat}.wasm"; done

# Run an example suite: `just bench server`, `just bench mobile`. A dev build on purpose: zbmk
# measures child processes, so its own optimization level does not change the numbers, and
# skipping the release build keeps the release/ artifacts out of target/
# (105 MiB after the later dependency cuts; docs/TARGET_SIZE.md).
bench suite *args:
    cargo run -q -- run suites/{{suite}}.toml {{args}}

# Stripped, LTO-optimized binary for distribution: target/dist/zbmk.
dist:
    cargo build --locked --profile dist
