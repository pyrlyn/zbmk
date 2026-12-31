---
title: zbmk documentation
tags:
  - zbmk
  - moc
---

# zbmk documentation

zbmk is a benchmark framework for any command-line program, written in Rust. This note is the
map of the vault: every note is linked from here.

## Start here

- [[Overview]]: what zbmk is, who it is for and what works today.
- [[Usage]]: installing, the four commands, writing a suite, reading the reports.
- [[Build]]: toolchain, build, checks and what CI runs.
- [[remaining-work|Remaining work]]: what is left before and after the first release.

## How it works

- [[Architecture]]: the components, how a `zbmk run` flows through them, design decisions.
- [[Modules]]: one section per source module, with entry points and dependencies.

## Measurements and case kinds

- [[TTFB]]: time to first response for invoke and HTTP cases.
- [[HTTP_LOAD]]: the `http_load` case, the load client and the `wasi:http` guest.
- [[N2N]]: node-to-node exchanges over TCP or stdio.

## Maintenance

- [[release]]: cutting a release, archive names, Homebrew, mise and ketch entries.
- [[TARGET_SIZE]]: what fills `target/` and what shrinks it.

## Files outside the vault notes

- [`README.md`](../README.md): the full user reference (metrics, suite formats, limitations).
- [`AGENTS.md`](../AGENTS.md): workflow and coding standards for contributors.
- [`toolchain.md`](../toolchain.md): every program, crate and GitHub Action, with its reason.
- [`CHANGELOG.md`](../CHANGELOG.md): release notes.
- [`schema/`](../schema): the generated suite and report JSON Schemas.
- [`suites/`](../suites): example suites.
- [`docs/sample/`](sample): sample HTML and JSON reports (`format_version` 1).
