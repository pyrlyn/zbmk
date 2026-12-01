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
# The HTTP component is a separate recipe (`just http-hello-wasm`): it needs
# cargo-component and is documented in docs/HTTP_LOAD.md.
guests:
    for f in guests/*.wat; do wasm-tools parse "$f" -o "${f%.wat}.wasm"; done
    just blake3-wasm

# Compile the blake3 guest and check official test vectors on the host.
blake3-wasm:
    rustc --edition 2024 --test guests/blake3/hash.rs -o target/blake3-hash-test
    ./target/blake3-hash-test
    rustc --edition 2021 --target wasm32-unknown-unknown -C opt-level=3 -C lto=fat -C panic=abort -C strip=symbols --crate-type cdylib -o guests/blake3.wasm guests/blake3/wasm.rs

# Rebuild guests/http_hello.wasm (needs cargo-component; see docs/HTTP_LOAD.md).
http-hello-wasm:
    cargo component build --release --manifest-path guests/http_hello/Cargo.toml
    cp guests/http_hello/target/wasm32-wasip1/release/http_hello.wasm guests/http_hello.wasm

# Run an example suite: `just bench server`, `just bench mobile`. A dev build on purpose: zbmk
# measures child processes, so its own optimization level does not change the numbers, and
# skipping the release build keeps the release/ artifacts out of target/
# (105 MiB after the later dependency cuts; docs/TARGET_SIZE.md).
bench suite *args:
    cargo run -q -- run suites/{{suite}}.toml {{args}}

# Stripped, LTO-optimized binary for distribution: target/dist/zbmk.
dist:
    cargo build --locked --profile dist
