# Tree checkpoint — Linux, Intel Xeon E5-1620 v3

Date: 2026-11-27 (final optimized rerun)  
Oracle: rapidyaml pinned at `9eb7ceb2af8211207ec9e93343e087586946f36f`  
Harness: `cargo run -p microbench --release -- tree-checkpoint build-oracle/oracle-cpp`  
Limits: 1.1000 per paired case, 1.0526 two-case geomean.

## CPU info

```
Architecture:                            x86_64
CPU(s):                                  8
Vendor ID:                               GenuineIntel
Model name:                              Intel(R) Xeon(R) CPU E5-1620 v3 @ 3.50GHz
CPU family:                              6
Thread(s) per core:                      2
Core(s) per socket:                      4
CPU max MHz:                             3500.0000
L1d cache:                               128 KiB (4 instances)
L1i cache:                               128 KiB (4 instances)
L2 cache:                                1 MiB (4 instances)
L3 cache:                                10 MiB (1 instance)
```

## Paired results

```
tree-checkpoint: samples=9 target=4 MiB/oracle-invocation
parse-fresh/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 269067.0 Rust 270652.0 ratio 1.0059 (limit 1.1000): PASS
parse-fresh/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 45614.0 Rust 46728.0 ratio 1.0244 (limit 1.1000): PASS
parse-fresh: two-case geomean ratio 1.0151 (limit 1.0526): PASS
parse-reserve/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 334874.0 Rust 295431.0 ratio 0.8822 (limit 1.1000): PASS
parse-reserve/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 46478.0 Rust 46494.0 ratio 1.0003 (limit 1.1000): PASS
parse-reserve: two-case geomean ratio 0.9394 (limit 1.0526): PASS
parse-reuse/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 289419.0 Rust 284193.0 ratio 0.9819 (limit 1.1000): PASS
parse-reuse/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 42779.0 Rust 41745.0 ratio 0.9758 (limit 1.1000): PASS
parse-reuse: two-case geomean ratio 0.9789 (limit 1.0526): PASS
emit-size/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 16317.0 Rust 16335.0 ratio 1.0011 (limit 1.1000): PASS
emit-size/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 25333.0 Rust 23861.0 ratio 0.9419 (limit 1.1000): PASS
emit-size: two-case geomean ratio 0.9710 (limit 1.0526): PASS
emit-buffer/plain-block: digest=faf2d86492772e32 inner=59 samples=21 C++ 14509.0 Rust 14552.0 ratio 1.0030 (limit 1.1000): PASS
emit-buffer/json-shaped: digest=81e7801209658a20 inner=90 samples=21 C++ 31353.0 Rust 33644.0 ratio 1.0731 (limit 1.1000): PASS
emit-buffer: two-case geomean ratio 1.0374 (limit 1.0526): PASS
emit-fixed/plain-block: digest=faf2d86492772e32 inner=59 samples=21 C++ 15891.0 Rust 14193.0 ratio 0.8931 (limit 1.1000): PASS
emit-fixed/json-shaped: digest=81e7801209658a20 inner=90 samples=21 C++ 27971.0 Rust 27886.0 ratio 0.9970 (limit 1.1000): PASS
emit-fixed: two-case geomean ratio 0.9436 (limit 1.0526): PASS
all tree variants geomean ratio 0.9803 (limit 1.0526): PASS
```

## Notes

- Parse and emission outputs are digest-checked against C++ before any timing
  result is accepted.
- `emit-size` is the counting/sizing pass; `emit-buffer` and `emit-fixed` write
  complete output. `emit-fixed` excludes state restoration from the timed
  region on both sides.
- The initial profile showed byte-at-a-time scalar escaping dominating both
  implementations. Rust now uses the shared safe-SWAR scanner for quoted and
  newline-bearing scalar spans; output remains byte-identical under the
  Phase 4 emission differentials.
- The final parser-optimization rerun is recorded in
  [`tree.linux.E5-1620v3.2026-11-28.md`](tree.linux.E5-1620v3.2026-11-28.md);
  all 12 pairs passed with overall geomean 0.9566.
