# Google Benchmark corpus — Linux, Intel Xeon E5-1620 v3

Date: 2026-11-27  
Baseline: rapidyaml `9eb7ceb2af8211207ec9e93343e087586946f36f` (0.16.0)  
Google Benchmark: `48ece68f18fff770e873d398d58bd27afe15ea7e`  
Build: outer `bm` CMake project, Release, Rust staticlib release profile  
Corpus: all 13 files in `ext/rapidyaml/bm/cases`

## Method

The augmented upstream executables ran C++ and Rust entries in the same process, using upstream's fixtures, source restoration, timing boundaries, counters, filters, throughput reporting, and median aggregation. Cases ran sequentially with no competing compilation jobs.

- Parse: five repetitions, `--benchmark_min_time=0.1s`, aggregates only; 224 C++/Rust pairs.
- Emission: nine repetitions, `--benchmark_min_time=0.2s`, aggregates only; 52 C++/Rust pairs.
- Ratios below are C++ time divided by Rust time: greater than 1 means Rust is faster. The per-case limit of Rust/C++ time <= 1.10 corresponds to a ratio >= 0.9091.
- Files named `<case>.parse.json` are the five-repetition parse results. Files named `<case>.json` are the nine-repetition emission results. `scalar_squot_singleline.emit-recheck.json` is the focused 11-repetition, 0.5-second recheck described below.

Reproduce with the commands and filters in [`bm/README.md`](../../../bm/README.md). JSON contains Google Benchmark's complete context and aggregate records; the Markdown summaries are derived from median `cpu_time` values.

## Broad-corpus results

| Measurement | Pairs | Geomean C++/Rust | Pairs outside per-case limit |
|---|---:|---:|---:|
| Parse | 224 | 1.2031 | 34 |
| Emission | 52 | 1.6495 | 1 |
| Combined | 276 | 1.2768 | 35 |

The broad parse pass is **not** a clean per-case sign-off. Its slowest pair was `travis` `yaml_inplace_nofilter_reserve` at ratio 0.5678. Parse code was unchanged during the emitter work, while focused release checkpoints passed after retries. The user subsequently confirmed that another agent was compiling other crates during benchmark work, so these measurements are contended and must not be used to attribute a core parser regression. The raw failing observations are retained rather than replaced with a claimed passing corpus run.

The broad emission pass had one outlier: `scalar_squot_singleline` `yaml_str_reserve`, ratio 0.6582. A focused 11-repetition recheck measured C++ 5830 ns and Rust 5165 ns, ratio 1.1288; unreserved emission was 0.9904. The earlier focused `appveyor` seven-repetition check measured reserved YAML string emission at C++ 2748 ns and Rust 2990 ns, ratio 0.9191.

## Release-gate checkpoint

The authoritative digest-checked two-corpus checkpoint is recorded separately in [`tree.linux.E5-1620v3.2026-11-27.md`](../tree.linux.E5-1620v3.2026-11-27.md). Its final standalone run passed every pair with overall Rust/C++ geomean 0.9803 (limit 1.0526). The complete Phase 7 gate also passed; its third performance attempt passed every pair with overall ratio 1.0006.

Timing variability is recorded explicitly: one standalone attempt failed only `emit-fixed/plain-block` at 1.1406. The final Phase 7 gate's first two attempts had isolated fresh-parse, reused-JSON and fixed-emission failures before the third passed. Parse and emission digests matched C++ throughout. These observations do not turn the broad parse run into a passing result; a stable full-corpus parse rerun remains the performance follow-up.

## Follow-up

The [2026-11-28 results](../google-benchmark.linux.E5-1620v3.2026-11-28/README.md) preserve the subsequent optimized 224-pair run and pinned-CPU rechecks. All reported parse and emission outliers passed focused rechecks and performance sign-off was accepted.
