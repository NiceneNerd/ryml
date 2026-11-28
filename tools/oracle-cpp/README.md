# oracle-cpp

Dev-only differential oracle for the Rust port. It links the **C++** rapidyaml
built from the pinned submodule `ext/rapidyaml` (commit `9eb7ceb2...`, the
0.16.0 baseline) and exposes the artefacts the Rust side is compared against:

- parse to integer events (normalized),
- parse to a canonical tree dump,
- emit YAML/JSON from a tree,
- resolve references with given options.

Additional modes cover filters, tree mutation/merge, typed scalar conversion,
fixed-capacity required sizes and paired parse/emission benchmarks. The `emit`
smoke subcommand (parse + re-emit) is a quick build check.

This directory is **not** a cargo workspace member and is never published. No
Rust crate depends on it or on the submodule: `crates/ryml` must build with the
submodule absent (the gate checks the empty `--no-default-features` dependency
graph).

## Build

```sh
cmake -S tools/oracle-cpp -B build-oracle -DCMAKE_BUILD_TYPE=Release
cmake --build build-oracle -j
./build-oracle/oracle-cpp emit benches/corpus/scalar_plain_singleline.yml
```

CI builds it in the `oracle` job and fails loudly if the C++ build breaks; a
silent skip would hollow out the whole verification story.
