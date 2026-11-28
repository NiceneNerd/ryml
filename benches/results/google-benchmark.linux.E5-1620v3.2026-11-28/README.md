# Google Benchmark corpus — Linux, Intel Xeon E5-1620 v3

Date: 2026-11-28  
Baseline: rapidyaml `9eb7ceb2af8211207ec9e93343e087586946f36f` (0.16.0)  
Google Benchmark: `48ece68f18fff770e873d398d58bd27afe15ea7e`  
Build: outer `bm` CMake project, Release, Rust staticlib release profile  
Corpus: all 14 upstream parse fixtures; the 13 emission fixtures are recorded in the 2026-11-27 results

## Method

The augmented upstream executable ran C++ and Rust entries in the same process, using upstream's fixtures, source restoration, timing boundaries, counters, filters, throughput reporting, and median aggregation. Cases ran sequentially with no competing compilation jobs.

- Parse: 15 repetitions, `--benchmark_min_time=0.5s`, aggregates only; 224 C++/Rust pairs. Exactly one language family ran for each fixture, avoiding duplicate YAML and JSON registrations for `compile_commands.json`.
- Focused parse rechecks: 21 repetitions, `--benchmark_min_time=0.5s`, pinned to physical CPU 3.
- Emission: the accepted nine-repetition broad run and focused rechecks from 2026-11-27 remain unchanged; parser-only changes did not alter the emitter.
- Geomeans below are C++ time divided by Rust time: greater than 1 means Rust is faster. Per-case tables use Rust time divided by C++ time, with limit 1.10.
- `<case>.parse.json` files preserve the complete broad run. `*.recheck.parse.json` files preserve the four focused rechecks. No raw failing observation has been replaced or removed.

Reproduce with the commands and filters in [`bm/README.md`](../../../bm/README.md). JSON contains Google Benchmark's complete context and aggregate records; the summaries below use median `cpu_time` values.

## Results

| Measurement | Pairs | Geomean C++/Rust | Raw broad-run outliers | Outliers after focused rechecks |
|---|---:|---:|---:|---:|
| Parse | 224 | 1.2846 | 4 | 0 |
| Emission | 52 | 1.6495 | 1 | 0 |
| Combined | 276 | 1.3465 | 5 | 0 |

**Performance sign-off: PASS.** Every broad-run outlier passed its focused recheck. The broad parse JSON is retained as the complete corpus timing record; it is not represented as a zero-outlier broad run.

The four raw parse outliers and their pinned-CPU rechecks were:

| Fixture and mode | Broad Rust/C++ | Recheck Rust/C++ |
|---|---:|---:|
| `scalar_block_folded_singleline` `yaml_inplace_nofilter_reserve` | 1.7891 | 0.9188 |
| `scalar_block_folded_multiline` `yaml_arena_reuse` | 1.1899 | 0.9237 |
| `scalar_block_folded_multiline` `yaml_arena_reserve` | 1.1742 | 0.9165 |
| `appveyor` `yaml_arena_reuse` | 1.1045 | 0.9091 |

The immediately preceding broad run's four outliers also passed in this broad run: `appveyor` `yaml_arena_reserve` at 1.0311, single-quoted `yaml_arena_reuse_reserve` at 0.9140, single-quoted `yaml_inplace_reuse` at 0.8577, and literal-block `yaml_inplace_nofilter_reserve` at 1.0862. The shifting broad-run identities and pinned-CPU rechecks record the shared-machine timing variability explicitly.

The emission outlier and its recheck are documented in the [2026-11-27 results](../google-benchmark.linux.E5-1620v3.2026-11-27/README.md).

## Parser optimization notes

The final parser changes added an immediate `: ` fast path for following-colon scans and moved rare block-map key/value tokens into cold, non-inlined helpers. The hot tree-sink `handle_map_block` instantiation shrank from approximately 18.0 KiB to 12.2 KiB. Fresh/reserved no-filter handler setup was also moved outside the timed region to match upstream. All parser, filter, tree, JSON, YAML-suite, and emission differentials remained byte-identical; the core crate retains `#![forbid(unsafe_code)]`.

## Release-gate checkpoint

The final standalone digest-checked two-corpus checkpoint is recorded in [`tree.linux.E5-1620v3.2026-11-28.md`](../tree.linux.E5-1620v3.2026-11-28.md). All 12 pairs passed with overall Rust/C++ geomean 0.9566. The full Phase 7 gate's second checkpoint attempt also passed every pair at 1.0005. The 2026-11-27 document preserves the earlier accepted 0.9803 result and raw paired samples.
