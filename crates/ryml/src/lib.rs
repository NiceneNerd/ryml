//! [![crates.io](https://img.shields.io/crates/v/ryml)](https://crates.io/crates/ryml)
//! [![api](https://img.shields.io/badge/api-rustdoc-558b2f)](https://docs.rs/ryml/)
//! [![license](https://img.shields.io/badge/license-MIT-blue)](https://spdx.org/licenses/MIT.html)
//!
//! # ⚠️🛑🚨 VIBE-CODED SLOP WARNING 🚨🛑⚠️
//!
//! This software is **almost entirely** produced by LLMs. As I have long said, AI agents are very
//! curious tools: it's like having a highly talented assistant with ADD and substance abuse issues.
//! So why do I use them? Well, they can accomplish quite a bit, even if poorly, and my condition of
//! life no longer permits me quite so much time for involved programming projects as I once had.
//! In particular, I have an excellent wife, seven children, several chickens (fewer every week,
//! though), and an honestly-more-than-full-time job as a humanities teacher at a classical
//! Christian school. I love this life and render thanks to God for it daily, but it does put limits
//! on how much code I can crank out.
//!
//! Thus, clankers to the rescue. They can do an awful lot in the time it would take for me to
//! research and implement new projects on my own. I can't say the quality is great (not that the
//! quality of my own work has always been stellar; just look at [BCML](https://github.com/NiceneNerd/BCML)),
//! but I can say that I usually know enough about what's going on to make sure it's not a **complete**
//! mess.
//!
//! Do be suspicious of this work. Feel free to add human review. You don't have to trust the
//! clankers. My only assurance is that, if I bothered posting a README, it probably means the
//! output was good enough to satisfy my own daily use.
//!
//! # ryml - Rapid YAML in Rust
//!
//! Rapid YAML/ryml is a C++ library to parse and emit YAML, and do it fast. This
//! crate is a native Rust reimplementation of rapidyaml 0.16.0. It contains no C++
//! code and no FFI bindings. Not all of the C++ API is covered yet, and some of
//! it probably never will be, but the core functionality is all in place: parse,
//! tree, emit, resolve.
//!
//! This crate replaces the older `ryml` crate (0.3.x), which was a set of FFI
//! bindings to the C++ library under GPL-3.0-or-later. This 0.4.0 release is a
//! from-scratch safe-Rust port of rapidyaml 0.16.0, MIT licensed and containing
//! no C++ code.
//!
//! A basic example of how to use this crate:
//!
//! ```rust
//! # #[cfg(feature = "alloc")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use ryml::parse::parse_tree;
//! use ryml::{emit_yaml_vec, EmitOptions};
//!
//! let src = b"Hello: World
//! Names: [Caleb, Voronwe, 'Nicene Nerd']
//! Credo: !!apostolicus
//!   - in Deum, Patrem omnipotentem
//!   - et in Iesum Christum, Filium eius unicum
//!   - in Spiritum Sanctum
//! ";
//!
//! let tree = parse_tree(src)?;
//! let root = tree.root();
//!
//! assert_eq!(tree.num_children(root), 3);
//!
//! let hello = tree.find_child(root, b"Hello").ok_or("missing Hello")?;
//! assert_eq!(tree.val(hello), Some(&b"World"[..]));
//!
//! let names = tree.find_child(root, b"Names").ok_or("missing Names")?;
//! for child in tree.children(names) {
//!     println!("{}", String::from_utf8_lossy(tree.val(child).unwrap()));
//! }
//!
//! let credo = tree.find_child(root, b"Credo").ok_or("missing Credo")?;
//! assert_eq!(tree.val_tag(credo), Some(&b"!!apostolicus"[..]));
//!
//! let output = emit_yaml_vec(&tree, root, EmitOptions::default())?;
//! assert!(!output.is_empty());
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "alloc"))]
//! # fn main() {}
//! ```
//!
//! ## Attribution and licence
//!
//! rapidyaml is Copyright (c) 2018 Joao Paulo Magalhaes and is MIT licensed;
//! see the LICENSE file in the repository root, which retains the original
//! copyright and permission notice as required by the MIT licence. This port
//! is a derivative work of that codebase and carries the same notice.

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

mod buf;
pub mod emit;
mod error;
pub mod evt;
pub mod filter;
mod id;
mod node;
mod node_type;
pub mod parse;
mod resolve;
mod scalar;
mod scalar_read;
mod scalar_write;
mod span;
mod store;
mod swar;
mod tree;

#[cfg(feature = "std")]
pub use crate::emit::IoWriter;
pub use crate::emit::{
    EmitError, EmitOptions, EmitOutcome, FmtWriter, Writer, emit_fixed_json, emit_fixed_yaml,
};
#[cfg(feature = "alloc")]
pub use crate::emit::{
    append_json, append_yaml, emit_json, emit_json_to, emit_json_vec, emit_yaml, emit_yaml_to,
    emit_yaml_vec,
};
pub use crate::error::{CapacityError, Resource};
pub use crate::id::NodeId;
pub use crate::node::Node;
pub use crate::node_type::NodeType;
#[cfg(feature = "alloc")]
pub use crate::resolve::ReferenceResolver;
pub use crate::resolve::{
    Anchor, FixedReferenceResolver, FixedResolverBuffers, GatherFrame, KnownEntry, ResolveError,
    ResolveErrorKind, ResolveOptions, Work,
};
pub use crate::scalar::Scalar;
pub use crate::scalar_read::{ByteChar, FromScalar, ReadError, ScalarError, parse_scalar};
pub use crate::scalar_write::{ToScalar, WriteOutcome, write_scalar};
pub use crate::span::{Origin, Span};
#[cfg(feature = "alloc")]
pub use crate::tree::{Children, Tree};
pub use crate::tree::{DuplicateFrame, FixedTree, FixedTreeScratch, TagDirective};

/// The C++ baseline this port targets: rapidyaml 0.16.0 at the pinned commit
/// (the `ext/rapidyaml` submodule). Recorded here so the pin travels with
/// the code.
pub const BASELINE: &str = "0.16.0 @ 9eb7ceb2af8211207ec9e93343e087586946f36f";

#[cfg(test)]
mod tests {
    use super::BASELINE;

    #[test]
    fn baseline_is_pinned() {
        assert!(BASELINE.starts_with("0.16.0 @ 9eb7ceb2"));
    }
}
