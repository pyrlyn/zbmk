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

# Run an example suite with a release build: `just bench server`, `just bench mobile`.
bench suite *args:
    cargo run --release -q -- run suites/{{suite}}.toml {{args}}
