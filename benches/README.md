# benches

Benchmark harness and corpus for the port.

- `corpus/` — vendored from the C++ `bm/cases/` at the pinned commit (the
  plain/quoted/block scalar cases, `compile_commands.json`, plus the CI config
  files used as extra corpus).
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

## Phase 2 parser checkpoint

Build both optimized executables, then run the checkpoint with the oracle path:

```sh
cmake --build build-oracle --config Release
cargo run -p microbench --release -- parser-checkpoint build-oracle/oracle-cpp
```

This compares fresh, resizing Rust `IntsHandler` parses with C++
`EventHandlerInts<true>` parses on `scalar_plain_multiline.yml` (plain block
style) and `compile_commands.json` (JSON-shaped). Each side restores its mutable
source outside the timed regions. A digest of the event slots, modified source
and used arena must match before timing results are accepted.

Both sides run in a **fresh child process** per sample (`microbench
parser-bench` and `oracle-cpp bench-ints`): timing the Rust side in the
long-lived checkpoint process would compare a process under sustained thermal
and frequency-scaling pressure with a short-lived oracle process. Each side
reports its **per-parse median**, which is the robust estimator on a shared
machine (the mean is dominated by interference tails).

`MICROBENCH_ITERS` selects the number of paired samples (default and minimum
9); each oracle invocation and corresponding Rust run parses approximately
4 MiB. The score for each corpus is the median of its paired Rust/C++ ratio of
per-parse medians. Each case must be at most **1.10**, and the two-case
geometric mean must be at most **1/0.95** (approximately **1.0526**). The
command exits unsuccessfully on a parse error, digest mismatch, or missed gate.
Running `microbench` without arguments retains the original Phase 1
benchmarks; `microbench parser-loop <file> [iters]` prints per-parse min/median
for profiling a single corpus, and `microbench parser-bench <file> <inner>` is
the machine-readable body the checkpoint spawns.
