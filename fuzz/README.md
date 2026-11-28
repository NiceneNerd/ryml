# fuzz

Independent `cargo-fuzz` crate for the native `ryml` port. It path-depends only
on `../crates/ryml`; the C++ submodule is not used. This directory has its own
Cargo workspace and is not a member of the repository's stable workspace.
The nightly toolchain is pinned **here only** (`rust-toolchain.toml`), so
`libfuzzer-sys` never forces nightly onto the library workspace.

## Targets

- `yaml_tree`, `json_tree`: owning tree parsing, scalar/tree accessors and
  bounded YAML/JSON emission.
- `yaml_ints_resize`, `json_ints_resize`: growable integer-event parsing.
- `yaml_ints_noresize`, `json_ints_noresize`: undersized fixed event/arena
  parsing, required-size invariants, and an exact retry from pristine source.
  Successful retries are compared byte-for-byte with the growable recording.
- `parse_emit_parse`: YAML and JSON emit/reparse round trips.
- `resolve`: growable anchor, alias, merge-key and repeated-key resolution with
  bounded alias expansion.
- `scalar_filters_conversions`: every scalar filter in source/destination and
  in-place modes, short-buffer retries, typed reads and typed writes.
- `tree_mutations`: insertion, moves, duplication, cross-tree copies/moves,
  merges, removal, reorder and accessors.
- `fixed_capacity`: fixed YAML/JSON trees, parser scratch and locations, fixed
  emitters, fixed tree mutations and fixed reference resolution.

Run one with, for example:

```sh
cargo fuzz run yaml_ints_noresize
```

A small no-libFuzzer smoke suite exercises every harness on valid, malformed,
non-UTF-8 and reference-heavy inputs:

```sh
cargo test --test smoke
```

The harnesses cap input at 32 KiB, emitted output at 1 MiB, recursive tree
operations at depth 64, and large fixed-tree scratch setups at 8192 node slots.
These are infrastructure limits; no library call is wrapped in
`catch_unwind`, so library panics remain fuzzing failures. Fixed no-resize
passes always restore pristine source before their exact-capacity retry.
