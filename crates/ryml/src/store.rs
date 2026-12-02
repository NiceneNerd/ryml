//! Storage seams: one algorithm, two backends.
//!
//! Node and arena storage traits shared by the growable (`Vec`-based) and
/// fixed (caller-provided slice) backends. The algorithms stay the same;
/// only the storage differs.
use crate::error::CapacityError;
use crate::id::NodeId;
use crate::node::Node;
use core::ops::Range;

mod fixed;
#[cfg(feature = "alloc")]
mod vec;

pub(crate) use fixed::{FixedBytes, FixedNodes};
#[cfg(feature = "alloc")]
pub(crate) use vec::{VecBytes, VecNodes};

/// Contiguous node storage with fallible growth.
pub(crate) trait NodeStore {
    /// High-water mark of ever-claimed slots (C++ `m_first_unused`).
    fn len(&self) -> usize;

    /// Total slots available without growing.
    fn capacity(&self) -> usize;

    /// The node at `id`.
    ///
    /// Invariant: ids are minted by this store, so `id < len`.
    fn get(&self, id: NodeId) -> &Node;

    /// Mutable access; same invariant as [`NodeStore::get`].
    fn get_mut(&mut self, id: NodeId) -> &mut Node;

    /// Claim a fresh slot, growing geometrically or failing with the required
    /// capacity. The slot is initialized to `Node::default()`.
    fn push_node(&mut self) -> Result<NodeId, CapacityError>;

    /// Ensure room for at least `cap` slots.
    fn reserve(&mut self, cap: usize) -> Result<(), CapacityError>;

    /// Reset the high-water mark to zero, keeping the allocation.
    fn clear(&mut self);
}

/// Contiguous byte storage for the arena, with fallible bump allocation.
pub(crate) trait ByteStore {
    /// Bytes used.
    fn len(&self) -> usize;

    /// Total bytes available without growing.
    fn capacity(&self) -> usize;

    /// The used bytes.
    fn as_slice(&self) -> &[u8];

    /// The used bytes, mutable.
    fn as_mut_slice(&mut self) -> &mut [u8];

    /// Bump-allocate `n` bytes, returning their range within the store.
    /// New bytes are zeroed, matching the `Vec`-backed behaviour in both
    /// backends.
    fn alloc(&mut self, n: usize) -> Result<Range<usize>, CapacityError>;

    /// Append copied bytes and return their range within the store.
    fn copy(&mut self, bytes: &[u8]) -> Result<Range<usize>, CapacityError> {
        let range = self.alloc(bytes.len())?;
        self.as_mut_slice()[range.clone()].copy_from_slice(bytes);
        Ok(range)
    }

    /// Reset to empty, keeping the allocation.
    fn clear(&mut self);
}
