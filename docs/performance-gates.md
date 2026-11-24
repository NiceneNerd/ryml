# Performance gates (decision D1, fixed at Phase 0)

The gates below are **hypotheses fixed before implementation, not predictions**.
Combining always-on bounds checks, an origin branch on span resolution,
fallible pushes and trait-abstracted storage could realistically land anywhere
from parity to a 10-30 % gap for a safe byte-scanner. The early checkpoint
(§9.3 of the plan) — not optimism — settles the question.

| Metric | Gate |
|---|---|
| Geometric-mean throughput across the corpus | within **5 %** of C++ ryml |
| Any single major corpus or parse mode | not more than **10 %** slower than C++ ryml |
| Fresh / reserved / reused variants | all within the gates individually; reuse variants must not regress |
| Allocation behaviour | comparable allocation count and bytes; no hidden per-node allocation |
| Emission | same gates, including a sizing-pass and a fixed-buffer variant |
| Scalar conversion | same gates; float formatting must be byte-identical |

A regression must first be attacked with structural changes (chunked scanning,
`Node` layout, smaller `NodeId`, avoiding re-checks) — never by removing
`forbid(unsafe_code)`.

## Early checkpoint protocol (mandatory, not deferred to Phase 7)

The gate is a bet on the scanner loop, so it is tested as soon as the scanner
exists — after the Phase 2 block sequences/maps slice — against two corpus
shapes:

- a **plain-scalar block-style** corpus (indentation-heavy, plain scalars only;
  quoted and block scalars do not exist until slice 4, and the checkpoint is
  re-run after slice 4 with the full filter set on the same corpus);
- a **JSON-shaped** corpus (dense, flow-heavy).

Comparisons at this stage are handler-to-handler: the Rust integer-events
handler against the C++ integer-events handler, so backend differences do not
pollute the scanner measurement.

If the gap exceeds the agreed gate at the checkpoint:

1. attribute the regression (bounds checks vs layout vs algorithm) with
   per-case attribution and profiling/assembly inspection;
2. apply structural fixes: chunked iteration, iterator-based scanning,
   `Node`/`Span` packing, dispatch-table flattening;
3. if the gap persists after structural fixes, decide explicitly and
   immediately: either record a documented exception for that specific case in
   `docs/compatibility-contract.md`, or open a scoped proposal to relax
   `forbid(unsafe_code)` for one isolated island. The decision happens at the
   checkpoint, not at Phase 7.

**Backend cost checkpoint.** T1 (`Vec`) and T3 (fixed-slice) storage backends
are benchmarked against each other as soon as the fixed backend lands. T3's
performance target is parity with T1 within the same tolerance; T3 is never
compared against C++ directly.
