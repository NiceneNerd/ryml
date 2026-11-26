# PROGRESS — ryml Rust port ledger

Read this first in every session. It records where the port stands; the full
plan is `ryml-rust-port.md` (kept with the planning documents), and the
in-repo rules the agent must follow are `AI_GUIDELINES.md`.

## Identity

- Core crate: `ryml` v0.4.0 (supersedes the 0.3.x FFI-bindings crate of the same
  name; `^0.3` dependents are unaffected). Edition 2024, MSRV 1.85.
- C++ oracle: `ext/rapidyaml` submodule pinned at
  `9eb7ceb2af8211207ec9e93343e087586946f36f` (rapidyaml 0.16.0 baseline).
- Licence: MIT, with the rapidyaml copyright and permission notice retained in
  `LICENSE`.

## Release policy (D19)

This repository has **no remote** and the agent must never create one, push,
tag, or run `cargo publish`. Local git only (`init`, `commit`, `branch`,
`diff`, `log`, `submodule update --init`). Crates are brought to a
*publishable* state (`cargo package` clean, `cargo publish --dry-run` clean);
the maintainer performs the release, the crates.io name transfer and any
unpublishing of the old crate.

## Current state

| Item | State |
|---|---|
| Phase | **Phase 3 — tree handler + tree API: IN PROGRESS** (Phase 2 complete; the canonical tree-dump differential is green) |
| Last passing gate | `cargo run -p gate -- phase-3` — all phase-2 checks (1952/1952 strict events in four modes, 80/80 JSON, 6656/6656 YAML-suite parts, locations/capacity tests, §9.3 checkpoint) plus the canonical tree differential: **1952/1952 tree dumps byte-identical** to the recorded baseline and the live C++ oracle. |
| Next | Phase 3 tree API: mutation/duplication/reorder, tree reuse, typed scalar reading, and hierarchy/span property tests. Lookup/iteration/accessors landed (`tests/tree_api.rs`). |
| Slice-2 checkpoint (§9.3) | **PASS** — paired per-parse medians from fresh child processes, 9 samples of ~4 MiB per corpus (pinned-CPU re-run): plain-block Rust/C++ ≈ 0.90, JSON-shaped ≈ 0.58-0.75, two-case geomean ≈ 0.79-0.82 (limits: 1.10 per case, 1.0526 geomean). Digests match the oracle on both corpora. |
| Oracle pin check | `cargo run -p gate -- pin` |
| Unsafe policy check | `cargo run -p gate -- unsafe` |
| Publish-readiness check | `cargo run -p gate -- package` |
| AI-smell scan | `cargo run -p gate -- scan` |

## What exists now

- `crates/ryml` — the core crate. Phase 1 modules landed: `NodeId`
  (`u32::MAX` = NONE), `Span`/`Origin` (12-byte spans, offsets not pointers),
  `NodeType` (bits verbatim from `node_type.hpp`, typed facade),
  `Scalar`, `Node` (96 bytes), `NodeStore`/`ByteStore` traits with
  `Vec` backends (T1/T2) and fixed-slice backends (T3), `TreeCore`
  (free list, hierarchy, arena — ports of `tree.cpp` claim/release/
  `_set_hierarchy`/`_grow_arena`), public `Tree` (owned-source mode) and
  `FixedTree<'a>`, and the §8.4 capacity sweep
  (`tests/capacity_sweep.rs`). `#![forbid(unsafe_code)]`, `#![no_std]`,
  tiers `std` / `alloc` / none, lints denying
  `unwrap_used`/`expect_used`/`panic`/`todo`/`unimplemented`/`missing_docs`,
  `BASELINE` pin constant. Constructors are fallible
  (`Result<_, CapacityError>`) in every tier.
