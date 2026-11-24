# ryml — native Rust port of rapidyaml

A from-scratch, safe-Rust reimplementation of
[rapidyaml](https://github.com/biojppm/rapidyaml) (ryml) 0.16.0: a zero-copy
YAML/JSON parser, tree, emitter and reference resolver.

- Crate: [`crates/ryml`](crates/ryml) — `#![forbid(unsafe_code)]`, `#![no_std]`,
  three build tiers (`std`, `alloc`, no-alloc).
- Baseline: rapidyaml 0.16.0 at commit
  `9eb7ceb2af8211207ec9e93343e087586946f36f`, vendored as the read-only
  submodule `ext/rapidyaml` and used only to build the differential oracle
  (`tools/oracle-cpp`) and the C++ benchmark baselines. No Rust crate depends
  on it.
- Licence: MIT, with the original rapidyaml copyright and permission notice
  retained in [LICENSE](LICENSE).

## Layout

| Path | Contents |
|---|---|
| `crates/ryml` | the published core crate |
| `tools/gate` | per-phase gate command: `cargo run -p gate -- phase-0` |
| `tools/oracle-cpp` | dev-only C++ differential oracle (CMake, not published) |
| `benches/` | benchmark corpus, recorded baselines, harness (Phase 7) |
| `fuzz/` | cargo-fuzz targets (Phase 6), nightly pinned locally |
| `fixtures/yaml-test-suite` | vendored YAML test-suite snapshot |
| `docs/` | compatibility contract, porting inventory, performance gates |
| `PROGRESS.md` | phase ledger — read this first in every session |
| `AI_GUIDELINES.md` | the rules AI-authored code in this repo must follow |

## Gate command

```sh
cargo run -p gate -- phase-0     # the current phase's full gate
cargo run -p gate -- scan        # AI-code-smell scanner
cargo run -p gate -- pin         # oracle submodule pin check
cargo run -p gate -- unsafe      # forbid(unsafe_code) check
cargo run -p gate -- package     # publish-readiness (local checks only)
```

## Release policy

This repository has no remote yet, by design: the agent never creates remotes,
pushes, tags or publishes. Everything here is reviewable before it becomes
public; the maintainer performs `cargo publish` and the crates.io name
transfer. See `PROGRESS.md` (decision D19).

## Status

Phase 0: workspace, tiers, CI, gate command, ledger and oracle scaffolding are
in place; the parser, tree, emitter and resolver land in the following phases.
See `PROGRESS.md`.
