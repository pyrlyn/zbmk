---
title: "HTTP load case"
tags:
  - zbmk
  - reference
---

# HTTP load case

This document describes the `http-hello` benchmark in `suites/four-engines.toml`:
a minimal HTTP server running as a Wasm guest, measured under sustained load
on every engine configuration in that suite.

## What is measured

For each engine configuration, zbmk starts one guest server process, then for
each concurrency level in `LOAD_CONCURRENCY` (`1`, `8`, `32`, `128`):

1. An unmeasured warm-up of `LOAD_WARMUP_MS` (1000 ms) at that concurrency.
2. A measured window of `LOAD_DURATION_MS` (5000 ms).

Each window begins after all client workers are ready and their initial TCP
connection attempts have returned, so client setup cannot consume the request
measurement window. Failed initial attempts are retried during measurement.

During the measured window the built-in load client records:

- requests completed and how many succeeded
- requests per second (`ok` / elapsed seconds)
- request duration p50, p95, p99 and max (request write to the last response
  byte; lower is better). `max` is the single longest successful request in
  that concurrency window. In JSON this is `request_duration_ns` (and the
  older `latency_ns` field, which holds the same summary).
- TTFB p50, p95 and p99 (connect or request write to the first response byte;
  lower is better)
- peak RSS of the **server** process (sampled while the load runs)

Before warm-up, zbmk issues one request on a fresh connection and records
`cold_ttfb_ns`: connect start to the first response byte. See
[[TTFB|`docs/TTFB.md`]].

The engine columns are always present. A config that cannot serve is
marked `pending` or `unavailable` with a reason, never silently omitted.

## Engines

| Config | How the server is started | Typical status today |
| --- | --- | --- |
| Wasmtime AOT | `wasmtime compile` to `.cwasm`, then `wasmtime serve --allow-precompiled --addr 127.0.0.1:<port>` | ok when `guests/http_hello.wasm` is present |
| kwa AOT | not implemented (roadmap T17) | `pending (T17)` |
| Wasmtime Pulley | `wasmtime serve --target pulley64 --addr 127.0.0.1:<port>` if the installed wasmtime accepts that target | ok when the guest is present and Pulley is supported |
| kwa interpreter | no WASI / sockets / `wasi:http` | `unavailable`: needs WASI (step 5) |
| kwa register bytecode | same as the interpreter for HTTP | `unavailable`: needs WASI (step 5), or `pending` if the register build itself is not ready |

The listen address is always `127.0.0.1` on an ephemeral port reserved just
before spawn. Cold-start of the server (bind and first accept) is not a
micro-benchmark metric here; the object of the case is sustained load.

## Load client

The client lives in `src/load.rs`. It uses only the Rust standard library:
one thread per connection, `std::net::TcpStream`, HTTP/1.1 `GET` with
keep-alive, and latency timed around each request. For close-delimited bodies,
the client reads through EOF and opens a new connection for the next request.

`wrk`, `oha` and `hey` were not required. If those tools are present they
are not used, so the numbers stay reproducible from the same source.

A request is a success only when the status matches `expected_status`
(default 200) and, when `expected_body` is set, the body contains that text.
The suite sets `expected_body = "hello"`.

## Guest server

Source: `guests/http_hello/`. It is a `wasi:http` proxy component that
answers every request with `200` and a small fixed `text/plain` body
(`hello\n`). The compiled component is committed as `guests/http_hello.wasm`.

Building it needs:

- `cargo-component` (the official `wasi:http` proxy adapter)
- the `wasm32-wasip1` target, which `cargo component` uses to produce that
  adapter-wrapped component

The `wasm32-wasip2` target can also be installed. A plain
`cargo build --target wasm32-wasip2` artifact exports
`wasi:http/incoming-handler`, but it also imports `wasi:cli/environment`,
which `wasmtime serve` rejects. The committed `.wasm` is therefore the
`cargo component` output, not the raw wasip2 build.

When the tools are available:

```sh
just http-hello-wasm
```

which is:

```sh
cd guests/http_hello
cargo component build --release
cp target/wasm32-wasip1/release/http_hello.wasm ../http_hello.wasm
```

If `guests/http_hello.wasm` is missing, the Wasmtime columns are marked
unavailable with a pointer to this document, and the run continues.

## Why kwa is unavailable

kwa's interpreter (PR #5) executes import-free core Wasm modules. It has no
WASI, no sockets and no `wasi:http` implementation yet; those are a later
step in the improvement plan. The HTTP case therefore does not invent a
host shim: the kwa columns stay in the table as `unavailable` (`needs WASI
(step 5)`). kwa AOT stays `pending (T17)`.

## Percentiles

p50, p95 and p99 of request duration and TTFB use zbmk's usual method: the
samples are sorted, then the value is linearly interpolated between ranks
with `rank = (p / 100) * (n - 1)` (the default in spreadsheets and NumPy).
`max` is the largest sample, not a percentile. See `src/stats.rs` and
[[TTFB|`docs/TTFB.md`]].