- `crates/ryml/src/parse/` — Phase 2 parser: state/stack
  (`state.rs`), SWAR byte scanning (`swar.rs`), integer-event sink
  (`handler.rs`), owning tree sink (`handler.rs`, `TreeHandler`) and the engine
  (`engine.rs`). Slices 1-8 are landed: flow and block sequences/maps
  (indentation pops, `indref`, more-indented handling, explicit `?` keys and
  key colons), plain/quoted/block (literal and folded) scalars with all four
  filters, annotations, `handle_usty`, `RSEQIMAP` implicit maps in flow
  sequences, tag resolution (`resolve_tags`/`resolve_tags_all` with the
  directive table, tag cache and arena-copied resolutions), the dedicated
  JSON engine (`parse_json*`, with `json <hex>` oracle mode), source
  locations (`ParserOptions::locations`, `Tree::location`/`val_location`),
  tree capacity estimation (`estimate_tree_capacity` +
  `reserve_from_source`), and `scalar_filtering(false)`.
- `tools/gate` — the per-phase gate command (`phase-0`, `phase-1`, `phase-2`,
  `phase-3`, `scan`, `pin`, `unsafe`, `package`).
- `tools/oracle-cpp` — C++ differential oracle (CMake, builds the submodule).
  Modes: `emit <file.yaml>` (parse + re-emit), `filter <style> <ind>
  <chomp> <hex-subject>` (all four filter modes; zero-capacity runs report
  the required length; syntax errors longjmp to an `err` line; srcdst runs
  carry 4 KiB guard slack because release-mode C++ `set_at` writes
  unguarded), `events [default|unfiltered|resolve|resolve-all] <hex-yaml>`
  (strict integer-event stream), `json <hex-json>` (JSON event stream) and
  `tree-dump <hex-yaml>` (canonical tree dump: per-node links, type bits and
  the six scalar views with source/arena origin markers).
- `fixtures/parse-cases/` — 1952-case deterministic engine/synthetic corpus
  with a recorded event baseline and a recorded tree baseline
  (`tree-baseline.txt`, from `record.py tree-dump`);
  `tests/events_diff.rs` and `tests/tree_dump.rs` validate baseline identity
  and compare per case, with isolated case failures, against the recorded
  baseline and, when `RYML_ORACLE_BIN` is set, the live oracle.
- `crates/ryml/src/filter.rs` — the three processors (`SrcDst`,
  `InplaceEnd`, `InplaceMid`) and the four style filters, ported line-by-line
  from `filter_processor.hpp` + `parse_engine.def.hpp` (release-mode
  semantics; invariants kept as comments). Public API:
  `filter_{plain,squoted,dquoted,block_literal,block_folded}` (srcdst) and
  `*_inplace` variants; failures are `FilterError::{Capacity,Syntax}`.
- `fixtures/filter-cases/` — 1012-case deterministic corpus (`gen.py`)
  + recorded oracle `baseline.txt`; `tests/filter_diff.rs` compares against
  the baseline always and against a live oracle when `RYML_ORACLE_BIN` is
  set (wired into `gate phase-1`).
- `benches/corpus`, `benches/results` — vendored benchmark corpus and recorded
  C++ baselines (parse only; the C++ emit baseline is generated in Phase 7).
  Microbenchmarks (T1 vs T3) are Phase 1 slices 7.
- `fuzz/` — dated nightly pin (`nightly-2026-11-01`); `cargo-fuzz` targets
  land in Phase 6.
- `fixtures/yaml-test-suite` — vendored test-suite snapshot
  (`data-2022-01-17`, 353 cases). `tests/yaml_suite.rs` ports the integer-event
  to suite-event renderer and checks every `in.yaml`/`in.json` part with LF and
  CRLF line endings (6656 case parts, including tagged variants). With
  `RYML_ORACLE_BIN` set, the C++ oracle supplies the reference suite events, so
  ryml's deviations from the YAML spec are documented (2508 parts) rather than
  reported as porting failures; without it the suite's own `test.event` is the
  reference. Wired into `gate phase-2`.
- `docs/` — compatibility contract (behaviour matrix), porting inventory,
  performance gates.
- `.github/workflows/ci.yml` — feature matrix, MSRV 1.85, oracle job (also
  runs the full phase gate; the matrix builds without the submodule).

## Decisions (all closed — plan §15)

