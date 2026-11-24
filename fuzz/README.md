# fuzz

`cargo-fuzz` targets for the port land here in Phase 6, ported from the C++
`test/test_fuzz/*.cpp` (yaml/json × tree/ints-resize/ints-noresize, plus the
serialize round-trip fuzzers).

The nightly toolchain is pinned **here only** (`rust-toolchain.toml`), so the
fuzzing dependency (`libfuzzer-sys`) never forces nightly onto the rest of the
workspace. This directory is not a cargo workspace member.
