//! # ryml — a native Rust port of [rapidyaml](https://github.com/biojppm/rapidyaml)
//!
//! `ryml` is a fast YAML/JSON parser with a zero-copy philosophy: scalars point
//! into the source buffer or into the tree's arena instead of being copied and
//! re-allocated per node. This crate is a from-scratch Rust reimplementation of
//! rapidyaml 0.16.0, not a binding to the C++ library.
//!
//! ## Status
//!
//! Phase 1 of the porting plan is complete: the data model (`NodeId`,
//! `Span`, `NodeType`, `Scalar`, `Node`), the storage seams with growable and
//! fixed backends, the tree core (free list, hierarchy, arena), span
//! resolution and the scalar filters are in place. Phase 2 (parser through
//! integer events) is complete: the alloc-gated `parse` module covers flow
//! and block containers, all scalar styles with their filters, documents and
//! annotations, tag resolution, the dedicated JSON engine, source locations
//! and capacity estimation, and it is differentially tested against the C++
//! oracle (strict byte-identical integer events). Phase 3 (tree API on top of
//! the tree handler) is in progress. See `PROGRESS.md` at the repository
//! root.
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

// Unit tests use std containers (property tests, sets) even in the no-alloc
// tier: the test harness links std regardless of the crate's features.
#[cfg(all(test, not(feature = "std")))]
extern crate std;

mod error;
pub mod evt;
pub mod filter;
mod id;
mod node;
mod node_type;
// The parser engine currently requires an allocator for its state stack and
// the growable integer-event recorder; the no-alloc tier parses into fixed
// caller buffers once the fixed sinks land (Phase 2/7 wiring).
#[cfg(feature = "alloc")]
pub mod parse;
mod scalar;
mod span;
mod store;
mod swar;
mod tree;

pub use crate::error::{CapacityError, Resource};
pub use crate::id::NodeId;
pub use crate::node::Node;
pub use crate::node_type::NodeType;
pub use crate::scalar::Scalar;
pub use crate::span::{Origin, Span};
pub use crate::tree::FixedTree;
#[cfg(feature = "alloc")]
pub use crate::tree::{Children, Tree};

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