D1 perf gates 5 % geomean / 10 % per-case, fixed at Phase 0 · D2 behavioural
parity, not C++ API shape · D3 `forbid(unsafe_code)` + audited deps · D4 crate
name `ryml`, published ≥ 0.4.0 · D5 T3 trait seams from Phase 1, T1 is the
gate-bearing backend, T3 gate is parity with T1 · D6-D9 serde: `from_tree`
borrowing, `DeserializeOwned` helpers, YAML 1.2 Core Schema, externally tagged
enums, `!!binary` base64 · D10 duplicate keys allowed · D11 integer-event
handler is public API in the core crate · D12 edition 2024, Rust 1.85+ · D13
`u32` node ids · D14 frozen 0.16.0 snapshot · D15 byte-oriented core, no upfront
UTF-8 validation · D16 arena fallback for filtered scalars; strict comparison
is the Phase 2 diagnostic, normalized is the standing gate · D17 no
`unwrap`/`expect`/`panic!` in library code without an error path or an inline
invariant comment · D18 new repo + C++ as pinned read-only submodule · D19 the
agent never publishes or pushes · D20 `serde-ryml` is a separate repository and
plan; the reference resolver stays here.

## Phase plan (exit gates in the plan, §10)

0 freeze contract → 1 storage model + filters → 2 parser through integer events
(mandatory perf checkpoint after slice 2, re-run after slice 4) → 3 tree
handler + tree API → 4 emission → 5 reference resolution → 6 T3 completion,
capacity sweeps, fuzzing, embedded link test → 7 performance convergence and
publish-readiness → 8 `serde-ryml` (separate repo, D20) → 9 optional extras.

## How to resume

