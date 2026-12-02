//! Growable `Vec`-based storage backends.
//!
//! Node and arena storage over `Vec` with geometric growth. Used by the owning
/// `Tree` tier.
use super::{ByteStore, NodeStore};
use crate::error::CapacityError;
use crate::id::NodeId;
use crate::node::Node;
use alloc::vec::Vec;
use core::ops::Range;

/// First growth step of the node array, matching C++ `_claim()`.
const NODE_CAP_START: usize = 16;
/// First growth step of the arena, matching C++ `_grow_arena()`
/// (`RYML_DEFAULT_TREE_ARENA_CAPACITY_START`).
const ARENA_CAP_START: usize = 256;

/// Node storage over `Vec<Node>` with geometric growth.
pub(crate) struct VecNodes {
    buf: Vec<Node>,
}

impl VecNodes {
    pub(crate) fn with_capacity(cap: usize) -> Result<Self, CapacityError> {
        let mut buf = Vec::new();
        if cap > 0 {
            buf.try_reserve_exact(cap)
                .map_err(|_| CapacityError::nodes(cap))?;
        }
        Ok(VecNodes { buf })
    }
}

impl NodeStore for VecNodes {
    fn len(&self) -> usize {
        self.buf.len()
    }

    fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    fn get(&self, id: NodeId) -> &Node {
        // Invariant: ids are minted by this store, so id < len.
        &self.buf[id.index()]
    }

    fn get_mut(&mut self, id: NodeId) -> &mut Node {
        // Invariant: ids are minted by this store, so id < len.
        &mut self.buf[id.index()]
    }

    fn push_node(&mut self) -> Result<NodeId, CapacityError> {
        let len = self.buf.len();
        if len >= NodeId::NONE.get() as usize {
            // The u32 index ceiling; NONE reserves the top value (plan §6.1).
            return Err(CapacityError::nodes(len + 1));
        }
        if len == self.buf.capacity() {
            let next = if len == 0 {
                NODE_CAP_START
            } else {
                len.saturating_mul(2).max(len + 1)
            };
            self.buf
                .try_reserve(next - len)
                .map_err(|_| CapacityError::nodes(next))?;
        }
        self.buf.push(Node::default());
        // Cast is safe: len < u32::MAX was checked above.
        Ok(NodeId::new(len as u32))
    }

    fn reserve(&mut self, cap: usize) -> Result<(), CapacityError> {
        if cap > self.buf.capacity() {
            self.buf
                .try_reserve_exact(cap - self.buf.len())
                .map_err(|_| CapacityError::nodes(cap))?;
        }
        Ok(())
    }

    fn clear(&mut self) {
        self.buf.clear();
    }
}

/// Arena storage over `Vec<u8>` with C++-matching growth.
pub(crate) struct VecBytes {
    buf: Vec<u8>,
}

impl VecBytes {
    pub(crate) fn new() -> Self {
        VecBytes { buf: Vec::new() }
    }

    fn reserve(&mut self, n: usize) -> Result<Range<usize>, CapacityError> {
        let start = self.buf.len();
        let required = start
            .checked_add(n)
            .ok_or_else(|| CapacityError::arena(usize::MAX))?;
        if required > self.buf.capacity() {
            // C++ _grow_arena(): max(required, 2 * capacity, 256).
            let doubled = self.buf.capacity().saturating_mul(2);
            let next = required.max(doubled).max(ARENA_CAP_START);
            self.buf
                .try_reserve(next - start)
                .map_err(|_| CapacityError::arena(next))?;
        }
        Ok(start..required)
    }
}

impl ByteStore for VecBytes {
    fn len(&self) -> usize {
        self.buf.len()
    }

    fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    fn alloc(&mut self, n: usize) -> Result<Range<usize>, CapacityError> {
        let range = self.reserve(n)?;
        self.buf.resize(range.end, 0);
        Ok(range)
    }

    fn copy(&mut self, bytes: &[u8]) -> Result<Range<usize>, CapacityError> {
        let range = self.reserve(bytes.len())?;
        self.buf.extend_from_slice(bytes);
        Ok(range)
    }

    fn clear(&mut self) {
        self.buf.clear();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{ARENA_CAP_START, NODE_CAP_START, VecBytes, VecNodes};
    use crate::error::Resource;
    use crate::store::{ByteStore, NodeStore};

    #[test]
    fn nodes_grow_from_16() {
        let mut store = VecNodes::with_capacity(0).unwrap();
        for _ in 0..NODE_CAP_START {
            store.push_node().unwrap();
        }
        assert_eq!(store.len(), NODE_CAP_START);
        assert_eq!(store.capacity(), NODE_CAP_START);
        store.push_node().unwrap();
        assert_eq!(store.capacity(), 2 * NODE_CAP_START);
    }

    #[test]
    fn nodes_honour_requested_capacity() {
        let mut store = VecNodes::with_capacity(100).unwrap();
        for _ in 0..100 {
            store.push_node().unwrap();
        }
        assert_eq!(store.capacity(), 100);
        // The Vec backend grows past a filled reservation instead of failing.
        store.push_node().unwrap();
        assert_eq!(store.len(), 101);
        assert_eq!(store.capacity(), 200);
        store.reserve(400).unwrap();
        assert!(store.capacity() >= 400);
        store.clear();
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn arena_grows_like_cpp() {
        let mut store = VecBytes::new();
        let range = store.alloc(1).unwrap();
        assert_eq!(range, 0..1);
        assert_eq!(store.len(), 1);
        assert!(store.capacity() >= ARENA_CAP_START);
        // New bytes are zeroed in both backends.
        assert_eq!(store.as_slice()[0], 0);
        store.clear();
        assert_eq!(store.len(), 0);
        let range = store.alloc(4).unwrap();
        assert_eq!(range, 0..4);
    }

    #[test]
    fn arena_copy_appends() {
        let mut store = VecBytes::new();
        assert_eq!(store.copy(b"abc").unwrap(), 0..3);
        assert_eq!(store.copy(b"def").unwrap(), 3..6);
        assert_eq!(store.as_slice(), b"abcdef");
    }

    #[test]
    fn arena_alloc_reports_required() {
        let mut store = VecBytes::new();
        store.alloc(8).unwrap();
        let required = usize::MAX;
        let err = store.alloc(required).unwrap_err();
        assert_eq!(err.resource, Resource::Arena);
    }
}
