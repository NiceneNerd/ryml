//! Caller-provided fixed-slice backends (T3). No allocation, ever: growth
//! fails with the required capacity, which the capacity sweep (plan §8.4)
//! exercises at every boundary.

use super::{ByteStore, NodeStore};
use crate::error::CapacityError;
use crate::id::NodeId;
use crate::node::Node;
use core::ops::Range;

/// Node storage over a caller-provided slice, with logical length tracked
/// separately. Exposed as initialized slices; no `MaybeUninit`.
pub(crate) struct FixedNodes<'a> {
    buf: &'a mut [Node],
    len: usize,
}

impl<'a> FixedNodes<'a> {
    pub(crate) fn new(buf: &'a mut [Node]) -> Self {
        FixedNodes { buf, len: 0 }
    }
}

impl NodeStore for FixedNodes<'_> {
    fn len(&self) -> usize {
        self.len
    }

    fn capacity(&self) -> usize {
        self.buf.len()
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
        if self.len >= NodeId::NONE.get() as usize || self.len == self.buf.len() {
            return Err(CapacityError::nodes(self.len + 1));
        }
        let id = self.len;
        // Cast is safe: len < buf.len() and NodeId::NONE ceiling checked above.
        self.buf[self.len] = Node::default();
        self.len += 1;
        Ok(NodeId::new(id as u32))
    }

    fn reserve(&mut self, cap: usize) -> Result<(), CapacityError> {
        if cap > self.buf.len() {
            Err(CapacityError::nodes(cap))
        } else {
            Ok(())
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// Arena storage over a caller-provided byte slice.
pub(crate) struct FixedBytes<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> FixedBytes<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        FixedBytes { buf, len: 0 }
    }
}

impl ByteStore for FixedBytes<'_> {
    fn len(&self) -> usize {
        self.len
    }

    fn capacity(&self) -> usize {
        self.buf.len()
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf[..self.len]
    }

    fn alloc(&mut self, n: usize) -> Result<Range<usize>, CapacityError> {
        let required = self
            .len
            .checked_add(n)
            .ok_or_else(|| CapacityError::arena(usize::MAX))?;
        if required > self.buf.len() {
            return Err(CapacityError::arena(required));
        }
        // Zero the new region, matching the Vec backend's resize.
        self.buf[self.len..required].fill(0);
        let range = self.len..required;
        self.len = required;
        Ok(range)
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{FixedBytes, FixedNodes};
    use crate::error::Resource;
    use crate::store::{ByteStore, NodeStore};

    #[test]
    fn nodes_fail_at_capacity() {
        let mut slots = [crate::node::Node::default(); 3];
        let mut store = FixedNodes::new(&mut slots);
        for i in 0..3 {
            let id = store.push_node().unwrap();
            assert_eq!(id.get(), i);
        }
        let err = store.push_node().unwrap_err();
        assert_eq!(err.resource, Resource::Nodes);
        assert_eq!(err.required, Some(4));
        assert_eq!(store.len(), 3);
        assert_eq!(store.capacity(), 3);
        store.reserve(3).unwrap();
        let err = store.reserve(4).unwrap_err();
        assert_eq!(err.required, Some(4));
        store.clear();
        assert_eq!(store.len(), 0);
        // The buffer itself is untouched and reusable.
        assert_eq!(store.capacity(), 3);
    }

    #[test]
    fn arena_fails_at_boundary() {
        let mut bytes = [0u8; 8];
        let mut store = FixedBytes::new(&mut bytes);
        assert_eq!(store.alloc(8).unwrap(), 0..8);
        let err = store.alloc(1).unwrap_err();
        assert_eq!(err.resource, Resource::Arena);
        assert_eq!(err.required, Some(9));
        store.clear();
        assert_eq!(store.alloc(8).unwrap(), 0..8);
        store.clear();
        assert_eq!(store.as_slice(), &[] as &[u8]);
    }

    #[test]
    fn arena_zeroes_new_region() {
        let mut bytes = [0xffu8; 4];
        let mut store = FixedBytes::new(&mut bytes);
        store.alloc(2).unwrap();
        assert_eq!(store.as_slice(), &[0, 0]);
    }
}
