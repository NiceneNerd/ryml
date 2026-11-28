[![crates.io](https://img.shields.io/crates/v/ryml)](https://crates.io/crates/ryml)
[![api](https://img.shields.io/badge/api-rustdoc-558b2f)](https://docs.rs/ryml/)
[![license](https://img.shields.io/badge/license-MIT-blue)](https://spdx.org/licenses/MIT.html)

# ryml — native Rust port of rapidyaml

A from-scratch, safe-Rust reimplementation of
[rapidyaml](https://github.com/biojppm/rapidyaml) (ryml) 0.16.0: a zero-copy
YAML/JSON parser, tree, emitter and reference resolver.

The published crate lives in [`crates/ryml`](crates/ryml). It is
`#![forbid(unsafe_code)]` and `#![no_std]` with no third-party dependencies,
and comes in three build tiers (`std`, `alloc`, no-alloc). The baseline C++
library is vendored as the read-only submodule `ext/rapidyaml` and is used only
to build the differential oracle and C++ benchmark baselines; no Rust crate
depends on it.

Licence: MIT, with the original rapidyaml copyright and permission notice
retained in [LICENSE](LICENSE).

## Layout

| Path | Contents |
|---|---|
| `crates/ryml` | the published core crate |
| `tools/oracle-cpp` | dev-only C++ differential oracle (CMake, not published) |
| `benches/` | benchmark corpus, paired C++/Rust harness and recorded results |
| `fuzz/` | cargo-fuzz targets and smoke suite |
| `fixtures/` | parser/filter corpora, YAML suite and no-allocator embedded link fixture |
| `docs/` | compatibility contract, C++ porting guide, inventory and performance gates |

See `crates/ryml/README.md` for the public API overview.

## Release policy

Current native Rust development is on `domus`; the pre-0.4 FFI implementation
is preserved on `legacy`. The maintainer performs `cargo publish` and the
crates.io name transfer.