1. `cargo run -p gate -- phase-0` (or the current phase's gate) — see which
   check fails.
2. Read the phase section of the plan, then work.
3. Update this ledger when a gate passes: set the phase, the last passing
   gate, and any open regressions.

Next up (Phase 3, tree handler + tree API):
- Complete `TreeHandler` semantics vs C++ `event_handler_tree.hpp`
  (non-root destinations and fixed-parser support are separate work), then
  lookup/iteration/accessors, mutation/duplication/reorder, reuse, typed
  scalar reading, and hierarchy/span property tests. Cross-tree duplication
  copies scalar bytes into the destination arena; same-tree duplication may
  reuse spans.

## Log

- 2026-11-25 — Phase 3 slice 2: **tree lookup/iteration/accessors.** `Tree`
  gains `has_key`/`has_val`, `is_map`/`is_seq`/`is_container`/`is_stream`,
  resolved `key`/`val`/`key_tag`/`val_tag`/`key_anchor`/`val_anchor`
  accessors (guarded by the type bits, empty/null views resolving to empty
  bytes as in C++), `num_children`, `child`, `find_child` (first match,
  duplicate keys allowed) and a `Children` iterator. `tests/tree_api.rs`
  pins the semantics with oracle-checked expectations (`~` stays literal;
  `b:` is a set-but-null val view) and a corpus-wide consistency test:
  `children()`, `num_children()` and `child(i)` agree on every node of all
  530 corpus trees, and every child points back at its parent.
  `gate phase-3` green.

- 2026-11-25 — Phase 3 slice 1: **canonical tree-dump differential green.**
  New oracle mode `tree-dump <hex-yaml>` prints the parsed tree in a
  canonical form: one line per node (in id order) with its links, depth, type
  bits and the six scalar views, each marked with its origin (`S` source /
  `A` arena) and hex bytes, plus the used arena and the modified source.
  `tests/tree_dump.rs` renders the same dump from the owning Rust tree and
  compares byte-for-byte: **1952/1952** cases match both the recorded
  baseline (`fixtures/parse-cases/tree-baseline.txt`) and the live oracle.
  The comparison exposed a dump-semantics subtlety, not a parser bug: after
  stream promotion the root keeps stale spans in storage, but C++ only
  exposes a scalar view when its type bit is set, so the Rust dump guards by
  the type bits too. `record.py` gained a `tree-dump` mode and `gate phase-3`
  runs the tree differential (baseline + live) on top of all phase-2 checks.

- 2026-11-25 — **Phase 2 complete; phase-2 gate green.** Slices 6-8 landed:
  tag resolution in the engine (`resolve_tags`/`resolve_tags_all`, per-document
  directive table + tag cache, arena-copied resolved tags; unfiltered,
  custom-tag and all-tag differentials each 1952/1952 vs the live oracle), the
  dedicated JSON engine (`parse_json*` entry points, JSON seq/map/unk
  handlers and scalar scanners; `json <hex>` oracle mode; `fixtures/json-cases`
  80-case corpus, 80/80 vs baseline and live oracle, wired into `gate
  phase-2`), source locations (`ParserOptions::locations` snapshots newline
  offsets from the pre-filter source; `Tree::location`/`val_location` port the
  C++ fallback chain; 13 `test_location.cpp` cases ported in
  `tests/locations.rs`), tree capacity estimation (SWAR
  `estimate_tree_capacity` + 4x16 KiB sampled estimator + 25%-margin
  `reserve_from_source`, wired into `parse_tree_with`/`parse_json_tree_with`;
  unit-tested against `test_parser.cpp` counts) and `scalar_filtering(false)`
  tree coverage in `tests/tree_parse.rs`. `parse_events` now checks the source
  size like `parse_events_with`. §9.3 re-run after slice 8: plain-block 0.90,
  JSON-shaped 0.58-0.75, geomean 0.79-0.82 (pinned-CPU; shared-VM runs showed
  up to 1.08 plain-block, still under the 1.10 limit) — PASS. Smell-scan
  renames applied (4+-underscore identifiers). `gate phase-2` and `gate
  phase-1` both green end to end.

- 2026-11-25 — Phase 2 slices 1-5 landed; **phase-2 gate green**. Parser
  engine (flow + block sequences/maps with indentation pops/`indref`/
  more-indented handling, `?` keys, key colons, indentless seqs), all scalar
  styles (plain/single/double/literal/folded with the full filter set),
  documents/comments/BOM, annotations, `handle_usty`, and `RSEQIMAP` implicit
  maps in flow sequences. Strict integer-event differential: **1952/1952**
  against both the recorded baseline and the live C++ oracle. YAML suite: the
  oracle gains `suite-events <hex-inputs-file>` and the harness uses it as the
  reference, so ryml's spec deviations are documented rather than failures:
  **6656/6656** parts match, 2508 oracle-vs-suite deviations recorded.
  §9.3 slice-2 checkpoint passes with margin: plain-block 0.88-0.89,
  JSON-shaped 0.55-0.57, geomean 0.69-0.71 (limits 1.10 / 1.0526); the
  checkpoint now spawns both sides as fresh processes and compares per-parse
  medians, because the old in-process Rust timing was systematically
  penalised by thermal/frequency effects on a shared machine. Performance
  work: SWAR byte scanning (`swar.rs`) for line splitting, quoted scalars,
  plain-scalar tokens and filter runs; scanner/filter loops no longer pay a
  bounds check per byte. `gate phase-2` runs end to end and CI's oracle job
  now runs it.

- 2026-11-25 — Phase 2 parser audit fixes. Corrected parser state pushes to
  clone the current state (`push_top` parity), fixed implicit-map graft move
  arithmetic and event accounting, forced `VAL` in scalar grafts, restored
  flow-tag delimiter handling (`]`/`}`), directive truncation, `%TAG` handle
  character validation and the four-directive capacity error, fixed multiline
  plain-scalar column accounting and annotation line-sensitive indentation,
  and masked `flow_ml_style` to its valid bits. Harness now gates
  `events_diff` on `alloc`, validates manifest/baseline identity, rejects an
  empty focus, and isolates per-case panics; parser tests are `#[ignore]`d and
  `gate phase-2` runs them against the recorded and live oracle. Renamed
  ported methods to satisfy the smell scanner. Focused results: seq-flow-1
  110/111 (remaining case needs `RSEQIMAP`), map-flow-1 97/97, directives
  66/66; full corpus currently 1038/1952, with the remainder dominated by
  deliberately deferred slices and no parser panics. `gate phase-1` re-run
  green; phase 2 remains incomplete.

- 2026-11-24 — Phase 1 slice S7 landed; **Phase 1 gate green**. `tools/microbench`
  (hand-rolled Instant + black_box, zero deps, `#![forbid(unsafe_code)]`): span
  resolve ~0.7 ns, filters 1.4-4.2 ns/byte, SWAR first_of ~0.1 ns/MiB, tree
  build/traverse and arena alloc measured steady-state for T1 vs T3 — ratios
  build 0.94-1.08, traversal ~1.01, arena ~0.85 (no structural slowdown; D5
  smoke bound 1.5 enforced by `gate phase-1`). Workspace gains the `microbench`
  member.
- 2026-11-24 — Phase 1 slices S5-S6 landed (filters + differential). The
  three filter processors and all four style filters ported from C++;
  differential over a 1012-case corpus (hand-written edge cases + seeded
  fuzz over style-relevant alphabets) matches the C++ oracle byte-for-byte
  in srcdst / in-place-end / in-place-mid modes, including required-length
  reporting on zero capacity and error-vs-error on malformed subjects.
  One transcription slip caught by the differential (`_filter_ws_...`
  returns true after skipping to a line end). Oracle notes: standalone
  filter errors are compared as err-vs-err (C++ position is
  document-relative); srcdst oracle runs use guard slack for the unguarded
  release-mode `set_at`. Scanner: backtick-quoted code references are no
  longer scanned as prose identifiers; `tools/oracle-cpp/` excluded (C++
  upstream names). `gate phase-1` runs the live differential when the
  oracle binary is present.
- 2026-11-24 — Phase 1 slices S1-S4 landed. Data model (`NodeId`, 12-byte
  `Span`/`Origin`, `NodeType` verbatim bits + parity table test, `Scalar`,
  96-byte `Node`), storage traits with `Vec` and fixed backends, `TreeCore`
  free-list/hierarchy/arena ports, `Tree`/`FixedTree`, span resolution with
  owned-source mode, and the capacity sweep (6 x 33 boundary combinations,
  exact required-capacity attribution). Property tests: hierarchy and free
  list invariants over 2 000 interleaved ops per backend, span stability
  across 400 arena growth rounds. All constructors fallible
  (`CapacityError`), no `unwrap`/`panic` in library code. One layout
  surprise: `Option<Span>` is 12 bytes (discriminant in `Span`'s padding),
  so `Node` is 96 bytes exactly as the plan estimated. Scanner fix:
  numeric literals are no longer misread as identifiers. 33 unit tests +
  capacity sweep green in all three tiers; `gate phase-1` green.
- 2026-11-24 — Phase 0 remediation after review. F1: full phase gate moved to
  the CI `oracle` job (its pin check needs the submodule; the feature matrix
  intentionally builds without it). F2: commit-message check now scans the
  whole message (`%B`), not just the subject. F3: scanner covers
  `CMakeLists.txt`/`Makefile`/`Dockerfile` and `*.cmake`. F4:
  `forbid(unsafe_code)` check discovers crate roots from the directory layout
  instead of a hardcoded list. Nits: alloc-tier doc wording (global
  allocator), dated nightly pin `nightly-2026-11-01` for `fuzz/`, emit
  baseline note in `benches/README.md` (upstream records parse only; Phase 7
  generates the C++ emit baseline). Plan updated: Phase 1 slices S1-S7,
  CI gate placement, measured `Node` layout (120 bytes initial; packing is
  Phase 7). Gate re-run green.
- 2026-11-24 — Phase 0 gate passes. Repo skeleton, submodule pin `9eb7ceb2`,
  gate command, ledger, `AI_GUIDELINES.md`, CI matrix (feature tiers + MSRV
  1.85 + oracle build), vendored test suite (`data-2022-01-17`, 353 cases)
  and benchmark corpus. C++ oracle smoke-tested:
  `cmake -S tools/oracle-cpp -B build-oracle && cmake --build build-oracle`
  then `./build-oracle/oracle-cpp emit <file.yaml>` (parse + re-emit verified).
