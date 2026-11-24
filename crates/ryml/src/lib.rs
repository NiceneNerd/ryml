//! # ryml — a native Rust port of [rapidyaml](https://github.com/biojppm/rapidyaml)
//!
//! `ryml` is a fast YAML/JSON parser with a zero-copy philosophy: scalars point
//! into the source buffer or into the tree's arena instead of being copied and
//! re-allocated per node. This crate is a from-scratch Rust reimplementation of
//! rapidyaml 0.16.0, not a binding to the C++ library.
//!
//! ## Status
//!
//! Phase 0 of the porting plan: the workspace, feature tiers, CI, gate command
//! and differential-oracle scaffolding are in place. The parser, tree, emitter
//! and resolver land in later phases; see `PROGRESS.md` at the repository root.
//!
//! ## Build tiers
//!
//! | Tier  | features                    | allocation                      |
//! |-------|-----------------------------|---------------------------------|
//! | `std` | `default`                   | yes (global allocator)          |
//! | alloc | `alloc` (no `std`)          | yes (global allocator)          |
//! | none  | `--no-default-features`     | none; caller-provided buffers   |
//!
//! The crate is unconditionally `#![no_std]`; the `std` feature only adds the
//! `std`-dependent conveniences on top of `alloc`.
//!
//! ## Safety
//!
//! This crate contains no `unsafe` code (`#![forbid(unsafe_code)]`, enforced by
//! CI). All parsing is safe Rust operating on byte slices and offsets.
//!
//! ## Compatibility
//!
//! Behavioural parity with rapidyaml 0.16.0 is the contract, including its
//! deliberate deviations from the YAML specification; the deviation table lives
//! in `docs/compatibility-contract.md` in the repository root. The C++ library
//! (pinned at the commit in [`BASELINE`]) is the arbiter of correctness, via the
//! differential oracle in `tools/oracle-cpp`.

#![forbid(unsafe_code)]
#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

/// The C++ baseline this port targets: rapidyaml 0.16.0 at the pinned oracle
/// commit (the `ext/rapidyaml` submodule). Recorded here so the pin travels with
/// the code, not only with the ledger.
pub const BASELINE: &str = "0.16.0 @ 9eb7ceb2af8211207ec9e93343e087586946f36f";

#[cfg(test)]
mod tests {
    use super::BASELINE;

    #[test]
    fn baseline_is_pinned() {
        assert!(BASELINE.starts_with("0.16.0 @ 9eb7ceb2"));
    }
}
