# ryml (Rust port of rapidyaml)

A native Rust implementation of [rapidyaml](https://github.com/biojppm/rapidyaml)
(ryml) 0.16.0: a zero-copy YAML/JSON parser, tree, emitter and reference
resolver, written from scratch in safe Rust.

This crate supersedes the older `ryml` crate (0.3.x), which was FFI bindings to
the C++ library under GPL-3.0-or-later. This port is MIT licensed and contains
no C++ code.

## Attribution and licence

rapidyaml is Copyright (c) 2018 Joao Paulo Magalhaes and is MIT licensed; see
[LICENSE](LICENSE), which retains the original copyright and permission notice
as required by the MIT licence. This port is a derivative work of that codebase
and carries the same notice.

## Build tiers

| Tier | Cargo features | Allocation |
|---|---|---|
| `std` (default) | `default` | yes |
| `alloc` | `alloc` (without `std`) | yes, via a caller-supplied allocator |
| no-alloc | `--no-default-features` | none; caller-provided buffers, explicit capacity errors |

The crate is unconditionally `#![no_std]` and `#![forbid(unsafe_code)]`.

## Compatibility

Behavioural parity with rapidyaml 0.16.0 — including its deliberate deviations
from the YAML specification — is the contract. The deviation table and the
full compatibility statement live in `docs/compatibility-contract.md` in the
repository. The C++ library at the pinned commit is the arbiter of correctness
through a differential oracle.

## Status

Early development. See `PROGRESS.md` in the repository root for the phase
ledger and the current gate command.
