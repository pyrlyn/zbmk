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
# Also rebuilds guests/blake3.wasm when rustc has wasm32-unknown-unknown.
# The HTTP component is documented in docs/HTTP_LOAD.md and is not built here
# (it needs wasm32-wasip2 and cargo-component, which must not be installed
# automatically).
guests:
    for f in guests/*.wat; do wasm-tools parse "$f" -o "${f%.wat}.wasm"; done
    just blake3-wasm

# Compile the blake3 guest and check official test vectors on the host.
blake3-wasm:
    rustc --edition 2024 --test guests/blake3/hash.rs -o target/blake3-hash-test
    ./target/blake3-hash-test
    rustc --edition 2021 --target wasm32-unknown-unknown -C opt-level=3 -C lto=fat -C panic=abort -C strip=symbols --crate-type cdylib -o guests/blake3.wasm guests/blake3/wasm.rs

# Run an example suite with a release build: `just bench server`, `just bench mobile`.
bench suite *args:
    cargo run --release -q -- run suites/{{suite}}.toml {{args}}
