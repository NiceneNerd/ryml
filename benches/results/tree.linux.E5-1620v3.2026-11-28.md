# Tree checkpoint — Linux, Intel Xeon E5-1620 v3

Date: 2026-11-28 (final parser-optimization rerun)  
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
parse-fresh/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 241778.0 Rust 220849.0 ratio 0.9134 (limit 1.1000): PASS
parse-fresh/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 47206.0 Rust 46937.0 ratio 0.9943 (limit 1.1000): PASS
parse-fresh: two-case geomean ratio 0.9530 (limit 1.0526): PASS
parse-reserve/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 223067.0 Rust 223198.0 ratio 1.0006 (limit 1.1000): PASS
parse-reserve/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 46954.0 Rust 46984.0 ratio 1.0006 (limit 1.1000): PASS
parse-reserve: two-case geomean ratio 1.0006 (limit 1.0526): PASS
parse-reuse/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 216454.0 Rust 216801.0 ratio 1.0016 (limit 1.1000): PASS
parse-reuse/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 57349.0 Rust 44354.0 ratio 0.7734 (limit 1.1000): PASS
parse-reuse: two-case geomean ratio 0.8801 (limit 1.0526): PASS
emit-size/plain-block: digest=5b9ece62307803b2 inner=59 samples=21 C++ 11017.0 Rust 9762.0 ratio 0.8861 (limit 1.1000): PASS
emit-size/json-shaped: digest=a5602a0f634d0553 inner=90 samples=21 C++ 22559.0 Rust 22553.0 ratio 0.9997 (limit 1.1000): PASS
emit-size: two-case geomean ratio 0.9412 (limit 1.0526): PASS
emit-buffer/plain-block: digest=faf2d86492772e32 inner=59 samples=21 C++ 11665.0 Rust 11433.0 ratio 0.9801 (limit 1.1000): PASS
emit-buffer/json-shaped: digest=81e7801209658a20 inner=90 samples=21 C++ 26392.0 Rust 26115.0 ratio 0.9895 (limit 1.1000): PASS
emit-buffer: two-case geomean ratio 0.9848 (limit 1.0526): PASS
emit-fixed/plain-block: digest=faf2d86492772e32 inner=59 samples=21 C++ 12422.0 Rust 11646.0 ratio 0.9375 (limit 1.1000): PASS
emit-fixed/json-shaped: digest=81e7801209658a20 inner=90 samples=21 C++ 30565.0 Rust 31641.0 ratio 1.0352 (limit 1.1000): PASS
emit-fixed: two-case geomean ratio 0.9852 (limit 1.0526): PASS
all tree variants geomean ratio 0.9566 (limit 1.0526): PASS
```

## Notes

- All 12 pairs passed. The worst pair was `emit-fixed/json-shaped` at 1.0352; the overall Rust/C++ geomean was 0.9566.
- Parse and emission outputs were digest-checked against C++ before timing results were accepted.
- `emit-size` is the counting/sizing pass; `emit-buffer` and `emit-fixed` write complete output. `emit-fixed` excludes state restoration from the timed region on both sides.
- The subsequent full Phase 7 gate also passed. Its first tree-checkpoint attempt had isolated emission timing failures; the second passed every pair with overall geomean 1.0005. Digests matched throughout.
- The earlier accepted standalone run and its raw samples remain in [`tree.linux.E5-1620v3.2026-11-27.md`](tree.linux.E5-1620v3.2026-11-27.md).
