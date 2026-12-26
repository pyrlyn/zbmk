---
title: "Node-to-node (n2n) benchmarks"
tags:
  - zbmk
  - reference
---

# Node-to-node (`n2n`) benchmarks

A third case kind, next to `invoke` (a function call or one-shot command) and
`http_load` (an HTTP server under sustained load). The process under test
exchanges messages with another node. It is not HTTP and not a one-shot
command.

## What is measured

zbmk is the peer by default: it sends a scripted list of payloads and checks
each reply. You can also start a second process (`peer_command`) on TCP so the
node talks to a real peer while zbmk still drives and times the script as a
client.

On each connection (or stdio session) the message list is played `count` times.
`concurrency` is the number of parallel TCP connections, or of node processes
for stdio.

Per case the report records:

| Field | Meaning |
| --- | --- |
| `transport` | `tcp` or `stdio` |
| `concurrency`, `count` | as configured |
| `exchanges` | `ok + mismatch + timeout + failed` |
| `ok` | replies that matched `expect` |
| `mismatch` | a complete reply that did not match |
| `timeout` | no complete reply within `exchange_timeout_ms`. It never changes the result of a later message; see [After a timeout](#after-a-timeout) |
| `failed` | connect, I/O or crash errors that are not a clean timeout or mismatch |
| `correctness_ratio` | `ok / exchanges` (0 when nothing ran) |
| `exchange_ns` | round-trip time from send to a complete matching reply, over `ok` exchanges only. Lower is better. The summary includes min, max, mean, sample stddev, p50, p95 and p99. `null` when no exchange succeeded. |

Invoke metrics (`metrics`, `runs`, `cold_start`) and HTTP load metrics (`load`)
are absent on an `n2n` case. `n2n` is absent on the other kinds.

Report `format_version` is 5.

Percentiles use zbmk's usual method: sort the samples and interpolate linearly
at rank `(p / 100) * (n - 1)` (the default in spreadsheets and NumPy). See
[[TTFB|`docs/TTFB.md`]].

A case is `ok` only when every exchange matched. Pending and unavailable
runtimes still appear as columns, with the reason, the same as for the other
kinds.

## Transport

- **TCP.** zbmk binds a free localhost port, expands `{addr}` and `{port}` in
  `command` (and `peer_command` when set), starts the node, waits until the
  port accepts connections, then opens `concurrency` client connections. Use
  `{addr}` as `127.0.0.1:PORT` (for `--listen {addr}`) or `{port}` alone.
- **stdio.** zbmk starts one node process per concurrent session and talks on
  that process's stdin/stdout. Suite validation rejects `peer_command` because zbmk is the peer.
  On Unix zbmk waits for the reply with `poll(2)`. On Windows it checks the pipe once a
  millisecond, so stdio exchange times there are rounded up to that interval.

Node and peer stderr is discarded so diagnostic output cannot block an exchange.
Replies are read until a newline (or EOF after some bytes). `match = "exact"`
compares the whole reply, including the newline if you put it in `expect`.
`match = "line"` (default is `exact`) ignores a trailing CR/LF. Invalid UTF-8
counts as a mismatch, even when the expected line is empty.

### After a timeout

The missing reply may still arrive, or may never come. Before the next message zbmk waits up
to `exchange_timeout_ms` more, outside the measured time, and then goes on in one of two ways:

- The late reply arrives: zbmk drops it and keeps the session.
- It does not arrive: zbmk replaces the session, with a new connection for TCP or a new node
  process for stdio. State that the node kept for the old session is lost, and a TCP node has
  to accept another connection. If the new session cannot be opened, the message counts as
  `failed` and zbmk tries again with the next one.

The first exchange of a stdio process includes the time the process needs to start. If a node
needs longer than twice `exchange_timeout_ms` for that, every exchange times out: raise the
timeout.

## Suite shape

```toml
[[runtimes]]
name = "sh"
kind = "cli"
command = ["/bin/sh", "-c", "{args}"]
version_args = []

[[benchmarks]]
name = "echo-stdio"
kind = "n2n"

[benchmarks.n2n]
transport = "stdio"          # or "tcp"
command = ["/bin/sh", "-c", "while IFS= read -r line; do printf '%s\n' \"$line\"; done"]
# peer_command = ["./peer", "--connect", "{addr}"]   # TCP only, optional
count = 8
concurrency = 2
exchange_timeout_ms = 1000
ready_timeout_ms = 10000     # TCP accept wait; ignored for stdio

[[benchmarks.n2n.messages]]
send = "hello\n"
expect = "hello\n"
match = "line"               # "exact" or "line"
```

`n2n.command` is required and must be non-empty. A Wasm `module` is not
required (the node is a host process). The runtime still appears as a column;
a `cli` runtime is the usual choice. An `n2n` table on a non-`n2n` benchmark
is an error, as is `kind = "n2n"` without the table, an empty `messages`
list, or `count` / `concurrency` of 0.

The committed example is [`suites/n2n.toml`](../suites/n2n.toml). The unit
tests compile `tests/fixtures/echo_node.rs` (a std-only line echo; its header
lists the options) and cover stdio, TCP, mismatch, timeout, a late reply, a
lost reply, a slow start, a peer crash, and a known-delay RTT.

## HTML and text reports

The comparison table for an `n2n` case shows transport, correctness, the
ok/mismatch/timeout/failed counts, and exchange p50 / p95 / p99 / max (labelled
lower-is-better). The terminal summary labels the exchange times `ex p50`,
`ex p95`, `ex p99` and `ex max`.
