# Porting inventory

The C++ inventory (submodule `ext/rapidyaml`) and the stage in which its
behavior was ported. Counts are of translation units, not cases. The
implementation and its standing differential coverage are complete; this
document is a traceability index.

## Source components

| C++ | Lines (approx.) | Port stage |
|---|---|---|
| `src/c4/yml/parse_engine.def.hpp` | ~8 900 | Stage 2 (bulk of the work) |
| `src/c4/yml/parse_engine.hpp` | ~700 | Stage 2 |
| `src/c4/yml/parser_state.hpp` | ~300 | Stage 2 |
| `src/c4/yml/event_handler_tree.hpp` | ~600 | Stage 3 |
| `src/c4/yml/event_handler_stack.hpp` | ~250 | Stage 2 |
| `src/c4/yml/tree.hpp` / `tree.cpp` | ~1 500 | Stage 1/3 |
| `src/c4/yml/filter_processor.hpp` | ~500 | Stage 1 |
| `src/c4/yml/parse.cpp` | ~400 | Stage 2 |
| `src/c4/yml/emitter.def.hpp`, `writer_buf.hpp`, `emit_options.hpp` | ~1 200 | Stage 4 |
| `src/c4/yml/reference_resolver.{hpp,cpp}`, `resolve_options.hpp` | ~1 000 | Stage 5 |
| `src_extra/c4/yml/extra/event_ints.hpp`, `event_handler_ints.hpp` | ~800 | Stage 2 (public API + oracle) |
| scalar charconv / escape | ~800 | Stage 1 |

## Upstream test inventory — 90 `test/*.cpp` plus helpers

- 27 `test_engine_*` — parser engine cases (block/flow maps and seqs, anchors,
  tags, question marks, implicit maps, scalar tokens, indentation).
- `testsuite.cpp` + `test/testsuite/*` (6 files) — the YAML test-suite harness,
  4-level parse/emit (NLEVELS 4, LF/CRLF, tree + ints handlers). Fixture data is
  vendored at `fixtures/yaml-test-suite` (tag `data-2022-01-17`, 353 cases).
- `test_basic*`, `test_tree*`, `test_emit*`, `test_serialize*`, `test_scalar_*`,
  `test_seq*`, `test_map*`, `test_anchor*`, `test_tag*`, `test_style*`,
  `test_doc*`, `test_error*`, `test_bom*`, `test_callbacks*`, `test_stack*`,
  `test_small_map*`, `test_version*` and the rest — unit tests for tree, emit,
  errors, BOM handling, callbacks.

## Upstream fuzz inventory — 8 `test/test_fuzz/*.cpp`

- `test_fuzz_yaml_{tree,ints_resize,ints_noresize}.cpp`
- `test_fuzz_json_{tree,ints_resize,ints_noresize}.cpp`
- `test_fuzz_srlz.cpp` (+ `test_fuzz_common.hpp`, `test_fuzz_ints.hpp`,
  `test_fuzz_tree.hpp`, `test_fuzz_main.cpp`)

Ported as `cargo-fuzz` targets under `fuzz/` (Stage 6 hardening; the nightly
toolchain is pinned in `fuzz/rust-toolchain.toml` so it does not leak into the
workspace).

## Benchmark inventory — `bm/bm_parse.cpp`, `bm/bm_emit.cpp`

Variants (fresh / reserved / reused parse; emit to buffer, sizing pass,
fixed buffer) are reproduced by a dedicated harness in `benches/`, with results
recorded in `benches/results/` in the same format as the C++ `bm/results/`.
Corpus is vendored at `benches/corpus/` (from `bm/cases/`); the recorded C++
baselines are in `benches/results/`.
