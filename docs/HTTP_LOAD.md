# HTTP load case

This document describes the `http-hello` benchmark in `suites/four-engines.toml`:
a minimal HTTP server running as a Wasm guest, measured under sustained load
on every engine configuration in that suite.

## What is measured

For each engine configuration, zbmk starts one guest server process, then for
each concurrency level in `LOAD_CONCURRENCY` (`1`, `8`, `32`, `128`):

1. An unmeasured warm-up of `LOAD_WARMUP_MS` (1000 ms) at that concurrency.
2. A measured window of `LOAD_DURATION_MS` (5000 ms).

During the measured window the built-in load client records:

- requests completed and how many succeeded
- requests per second (`ok` / elapsed seconds)
- request latency p50, p95 and p99
- peak RSS of the **server** process (sampled while the load runs)

The four engine columns are always present. A config that cannot serve is
marked `pending` or `unavailable` with a reason, never silently omitted.

## Engines

| Config | How the server is started | Typical status today |
| --- | --- | --- |
| Wasmtime AOT | `wasmtime compile` to `.cwasm`, then `wasmtime serve --allow-precompiled --addr 127.0.0.1:<port>` | ok once the guest component is built |
| kwa AOT | not implemented (roadmap T17) | `pending (T17)` |
| Wasmtime Pulley | `wasmtime serve --target pulley64 --addr 127.0.0.1:<port>` if the installed wasmtime accepts that target | ok once the guest is built, otherwise the same missing-guest reason |
| kwa interpreter | no WASI / sockets / `wasi:http` | `unavailable`: needs WASI (step 5) |
| kwa register bytecode | same as the interpreter for HTTP | `unavailable`: needs WASI (step 5), or `pending` if the register build itself is not ready |

The listen address is always `127.0.0.1` on an ephemeral port reserved just
before spawn. Cold-start of the server (bind and first accept) is not a
micro-benchmark metric here; the object of the case is sustained load.

## Load client

The client lives in `src/load.rs`. It uses only the Rust standard library:
one thread per connection, `std::net::TcpStream`, HTTP/1.1 `GET` with
keep-alive, and latency timed around each request.

`wrk`, `oha` and `hey` were not required. If those tools are present they
are not used, so the numbers stay reproducible from the same source.

A request is a success only when the status matches `expected_status`
(default 200) and, when `expected_body` is set, the body contains that text.

## Guest server

Source: `guests/http_hello/`. It is a `wasi:http` proxy component that
answers every request with `200` and a small fixed `text/plain` body
(`hello\n`).

Building it needs tools that are **not** installed by zbmk and must not be
installed without permission:

- Rust target `wasm32-wasip2` (`rustup target add wasm32-wasip2`)
- `cargo-component` (or an equivalent `wasi:http` component toolchain)

When those are available:

```sh
cd guests/http_hello
cargo component build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/http_hello.wasm ../http_hello.wasm
```

The suite points at `guests/http_hello.wasm`. If that file is missing, the
Wasmtime columns are marked unavailable with a pointer to this document,
and the run continues.

## Why kwa is unavailable

kwa's interpreter (PR #5) executes import-free core Wasm modules. It has no
WASI, no sockets and no `wasi:http` implementation yet; those are a later
step in the improvement plan. The HTTP case therefore does not invent a
host shim: the kwa columns stay in the table as `unavailable` (`needs WASI
(step 5)`).
