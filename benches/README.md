# benches

Benchmark harness and corpus for the port.

- `corpus/` — vendored from the C++ `bm/cases/` at the pinned commit (the
  plain/quoted/block scalar cases plus the CI config files used as extra
  corpus).
- `results/` — recorded C++ baselines (from `bm/results/`) and, later, the
  Rust results in the same format. Upstream records only a **parse** baseline
  at the pinned commit; there is no recorded emit baseline, so the Phase 7
  harness must generate the C++ emit baseline on the reference machine
  alongside the Rust runs.
- The Rust harness (Phase 7) reproduces the `bm/bm_parse.cpp` variants —
  fresh, reserved and reused parse, plus emit to buffer, sizing pass and
  fixed buffer — and records results here.

The performance gates it is measured against are in
`docs/performance-gates.md` (decision D1: 5 % geometric mean, 10 % per-case
against C++ ryml, all variants individually).
