//! The tree core and its two public shells: `Tree` (owning) and `FixedTree`
//! (caller-provided buffers).
//!
//! The tree is built once and mutated in place: set keys and values, change
//! types, add anchors and tags, duplicate subtrees. Scalar setters copy their
//! bytes into the tree arena, so a node never holds a view of caller memory.

use crate::buf::{Buf, FixedBuf};
use crate::error::{CapacityError, Resource};
use crate::id::NodeId;
use crate::node::Node;
use crate::node_type::NodeType;
use crate::parse::state::Location;
#[cfg(feature = "alloc")]
use crate::scalar::Scalar;
use crate::scalar_read::{FromScalar, ReadError};
use crate::span::Origin;
use crate::span::Span;
use crate::store::{ByteStore, FixedBytes, FixedNodes, NodeStore};

#[cfg(feature = "alloc")]
use crate::store::{VecBytes, VecNodes};
#[cfg(feature = "alloc")]
use alloc::vec::Vec;

/// A retained `%TAG` directive (C++ `TagDirective`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagDirective {
    /// The directive handle, such as `!e!`.
    pub handle: Span,
    /// The expansion prefix.
    pub prefix: Span,
    /// The document node to which this directive applies.
    pub doc_id: NodeId,
}

impl TagDirective {
    const EMPTY: TagDirective = TagDirective {
        handle: Span::source(0, 0),
        prefix: Span::source(0, 0),
        doc_id: NodeId::NONE,
    };
}

/// One frame of explicit subtree-duplication scratch.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DuplicateFrame {
    dst: NodeId,
    child: NodeId,
    prev: NodeId,
}

/// Caller-provided scratch for allocation-free fixed-tree duplication.
pub struct FixedTreeScratch<'a> {
    frames: &'a mut [DuplicateFrame],
}

impl<'a> FixedTreeScratch<'a> {
    /// Borrow duplication frames. Deep trees need one frame per open level.
    pub fn new(frames: &'a mut [DuplicateFrame]) -> Self {
        FixedTreeScratch { frames }
    }
}

/// All tree algorithms, generic over the stores.
pub(crate) struct TreeCore<N: NodeStore, B: ByteStore> {
    pub(crate) nodes: N,
    pub(crate) arena: B,
    free_head: NodeId,
    free_tail: NodeId,
    size: u32,
    directives: [TagDirective; 4],
    num_directives: usize,
}

impl<N: NodeStore, B: ByteStore> TreeCore<N, B> {
    /// Build a core and claim its root (C++ claims the root on construction
    /// and after every clear).
    pub(crate) fn new(nodes: N, arena: B) -> Result<Self, CapacityError> {
        let mut core = TreeCore {
            nodes,
            arena,
            free_head: NodeId::NONE,
            free_tail: NodeId::NONE,
            size: 0,
            directives: [TagDirective::EMPTY; 4],
            num_directives: 0,
        };
        core.claim_root()?;
        Ok(core)
    }

    fn claim_root(&mut self) -> Result<(), CapacityError> {
        let root = self.claim()?;
        debug_assert_eq!(root, NodeId::ROOT);
        self.set_hierarchy(root, NodeId::NONE, NodeId::NONE);
        Ok(())
    }

    /// Remove a node from the free list (C++ `_free_list_rem`). As in C++,
    /// the tail is left untouched; it is only consulted when the head is empty.
    #[cfg(feature = "alloc")]
    fn free_list_rem(&mut self, id: NodeId) {
        if self.free_head == id {
            self.free_head = self.nodes.get(id).raw_next_sibling();
        }
        self.rem_hierarchy(id);
    }

    /// Port of C++ `Tree::_claim()`: pop the free list, else grow the array.
    fn claim(&mut self) -> Result<NodeId, CapacityError> {
        let id = if self.free_head.is_some() {
            let head = self.free_head;
            let next = self.nodes.get(head).raw_next_sibling();
            self.free_head = next;
            if next.is_none() {
                self.free_tail = NodeId::NONE;
            } else {
                self.nodes.get_mut(next).set_prev_sibling(NodeId::NONE);
            }
            head
        } else {
            self.nodes.push_node()?
        };
        self.size += 1;
        // C++ _claim() ends with _clear(ichild) and prev/next = NONE; a full
        // default reset reaches the same state.
        *self.nodes.get_mut(id) = Node::default();
        Ok(id)
    }

    /// Port of C++ `Tree::_release()` for a single node.
    ///
    /// The caller must ensure the node has no children; releasing a subtree
    /// arrives with `remove_children` in the tree-API phase.
    pub(crate) fn release(&mut self, id: NodeId) {
        debug_assert!(id.index() < self.nodes.len(), "released id out of range");
        debug_assert!(self.nodes.get(id).raw_first_child().is_none());
        self.rem_hierarchy(id);
        self.free_list_add(id);
        self.nodes.get_mut(id).clear();
        self.size -= 1;
    }

    /// Port of C++ `Tree::_free_list_add()`: push to the front, reusing the
    /// freed node's sibling links.
    fn free_list_add(&mut self, id: NodeId) {
        let next = self.free_head;
        let node = self.nodes.get_mut(id);
        node.set_parent(NodeId::NONE);
        node.set_next_sibling(next);
        node.set_prev_sibling(NodeId::NONE);
        if next.is_some() {
            self.nodes.get_mut(next).set_prev_sibling(id);
        }
        self.free_head = id;
        if self.free_tail.is_none() {
            self.free_tail = id;
        }
    }

    /// Port of C++ `Tree::_set_hierarchy()`: link `child` under `parent`,
    /// after `prev_sibling` (or as first child when it is `NONE`).
    fn set_hierarchy(&mut self, child: NodeId, parent: NodeId, prev_sibling: NodeId) {
        {
            let node = self.nodes.get_mut(child);
            node.set_parent(parent);
            node.set_prev_sibling(NodeId::NONE);
            node.set_next_sibling(NodeId::NONE);
        }
        if parent.is_none() {
            return;
        }
        let next_sibling = if prev_sibling.is_some() {
            self.nodes.get(prev_sibling).raw_next_sibling()
        } else {
            self.nodes.get(parent).raw_first_child()
        };
        if prev_sibling.is_some() {
            self.nodes.get_mut(prev_sibling).set_next_sibling(child);
            self.nodes.get_mut(child).set_prev_sibling(prev_sibling);
        }
        if next_sibling.is_some() {
            self.nodes.get_mut(next_sibling).set_prev_sibling(child);
            self.nodes.get_mut(child).set_next_sibling(next_sibling);
        }
        let (first_child, last_child) = {
            let p = self.nodes.get(parent);
            (p.raw_first_child(), p.raw_last_child())
        };
        if first_child.is_none() {
            let p = self.nodes.get_mut(parent);
            p.set_first_child(child);
            p.set_last_child(child);
        } else {
            let (child_next, child_prev) = {
                let c = self.nodes.get(child);
                (c.raw_next_sibling(), c.raw_prev_sibling())
            };
            let p = self.nodes.get_mut(parent);
            if child_next == first_child {
                p.set_first_child(child);
            }
            if child_prev == last_child {
                p.set_last_child(child);
            }
        }
    }

    /// Port of C++ `Tree::_rem_hierarchy()`: unlink from parent and sibling
    /// chain, leaving the node's own links for the free list.
    fn rem_hierarchy(&mut self, id: NodeId) {
        let (parent, prev, next) = {
            let node = self.nodes.get(id);
            (
                node.raw_parent(),
                node.raw_prev_sibling(),
                node.raw_next_sibling(),
            )
        };
        if parent.is_some() {
            let p = self.nodes.get_mut(parent);
            if p.raw_first_child() == id {
                p.set_first_child(next);
            }
            if p.raw_last_child() == id {
                p.set_last_child(prev);
            }
        }
        if prev.is_some() {
            self.nodes.get_mut(prev).set_next_sibling(next);
        }
        if next.is_some() {
            self.nodes.get_mut(next).set_prev_sibling(prev);
        }
    }

    /// Append a child as the last child of `parent`.
    pub(crate) fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        let prev = self.nodes.get(parent).raw_last_child();
        let child = self.claim()?;
        // Unlike set_hierarchy(), appending never has a next sibling and never
        // changes the first-child link unless this is the first child. Keeping
        // that common case separate avoids several redundant node accesses on
        // every node claimed by the parser.
        let node = self.nodes.get_mut(child);
        node.set_parent(parent);
        node.set_prev_sibling(prev);
        if prev.is_some() {
            self.nodes.get_mut(prev).set_next_sibling(child);
        } else {
            self.nodes.get_mut(parent).set_first_child(child);
        }
        self.nodes.get_mut(parent).set_last_child(child);
        Ok(child)
    }

    /// Insert a child after `after`, or first when `after` is `NONE`.
    #[cfg(feature = "alloc")]
    pub(crate) fn insert_child(
        &mut self,
        parent: NodeId,
        after: NodeId,
    ) -> Result<NodeId, CapacityError> {
        debug_assert!(parent.is_some());
        debug_assert!(after.is_none() || self.nodes.get(after).raw_parent() == parent);
        let child = self.claim()?;
        self.set_hierarchy(child, parent, after);
        Ok(child)
    }

    /// Remove all descendants, keeping `node` itself (C++ `remove_children`).
    /// The post-order walk uses the existing hierarchy links instead of the
    /// call stack, and releases nodes in the same order as the C++ recursion.
    pub(crate) fn remove_children(&mut self, node: NodeId) {
        let mut current = self.nodes.get(node).raw_first_child();
        while current.is_some() {
            let first = self.nodes.get(current).raw_first_child();
            if first.is_some() {
                current = first;
                continue;
            }
            let parent = self.nodes.get(current).raw_parent();
            let next = self.nodes.get(current).raw_next_sibling();
            self.release(current);
            if next.is_some() {
                current = next;
                continue;
            }
            current = parent;
            while current != node {
                let parent = self.nodes.get(current).raw_parent();
                let next = self.nodes.get(current).raw_next_sibling();
                self.release(current);
                if next.is_some() {
                    current = next;
                    break;
                }
                current = parent;
            }
            if current == node {
                current = NodeId::NONE;
            }
        }
    }

    /// Remove a node and its complete subtree (C++ `remove`).
    pub(crate) fn remove(&mut self, node: NodeId) {
        debug_assert!(node != NodeId::ROOT, "the root cannot be removed");
        self.remove_children(node);
        self.release(node);
    }

    /// Move a node within its parent's child list (C++ `move(node, after)`).
    pub(crate) fn move_after(&mut self, node: NodeId, after: NodeId) {
        debug_assert!(node != NodeId::ROOT && node != after);
        let parent = self.nodes.get(node).raw_parent();
        debug_assert!(after.is_none() || self.nodes.get(after).raw_parent() == parent);
        self.rem_hierarchy(node);
        self.set_hierarchy(node, parent, after);
    }

    /// Move a subtree beneath another parent (C++ `move(node, parent, after)`).
    #[cfg(feature = "alloc")]
    pub(crate) fn move_to(&mut self, node: NodeId, parent: NodeId, after: NodeId) {
        debug_assert!(node != NodeId::ROOT && node != after && parent != node && parent != after);
        debug_assert!(after.is_none() || self.nodes.get(after).raw_parent() == parent);
        self.rem_hierarchy(node);
        self.set_hierarchy(node, parent, after);
    }

    /// Move a child beneath another parent, preserving sibling order.
    fn move_child(&mut self, child: NodeId, parent: NodeId, prev: NodeId) {
        self.rem_hierarchy(child);
        self.set_hierarchy(child, parent, prev);
    }

    /// Swap type and scalar properties while retaining links.
    #[cfg(feature = "alloc")]
    fn swap_props(&mut self, a: NodeId, b: NodeId) {
        let (a_ty, a_key, a_val) = {
            let a = self.nodes.get(a);
            (a.ty(), *a.key(), *a.val())
        };
        let (b_ty, b_key, b_val) = {
            let b = self.nodes.get(b);
            (b.ty(), *b.key(), *b.val())
        };
        {
            let a = self.nodes.get_mut(a);
            a.ty_mut().set(b_ty);
            *a.key_mut() = b_key;
            *a.val_mut() = b_val;
        }
        let b = self.nodes.get_mut(b);
        b.ty_mut().set(a_ty);
        *b.key_mut() = a_key;
        *b.val_mut() = a_val;
    }

    /// Copy a live node's hierarchy to a slot being removed from the free
    /// list (C++ `_copy_hierarchy`).
    #[cfg(feature = "alloc")]
    fn copy_hierarchy(&mut self, dst: NodeId, src: NodeId) {
        let (parent, first, last, prev, next) = {
            let src = self.nodes.get(src);
            (
                src.raw_parent(),
                src.raw_first_child(),
                src.raw_last_child(),
                src.raw_prev_sibling(),
                src.raw_next_sibling(),
            )
        };
        let mut child = first;
        while child.is_some() {
            self.nodes.get_mut(child).set_parent(dst);
            child = self.nodes.get(child).raw_next_sibling();
        }
        if prev.is_some() {
            self.nodes.get_mut(prev).set_next_sibling(dst);
        }
        if next.is_some() {
            self.nodes.get_mut(next).set_prev_sibling(dst);
        }
        if self.nodes.get(parent).raw_first_child() == src {
            self.nodes.get_mut(parent).set_first_child(dst);
        }
        if self.nodes.get(parent).raw_last_child() == src {
            self.nodes.get_mut(parent).set_last_child(dst);
        }
        let dst = self.nodes.get_mut(dst);
        dst.set_parent(parent);
        dst.set_first_child(first);
        dst.set_last_child(last);
        dst.set_prev_sibling(prev);
        dst.set_next_sibling(next);
    }

    /// Swap two live nodes' hierarchy positions (C++ `_swap_hierarchy`).
    #[cfg(feature = "alloc")]
    fn swap_hierarchy(&mut self, ia: NodeId, ib: NodeId) {
        if ia == ib {
            return;
        }
        let (a_parent, a_first, a_prev, a_next) = {
            let a = self.nodes.get(ia);
            (
                a.raw_parent(),
                a.raw_first_child(),
                a.raw_prev_sibling(),
                a.raw_next_sibling(),
            )
        };
        let (b_parent, b_first, b_prev, b_next) = {
            let b = self.nodes.get(ib);
            (
                b.raw_parent(),
                b.raw_first_child(),
                b.raw_prev_sibling(),
                b.raw_next_sibling(),
            )
        };

        let mut child = a_first;
        while child.is_some() {
            if child != ia && child != ib {
                self.nodes.get_mut(child).set_parent(ib);
            }
            child = self.nodes.get(child).raw_next_sibling();
        }
        let mut child = b_first;
        while child.is_some() {
            if child != ia && child != ib {
                self.nodes.get_mut(child).set_parent(ia);
            }
            child = self.nodes.get(child).raw_next_sibling();
        }

        if a_parent == b_parent {
            let (first, last) = {
                let p = self.nodes.get(a_parent);
                (p.raw_first_child(), p.raw_last_child())
            };
            if (first == ib && last == ia) || (first == ia && last == ib) {
                self.nodes.get_mut(a_parent).set_first_child(last);
                self.nodes.get_mut(a_parent).set_last_child(first);
            } else {
                let mut changed = false;
                if self.nodes.get(a_parent).raw_first_child() == ia {
                    self.nodes.get_mut(a_parent).set_first_child(ib);
                    changed = true;
                }
                if self.nodes.get(a_parent).raw_last_child() == ia {
                    self.nodes.get_mut(a_parent).set_last_child(ib);
                    changed = true;
                }
                if self.nodes.get(b_parent).raw_first_child() == ib && !changed {
                    self.nodes.get_mut(b_parent).set_first_child(ia);
                }
                if self.nodes.get(b_parent).raw_last_child() == ib && !changed {
                    self.nodes.get_mut(b_parent).set_last_child(ia);
                }
            }
        } else {
            if self.nodes.get(a_parent).raw_first_child() == ia {
                self.nodes.get_mut(a_parent).set_first_child(ib);
            }
            if self.nodes.get(a_parent).raw_last_child() == ia {
                self.nodes.get_mut(a_parent).set_last_child(ib);
            }
            if self.nodes.get(b_parent).raw_first_child() == ib {
                self.nodes.get_mut(b_parent).set_first_child(ia);
            }
            if self.nodes.get(b_parent).raw_last_child() == ib {
                self.nodes.get_mut(b_parent).set_last_child(ia);
            }
        }

        let a_last = self.nodes.get(ia).raw_last_child();
        let b_last = self.nodes.get(ib).raw_last_child();
        self.nodes.get_mut(ia).set_first_child(b_first);
        self.nodes.get_mut(ia).set_last_child(b_last);
        self.nodes.get_mut(ib).set_first_child(a_first);
        self.nodes.get_mut(ib).set_last_child(a_last);

        if a_prev != ib && b_prev != ia && a_next != ib && b_next != ia {
            if a_prev.is_some() {
                self.nodes.get_mut(a_prev).set_next_sibling(ib);
            }
            if a_next.is_some() {
                self.nodes.get_mut(a_next).set_prev_sibling(ib);
            }
            if b_prev.is_some() {
                self.nodes.get_mut(b_prev).set_next_sibling(ia);
            }
            if b_next.is_some() {
                self.nodes.get_mut(b_next).set_prev_sibling(ia);
            }
            self.nodes.get_mut(ia).set_prev_sibling(b_prev);
            self.nodes.get_mut(ia).set_next_sibling(b_next);
            self.nodes.get_mut(ib).set_prev_sibling(a_prev);
            self.nodes.get_mut(ib).set_next_sibling(a_next);
        } else if a_next == ib {
            if a_prev.is_some() {
                self.nodes.get_mut(a_prev).set_next_sibling(ib);
            }
            if b_next.is_some() {
                self.nodes.get_mut(b_next).set_prev_sibling(ia);
            }
            self.nodes.get_mut(ib).set_prev_sibling(a_prev);
            self.nodes.get_mut(ib).set_next_sibling(ia);
            self.nodes.get_mut(ia).set_prev_sibling(ib);
            self.nodes.get_mut(ia).set_next_sibling(b_next);
        } else {
            debug_assert_eq!(a_prev, ib, "swapped siblings must be adjacent");
            if b_prev.is_some() {
                self.nodes.get_mut(b_prev).set_next_sibling(ia);
            }
            if a_next.is_some() {
                self.nodes.get_mut(a_next).set_prev_sibling(ib);
            }
            self.nodes.get_mut(ia).set_prev_sibling(b_prev);
            self.nodes.get_mut(ia).set_next_sibling(ib);
            self.nodes.get_mut(ib).set_prev_sibling(ia);
            self.nodes.get_mut(ib).set_next_sibling(a_next);
        }

        if a_parent != ib && b_parent != ia {
            self.nodes.get_mut(ia).set_parent(b_parent);
            self.nodes.get_mut(ib).set_parent(a_parent);
        } else if a_parent == ib && b_parent != ia {
            self.nodes.get_mut(ia).set_parent(b_parent);
            self.nodes.get_mut(ib).set_parent(ia);
        } else {
            debug_assert!(a_parent != ib && b_parent == ia);
            self.nodes.get_mut(ib).set_parent(a_parent);
            self.nodes.get_mut(ia).set_parent(ib);
        }
    }

    /// Swap a live node with another live or free slot (C++ `_swap`).
    #[cfg(feature = "alloc")]
    fn swap_nodes(&mut self, a: NodeId, b: NodeId) {
        let a_live = !self.nodes.get(a).ty().is_notype();
        let b_live = !self.nodes.get(b).ty().is_notype();
        match (a_live, b_live) {
            (true, true) => {
                self.swap_props(a, b);
                self.swap_hierarchy(a, b);
            }
            (false, true) => {
                self.copy_props(a, b);
                self.free_list_rem(a);
                self.copy_hierarchy(a, b);
                self.nodes.get_mut(b).clear();
                self.free_list_add(b);
            }
            (true, false) => {
                self.copy_props(b, a);
                self.free_list_rem(b);
                self.copy_hierarchy(b, a);
                self.nodes.get_mut(a).clear();
                self.free_list_add(a);
            }
            (false, false) => {
                debug_assert!(false, "reorder never swaps two free slots");
            }
        }
    }

    #[cfg(feature = "alloc")]
    fn reorder_node(&mut self, node: &mut NodeId, mut count: u32) -> u32 {
        let target = NodeId::new(count);
        if *node != target {
            self.swap_nodes(*node, target);
            *node = target;
        }
        count += 1;
        let mut child = self.nodes.get(*node).raw_first_child();
        while child.is_some() {
            count = self.reorder_node(&mut child, count);
            child = self.nodes.get(child).raw_next_sibling();
        }
        count
    }

    /// Compact live nodes into depth-first id order (C++ `reorder`). Existing
    /// node ids are invalidated; the free list remains available for claims.
    #[cfg(feature = "alloc")]
    pub(crate) fn reorder(&mut self) {
        let mut root = NodeId::ROOT;
        self.reorder_node(&mut root, 0);
    }

    /// Copy all type and scalar properties, retaining the destination's links.
    fn copy_props(&mut self, dst: NodeId, src: NodeId) {
        let (ty, key, val) = {
            let src = self.nodes.get(src);
            (src.ty(), *src.key(), *src.val())
        };
        let dst = self.nodes.get_mut(dst);
        dst.ty_mut().set(ty);
        *dst.key_mut() = key;
        *dst.val_mut() = val;
    }

    /// Duplicate a subtree, reusing this tree's scalar spans.
    #[cfg(feature = "alloc")]
    pub(crate) fn duplicate(
        &mut self,
        node: NodeId,
        parent: NodeId,
        after: NodeId,
    ) -> Result<NodeId, CapacityError> {
        let mut stack = Vec::new();
        self.duplicate_with(node, parent, after, &mut stack)
    }

    /// Duplicate a subtree with explicit caller-owned traversal frames.
    pub(crate) fn duplicate_with<S: Buf<DuplicateFrame>>(
        &mut self,
        node: NodeId,
        parent: NodeId,
        after: NodeId,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        debug_assert!(node != NodeId::ROOT && parent.is_some());
        debug_assert!(after.is_none() || self.nodes.get(after).raw_parent() == parent);
        let copy = self.claim()?;
        self.copy_props(copy, node);
        self.set_hierarchy(copy, parent, after);
        self.duplicate_children_with(node, copy, NodeId::NONE, stack)?;
        Ok(copy)
    }

    /// Duplicate every child, returning the last new child or `after` when
    /// the source has no children (C++ `duplicate_children`).
    #[cfg(feature = "alloc")]
    pub(crate) fn duplicate_children(
        &mut self,
        node: NodeId,
        parent: NodeId,
        after: NodeId,
    ) -> Result<NodeId, CapacityError> {
        let mut stack = Vec::new();
        self.duplicate_children_with(node, parent, after, &mut stack)
    }

    /// Duplicate children with explicit traversal frames. This is the shared
    /// recursion-safe implementation for growable and fixed trees.
    pub(crate) fn duplicate_children_with<S: Buf<DuplicateFrame>>(
        &mut self,
        node: NodeId,
        parent: NodeId,
        after: NodeId,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        debug_assert!(after.is_none() || self.nodes.get(after).raw_parent() == parent);
        stack.clear();
        stack
            .push(DuplicateFrame {
                dst: parent,
                child: self.nodes.get(node).raw_first_child(),
                prev: after,
            })
            .map_err(|err| err.for_resource(Resource::Scratch))?;
        while let Some(frame) = stack.last_mut() {
            if frame.child.is_none() {
                let finished = stack.pop();
                if let Some(finished) = finished {
                    if let Some(parent) = stack.last_mut() {
                        // C++ reads the next source sibling only after the
                        // complete recursive duplication. This matters when
                        // source and destination overlap.
                        parent.child = self.nodes.get(parent.child).raw_next_sibling();
                    } else {
                        return Ok(finished.prev);
                    }
                }
                continue;
            }
            let src_child = frame.child;
            let copy = self.claim()?;
            self.copy_props(copy, src_child);
            self.set_hierarchy(copy, frame.dst, frame.prev);
            frame.prev = copy;
            let child = self.nodes.get(src_child).raw_first_child();
            stack
                .push(DuplicateFrame {
                    dst: copy,
                    child,
                    prev: NodeId::NONE,
                })
                .map_err(|err| err.for_resource(Resource::Scratch))?;
        }
        Ok(after)
    }

    /// `duplicate_contents` with caller-owned traversal frames.
    pub(crate) fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError> {
        self.copy_props_wo_key(dst, src);
        let after = self.nodes.get(dst).raw_last_child();
        self.duplicate_children_with(src, dst, after, stack)?;
        Ok(())
    }

    /// Copy value/container properties without copying key properties.
    fn copy_props_wo_key(&mut self, dst: NodeId, src: NodeId) {
        let (src_ty, src_val) = {
            let src = self.nodes.get(src);
            (src.ty(), *src.val())
        };
        let dst_ty = self.nodes.get(dst).ty();
        let dst_node = self.nodes.get_mut(dst);
        let ty = (src_ty & !NodeType::KEYMASK_) | (dst_ty & NodeType::KEYMASK_);
        dst_node.ty_mut().set(ty);
        *dst_node.val_mut() = src_val;
    }

    /// Port of `Tree::set_root_as_stream()` for parser stream promotion.
    pub(crate) fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        let root = NodeId::ROOT;
        let root_ty = self.nodes.get(root).ty();
        if root_ty.is_stream() {
            return Ok(self.nodes.get(root).raw_first_child());
        }
        let empty_root = !root_ty.has_any(NodeType::SEQ | NodeType::MAP | NodeType::VAL);
        for directive in &mut self.directives[..self.num_directives] {
            if directive.doc_id.is_some()
                && (directive.doc_id.index() >= self.nodes.len()
                    || self.nodes.get(directive.doc_id).raw_parent().is_none())
            {
                directive.doc_id = NodeId::NONE;
            }
        }
        let has_children = self.nodes.get(root).raw_first_child().is_some();
        let next_doc = self.append_child(root)?;
        if !has_children && !root_ty.is_container() {
            self.nodes.get_mut(root).ty_mut().add(NodeType::SEQ);
        }
        self.copy_props_wo_key(next_doc, root);
        self.nodes.get_mut(next_doc).ty_mut().add(NodeType::DOC);
        if !has_children && !root_ty.is_container() {
            self.nodes.get_mut(next_doc).ty_mut().rem(NodeType::SEQ);
        } else if has_children {
            let mut prev = NodeId::NONE;
            let mut child = self.nodes.get(root).raw_first_child();
            while child != next_doc {
                let next = self.nodes.get(child).raw_next_sibling();
                self.move_child(child, next_doc, prev);
                prev = child;
                child = next;
            }
        }
        self.nodes.get_mut(root).ty_mut().set(NodeType::STREAM);
        let unused = NodeId::new(self.nodes.len() as u32);
        for directive in &mut self.directives[..self.num_directives] {
            directive.doc_id = if directive.doc_id.is_some() {
                next_doc
            } else if empty_root {
                self.nodes.get(root).raw_first_child()
            } else if self.free_head.is_some() {
                self.free_head
            } else {
                unused
            };
        }
        Ok(next_doc)
    }

    /// Port of C++ `Tree::clear()`: drop all nodes but the root, keeping the
    /// allocation. The arena is *not* cleared (C++ `clear_arena` is separate).
    pub(crate) fn clear(&mut self) -> Result<(), CapacityError> {
        self.size = 0;
        self.free_head = NodeId::NONE;
        self.free_tail = NodeId::NONE;
        self.nodes.clear();
        self.num_directives = 0;
        self.claim_root()
    }

    fn add_directive(&mut self, handle: Span, prefix: Span, doc_id: NodeId) -> bool {
        if self.num_directives == self.directives.len() {
            return false;
        }
        self.directives[self.num_directives] = TagDirective {
            handle,
            prefix,
            doc_id,
        };
        self.num_directives += 1;
        true
    }

    fn directives(&self) -> &[TagDirective] {
        &self.directives[..self.num_directives]
    }

    /// The number of live nodes, including the root.
    pub(crate) fn size(&self) -> u32 {
        self.size
    }

    /// Bump-allocate `n` arena bytes and return their span.
    pub(crate) fn arena_alloc(&mut self, n: usize) -> Result<Span, CapacityError> {
        let start = self.arena.len();
        let end = start
            .checked_add(n)
            .ok_or_else(|| CapacityError::arena(usize::MAX))?;
        if end > u32::MAX as usize {
            // Spans address the arena with u32 offsets (plan §6.1).
            return Err(CapacityError::arena(end));
        }
        let range = self.arena.alloc(n)?;
        debug_assert_eq!(range.start, start);
        debug_assert_eq!(range.end, end);
        let start = u32::try_from(range.start).map_err(|_| CapacityError::arena(end))?;
        let len = u32::try_from(range.len()).map_err(|_| CapacityError::arena(end))?;
        Ok(Span::arena(start, len))
    }

    /// Copy `bytes` into the arena and return their span (C++
    /// `serialize_to_arena` feeding `Tree::set_val`/`set_key`/...).
    pub(crate) fn arena_copy(&mut self, bytes: &[u8]) -> Result<Span, CapacityError> {
        let start = self.arena.len();
        let end = start
            .checked_add(bytes.len())
            .ok_or_else(|| CapacityError::arena(usize::MAX))?;
        if end > u32::MAX as usize {
            return Err(CapacityError::arena(end));
        }
        let range = self.arena.copy(bytes)?;
        debug_assert_eq!(range.start, start);
        debug_assert_eq!(range.end, end);
        let start = u32::try_from(range.start).map_err(|_| CapacityError::arena(end))?;
        let len = u32::try_from(range.len()).map_err(|_| CapacityError::arena(end))?;
        Ok(Span::arena(start, len))
    }

    /// Resolve a span against an optional source buffer and this arena.
    fn resolve_with<'a>(&'a self, span: Span, source: Option<&'a [u8]>) -> Option<&'a [u8]> {
        match span.origin() {
            Origin::Source => span.resolve(source?, self.arena.as_slice()),
            Origin::Arena => span.resolve(&[], self.arena.as_slice()),
        }
    }

    /// C++ `csubstr::triml(c)`: the count of leading `c` bytes.
    fn triml_count(bytes: &[u8], c: u8) -> usize {
        let mut n = 0;
        while n < bytes.len() && bytes[n] == c {
            n += 1;
        }
        n
    }

    /// C++ `Tree::set_key` (tree.hpp:713): copy `key` into the arena, set it
    /// as the key scalar, and add `KEY`. The C++ debug asserts (the parent
    /// must be a map) are dropped, matching release C++.
    pub(crate) fn set_key(&mut self, id: NodeId, key: &[u8]) -> Result<(), CapacityError> {
        let span = self.arena_copy(key)?;
        let node = self.nodes.get_mut(id);
        node.key_mut().set(Some(span));
        node.ty_mut().add(NodeType::KEY);
        Ok(())
    }

    /// C++ `Tree::set_val` (tree.hpp:696): copy `val` into the arena, set it
    /// as the val scalar, and add `VAL`.
    pub(crate) fn set_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        let span = self.arena_copy(val)?;
        let node = self.nodes.get_mut(id);
        node.val_mut().set(Some(span));
        node.ty_mut().add(NodeType::VAL);
        Ok(())
    }

    /// C++ `Tree::set_key_tag` (tree.hpp:750).
    pub(crate) fn set_key_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        let span = self.arena_copy(tag)?;
        let node = self.nodes.get_mut(id);
        node.key_mut().set_tag(Some(span));
        node.ty_mut().add(NodeType::KEYTAG);
        Ok(())
    }

    /// C++ `Tree::set_val_tag` (tree.hpp:751).
    pub(crate) fn set_val_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        let span = self.arena_copy(tag)?;
        let node = self.nodes.get_mut(id);
        node.val_mut().set_tag(Some(span));
        node.ty_mut().add(NodeType::VALTAG);
        Ok(())
    }

    /// C++ `Tree::set_key_anchor` (tree.hpp:753): the arena keeps the full
    /// `anchor` (including `&`); the anchor view is `anchor.triml('&')`.
    pub(crate) fn set_key_anchor(
        &mut self,
        id: NodeId,
        anchor: &[u8],
    ) -> Result<(), CapacityError> {
        let span = self.arena_copy(anchor)?;
        let n = Self::triml_count(anchor, b'&');
        let view = Span::arena(span.start() + n as u32, span.len() - n as u32);
        let node = self.nodes.get_mut(id);
        node.key_mut().set_anchor(Some(view));
        node.ty_mut().add(NodeType::KEYANCH);
        Ok(())
    }

    /// C++ `Tree::set_val_anchor` (tree.hpp:754).
    pub(crate) fn set_val_anchor(
        &mut self,
        id: NodeId,
        anchor: &[u8],
    ) -> Result<(), CapacityError> {
        let span = self.arena_copy(anchor)?;
        let n = Self::triml_count(anchor, b'&');
        let view = Span::arena(span.start() + n as u32, span.len() - n as u32);
        let node = self.nodes.get_mut(id);
        node.val_mut().set_anchor(Some(view));
        node.ty_mut().add(NodeType::VALANCH);
        Ok(())
    }

    /// C++ `Tree::set_key_ref` (tree.hpp:755 +
    /// `NodeScalar::set_ref_maybe_replacing_scalar`): the arena keeps the full
    /// `r` (leading `*` included); the anchor view is `r` without the `*`. The
    /// scalar becomes `r` unless the node already has a key whose bytes end
    /// with the anchor name. Adds `KEY|KEYREF`.
    pub(crate) fn set_key_ref(
        &mut self,
        id: NodeId,
        r: &[u8],
        source: Option<&[u8]>,
    ) -> Result<(), CapacityError> {
        let star = usize::from(r.first() == Some(&b'*'));
        let trimmed = &r[star..];
        let replace = {
            let node = self.nodes.get(id);
            let scalar = match node.key().get() {
                Some(span) => self.resolve_with(span, source).unwrap_or(&[]),
                None => &[],
            };
            !node.ty().has_key() || !scalar.ends_with(trimmed)
        };
        let span = self.arena_copy(r)?;
        let anchor = Span::arena(span.start() + star as u32, span.len() - star as u32);
        let node = self.nodes.get_mut(id);
        node.key_mut().set_anchor(Some(anchor));
        if replace {
            node.key_mut().set(Some(span));
        }
        node.ty_mut().add(NodeType::KEY | NodeType::KEYREF);
        Ok(())
    }

    /// C++ `Tree::set_val_ref` (tree.hpp:756).
    pub(crate) fn set_val_ref(
        &mut self,
        id: NodeId,
        r: &[u8],
        source: Option<&[u8]>,
    ) -> Result<(), CapacityError> {
        let star = usize::from(r.first() == Some(&b'*'));
        let trimmed = &r[star..];
        let replace = {
            let node = self.nodes.get(id);
            let scalar = match node.val().get() {
                Some(span) => self.resolve_with(span, source).unwrap_or(&[]),
                None => &[],
            };
            !node.ty().has_val() || !scalar.ends_with(trimmed)
        };
        let span = self.arena_copy(r)?;
        let anchor = Span::arena(span.start() + star as u32, span.len() - star as u32);
        let node = self.nodes.get_mut(id);
        node.val_mut().set_anchor(Some(anchor));
        if replace {
            node.val_mut().set(Some(span));
        }
        node.ty_mut().add(NodeType::VAL | NodeType::VALREF);
        Ok(())
    }

    /// C++ `Tree::rem_key_anchor` (tree.hpp:758).
    pub(crate) fn rem_key_anchor(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.key_mut().set_anchor(None);
        node.ty_mut().rem(NodeType::KEYANCH);
    }

    /// C++ `Tree::rem_val_anchor` (tree.hpp:759).
    pub(crate) fn rem_val_anchor(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.val_mut().set_anchor(None);
        node.ty_mut().rem(NodeType::VALANCH);
    }

    /// C++ `Tree::rem_key_ref` (tree.hpp:760): clears the anchor view and
    /// the `KEYREF` bit; the scalar is kept.
    pub(crate) fn rem_key_ref(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.key_mut().set_anchor(None);
        node.ty_mut().rem(NodeType::KEYREF);
    }

    /// C++ `Tree::rem_val_ref` (tree.hpp:761).
    pub(crate) fn rem_val_ref(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.val_mut().set_anchor(None);
        node.ty_mut().rem(NodeType::VALREF);
    }

    pub(crate) fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut parent = self.nodes.get(node).parent();
        while let Some(id) = parent {
            if id == ancestor {
                return true;
            }
            parent = self.nodes.get(id).parent();
        }
        false
    }

    pub(crate) fn clear_node_anchors(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        if node.ty().has_key_anchor() {
            node.key_mut().set_anchor(None);
            node.ty_mut().rem(NodeType::KEYANCH);
        }
        if node.ty().has_val_anchor() {
            node.val_mut().set_anchor(None);
            node.ty_mut().rem(NodeType::VALANCH);
        }
    }

    /// C++ `Tree::change_type` (tree.cpp:911): clear the type and style bits
    /// and OR in `next`, removing all children. Returns `false` without
    /// touching the node when the map/seq/val kind is unchanged.
    pub(crate) fn change_type(&mut self, id: NodeId, next: NodeType) -> bool {
        let curr = self.nodes.get(id).ty();
        if (next.is_map() && curr.is_map())
            || (next.is_seq() && curr.is_seq())
            || (next.is_val() && curr.is_val())
        {
            return false;
        }
        let clear = NodeType::from_bits(
            NodeType::MAP.bits()
                | NodeType::SEQ.bits()
                | NodeType::VAL.bits()
                | NodeType::CONTAINER_STYLE.bits()
                | NodeType::KEY_STYLE.bits()
                | NodeType::VAL_STYLE.bits(),
        );
        let node = self.nodes.get_mut(id);
        node.ty_mut().rem(clear);
        node.ty_mut().add(next);
        self.remove_children(id);
        true
    }

    /// C++ `Tree::_add_flags` (tree.hpp:1588): OR `flags` into the type bits.
    pub(crate) fn add_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.nodes.get_mut(id).ty_mut().add(flags);
    }

    /// C++ `Tree::_rem_flags` (tree.hpp:1589): remove `flags` from the type
    /// bits.
    pub(crate) fn rem_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.nodes.get_mut(id).ty_mut().rem(flags);
    }

    /// Replace the container style bits (C++ `NodeType::set_container_style`).
    pub(crate) fn set_container_style(&mut self, id: NodeId, style: NodeType) {
        self.nodes.get_mut(id).ty_mut().set_container_style(style);
    }

    /// Replace the key scalar style bits (C++ `NodeType::set_key_style`).
    pub(crate) fn set_key_style(&mut self, id: NodeId, style: NodeType) {
        self.nodes.get_mut(id).ty_mut().set_key_style(style);
    }

    /// Replace the val scalar style bits (C++ `NodeType::set_val_style`).
    pub(crate) fn set_val_style(&mut self, id: NodeId, style: NodeType) {
        self.nodes.get_mut(id).ty_mut().set_val_style(style);
    }

    /// C++ `Tree::to_map` (tree.cpp:1314): assign `MAP` and clear the key and
    /// val scalars. Children are not removed (C++ asserts the node is
    /// childless in debug builds).
    pub(crate) fn make_map(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.ty_mut().set(NodeType::MAP);
        node.key_mut().clear();
        node.val_mut().clear();
    }

    /// C++ `Tree::to_seq` (tree.cpp:1333).
    pub(crate) fn make_seq(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(id);
        node.ty_mut().set(NodeType::SEQ);
        node.key_mut().clear();
        node.val_mut().clear();
    }

    /// C++ `Tree::to_val` (tree.cpp:1292): assign `VAL`, clear the key, and
    /// copy `val` into the arena as the val scalar.
    pub(crate) fn make_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        let span = self.arena_copy(val)?;
        let node = self.nodes.get_mut(id);
        node.ty_mut().set(NodeType::VAL);
        node.key_mut().clear();
        node.val_mut().clear();
        node.val_mut().set(Some(span));
        Ok(())
    }

    /// C++ `Tree::to_keyval` (tree.cpp:1303): assign `KEYVAL` and copy `key`
    /// then `val` into the arena.
    pub(crate) fn make_keyval(
        &mut self,
        id: NodeId,
        key: &[u8],
        val: &[u8],
    ) -> Result<(), CapacityError> {
        let key_span = self.arena_copy(key)?;
        let val_span = self.arena_copy(val)?;
        let node = self.nodes.get_mut(id);
        node.ty_mut().set(NodeType::KEYVAL);
        node.key_mut().clear();
        node.key_mut().set(Some(key_span));
        node.val_mut().clear();
        node.val_mut().set(Some(val_span));
        Ok(())
    }
}

/// A growable tree owning its node array and arena.
///
/// Methods accepting a [`NodeId`] expect a live id minted by this tree.
#[cfg(feature = "alloc")]
pub struct Tree {
    core: TreeCore<VecNodes, VecBytes>,
    source: Option<Vec<u8>>,
    locations: Option<Vec<u32>>,
}

/// Iterator over the children of a node, in document order.
#[cfg(feature = "alloc")]
pub struct Children<'a> {
    tree: &'a Tree,
    next: Option<NodeId>,
}

#[cfg(feature = "alloc")]
impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.tree.node(id).next_sibling();
        Some(id)
    }
}

#[cfg(feature = "alloc")]
fn scalar_is_null(s: &[u8]) -> bool {
    matches!(s, b"~" | b"null" | b"Null" | b"NULL")
}

#[cfg(feature = "alloc")]
impl Tree {
    /// A tree with the default initial node capacity.
    pub fn new() -> Result<Self, CapacityError> {
        Self::with_capacity(16)
    }

    /// A tree with room for at least `nodes` slots before growing.
    pub fn with_capacity(nodes: usize) -> Result<Self, CapacityError> {
        Ok(Tree {
            core: TreeCore::new(VecNodes::with_capacity(nodes)?, VecBytes::new())?,
            source: None,
            locations: None,
        })
    }

    /// The root node id (always 0).
    pub fn root(&self) -> NodeId {
        NodeId::ROOT
    }

    /// Retained `%TAG` directives in parse order.
    pub fn tag_directives(&self) -> &[TagDirective] {
        self.core.directives()
    }

    /// The number of retained `%TAG` directives.
    pub fn num_tag_directives(&self) -> usize {
        self.core.directives().len()
    }

    pub(crate) fn add_directive(&mut self, handle: Span, prefix: Span, doc_id: NodeId) -> bool {
        self.core.add_directive(handle, prefix, doc_id)
    }

    /// The number of live nodes, including the root.
    pub fn size(&self) -> u32 {
        self.core.size()
    }

    /// The number of live nodes, including the root (alias of
    /// [`Tree::size`]).
    pub fn len(&self) -> usize {
        self.size() as usize
    }

    /// Whether the tree has no live nodes. Always `false`: the root always
    /// exists.
    pub fn is_empty(&self) -> bool {
        self.size() == 0
    }

    /// Node slots available without growing.
    pub fn node_capacity(&self) -> usize {
        self.core.nodes.capacity()
    }

    /// Read a node.
    pub fn node(&self, id: NodeId) -> &Node {
        self.core.nodes.get(id)
    }

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.core.nodes.get_mut(id)
    }

    /// Whether the key scalar is set.
    pub fn has_key(&self, id: NodeId) -> bool {
        self.node(id).ty().has_key()
    }

    /// Whether the val scalar is set.
    pub fn has_val(&self, id: NodeId) -> bool {
        self.node(id).ty().has_val()
    }

    /// Whether the node is a map.
    pub fn is_map(&self, id: NodeId) -> bool {
        self.node(id).ty().is_map()
    }

    /// Whether the node is a seq.
    pub fn is_seq(&self, id: NodeId) -> bool {
        self.node(id).ty().is_seq()
    }

    /// Whether the node is a map or seq.
    pub fn is_container(&self, id: NodeId) -> bool {
        self.node(id).ty().is_container()
    }

    /// Whether the node is a stream.
    pub fn is_stream(&self, id: NodeId) -> bool {
        self.node(id).ty().is_stream()
    }

    /// Whether the node is a document.
    pub fn is_doc(&self, id: NodeId) -> bool {
        self.node(id).ty().is_doc()
    }

    /// Whether this is a value without a key.
    pub fn is_val(&self, id: NodeId) -> bool {
        self.node(id).ty().is_val()
    }

    /// Whether this node has both a key and a value.
    pub fn is_keyval(&self, id: NodeId) -> bool {
        self.node(id).ty().is_keyval()
    }

    /// Whether the key has a tag.
    pub fn has_key_tag(&self, id: NodeId) -> bool {
        self.node(id).ty().has_key_tag()
    }

    /// Whether the value has a tag.
    pub fn has_val_tag(&self, id: NodeId) -> bool {
        self.node(id).ty().has_val_tag()
    }

    /// Whether the key has an anchor.
    pub fn has_key_anchor(&self, id: NodeId) -> bool {
        self.node(id).ty().has_key_anchor()
    }

    /// Whether the value has an anchor.
    pub fn has_val_anchor(&self, id: NodeId) -> bool {
        self.node(id).ty().has_val_anchor()
    }

    /// Whether either side has an anchor.
    pub fn has_anchor(&self, id: NodeId) -> bool {
        self.node(id).ty().has_anchor()
    }

    /// Whether either side is an alias reference.
    pub fn is_ref(&self, id: NodeId) -> bool {
        self.node(id).ty().is_ref()
    }

    /// Whether the key is an alias reference.
    pub fn is_key_ref(&self, id: NodeId) -> bool {
        self.node(id).ty().is_key_ref()
    }

    /// Whether the value is an alias reference.
    pub fn is_val_ref(&self, id: NodeId) -> bool {
        self.node(id).ty().is_val_ref()
    }

    /// Whether the key scalar was left unfiltered.
    pub fn is_key_unfiltered(&self, id: NodeId) -> bool {
        self.node(id).ty().is_key_unfiltered()
    }

    /// Whether the value scalar was left unfiltered.
    pub fn is_val_unfiltered(&self, id: NodeId) -> bool {
        self.node(id).ty().is_val_unfiltered()
    }

    /// The key bytes.
    ///
    /// `None` when the key scalar is not set (the `KEY` bit is clear). A set
    /// but empty or null-view key resolves to an empty slice.
    pub fn key(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_key() {
            return None;
        }
        Some(match node.key().get() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The val bytes, with the same empty/null convention as [`Tree::key`].
    pub fn val(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_val() {
            return None;
        }
        Some(match node.val().get() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The key tag bytes.
    pub fn key_tag(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_key_tag() {
            return None;
        }
        Some(match node.key().tag() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The val tag bytes.
    pub fn val_tag(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_val_tag() {
            return None;
        }
        Some(match node.val().tag() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The key anchor bytes.
    pub fn key_anchor(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_key_anchor() {
            return None;
        }
        Some(match node.key().anchor() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The val anchor bytes.
    pub fn val_anchor(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().has_val_anchor() {
            return None;
        }
        Some(match node.val().anchor() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The key alias name.
    pub fn key_ref(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().is_key_ref() {
            return None;
        }
        Some(match node.key().anchor() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// The value alias name.
    pub fn val_ref(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id);
        if !node.ty().is_val_ref() {
            return None;
        }
        Some(match node.val().anchor() {
            Some(span) => self.resolve(span).unwrap_or(&[]),
            None => &[],
        })
    }

    /// YAML-sense null test for a key: unquoted null views, empty null nodes,
    /// `~`, `null`, `Null` and `NULL`.
    ///
    /// The node must have a key; this is checked by a debug assertion.
    pub fn key_is_null(&self, id: NodeId) -> bool {
        let node = self.node(id);
        debug_assert!(node.ty().has_key(), "key_is_null requires a key");
        !node.ty().is_key_quoted()
            && (node.ty().key_is_null()
                || node
                    .key()
                    .get()
                    .is_none_or(|span| self.resolve(span).is_none_or(scalar_is_null)))
    }

    /// YAML-sense null test for a value, with the same rules as
    /// [`Tree::key_is_null`].
    ///
    /// The node must have a value; this is checked by a debug assertion.
    pub fn val_is_null(&self, id: NodeId) -> bool {
        let node = self.node(id);
        debug_assert!(node.ty().has_val(), "val_is_null requires a value");
        !node.ty().is_val_quoted()
            && (node.ty().val_is_null()
                || node
                    .val()
                    .get()
                    .is_none_or(|span| self.resolve(span).is_none_or(scalar_is_null)))
    }

    /// Deserialize the key scalar. Present empty and null-view keys are
    /// converted as empty bytes; a missing `KEY` bit is a distinct error.
    pub fn read_key<T: FromScalar>(&self, id: NodeId) -> Result<T, ReadError> {
        if !self.has_key(id) {
            return Err(ReadError::MissingKey { node: id });
        }
        T::from_scalar(self.key(id).unwrap_or(&[]))
            .map_err(|source| ReadError::InvalidScalar { node: id, source })
    }

    /// Deserialize the value scalar.
    pub fn read_val<T: FromScalar>(&self, id: NodeId) -> Result<T, ReadError> {
        if !self.has_val(id) {
            return Err(ReadError::MissingValue { node: id });
        }
        T::from_scalar(self.val(id).unwrap_or(&[]))
            .map_err(|source| ReadError::InvalidScalar { node: id, source })
    }

    /// The number of children.
    pub fn num_children(&self, id: NodeId) -> u32 {
        self.children(id).count() as u32
    }

    /// The `index`-th child, or `None` when out of range.
    pub fn child(&self, id: NodeId, index: u32) -> Option<NodeId> {
        self.children(id).nth(index as usize)
    }

    /// The first child whose key equals `key`, or `None`.
    /// Duplicate keys are allowed; the first match in document order wins.
    pub fn find_child(&self, id: NodeId, key: &[u8]) -> Option<NodeId> {
        self.children(id).find(|&c| self.key(c) == Some(key))
    }

    /// Iterate over the children in document order.
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            tree: self,
            next: self.node(id).first_child(),
        }
    }

    pub(crate) fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        self.core.set_root_as_stream()
    }

    /// Insert a child after `after`, or as the first child when it is `None`.
    pub fn insert_child(
        &mut self,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        self.core.insert_child(parent, NodeId::from_option(after))
    }

    /// Append a child as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        self.core.append_child(parent)
    }

    /// Remove a node and its complete subtree. The root cannot be removed.
    pub fn remove(&mut self, id: NodeId) {
        self.core.remove(id)
    }

    /// Remove all descendants while keeping `id` itself.
    pub fn remove_children(&mut self, id: NodeId) {
        self.core.remove_children(id)
    }

    /// Set the key scalar, copying `key` into the tree arena (C++ `set_key`).
    ///
    /// Adds the `KEY` bit; a previous key tag or anchor is kept. The bytes are
    /// copied, so the node never borrows from `key`. Fails with
    /// [`CapacityError`] when the arena cannot grow. Extra type flags can be
    /// OR'd in afterwards with [`Tree::set_type_flags`] (C++
    /// Set the key scalar, copying `key` into the tree arena.
    ///
    /// Adds the `KEY` bit; a previous key tag or anchor is kept. The bytes are
    /// copied, so the node never borrows from `key`. Fails with
    /// [`CapacityError`] when the arena cannot grow.
    pub fn set_key(&mut self, id: NodeId, key: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key(id, key)
    }

    /// Set the val scalar, copying `val` into the tree arena.
    ///
    /// Adds the `VAL` bit; a previous val tag or anchor is kept. The bytes are
    /// copied, so the node never borrows from `val`. Fails with
    /// [`CapacityError`] when the arena cannot grow.
    pub fn set_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val(id, val)
    }

    /// Set the key tag, copying `tag` into the tree arena.
    /// Adds the `KEYTAG` bit. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_key_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key_tag(id, tag)
    }

    /// Set the val tag, copying `tag` into the tree arena.
    /// Adds the `VALTAG` bit. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_val_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val_tag(id, tag)
    }

    /// Set the key anchor, copying `anchor` into the tree arena.
    /// Adds the `KEYANCH` bit. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_key_anchor(&mut self, id: NodeId, anchor: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key_anchor(id, anchor)
    }

    /// Set the val anchor, copying `anchor` into the tree arena.
    /// Adds the `VALANCH` bit. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_val_anchor(&mut self, id: NodeId, anchor: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val_anchor(id, anchor)
    }

    /// Set the key to a `*ref`, copying `r` into the tree arena.
    /// Adds `KEY|KEYREF`. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_key_ref(&mut self, id: NodeId, r: &[u8]) -> Result<(), CapacityError> {
        let source = self.source.as_deref();
        self.core.set_key_ref(id, r, source)
    }

    /// Set the val to a `*ref`, copying `r` into the tree arena.
    /// Adds `VAL|VALREF`. Fails with [`CapacityError`] when the arena
    /// cannot grow.
    pub fn set_val_ref(&mut self, id: NodeId, r: &[u8]) -> Result<(), CapacityError> {
        let source = self.source.as_deref();
        self.core.set_val_ref(id, r, source)
    }

    /// Clear the key anchor view and the `KEYANCH` bit.
    pub fn rem_key_anchor(&mut self, id: NodeId) {
        self.core.rem_key_anchor(id)
    }

    /// Clear the val anchor view and the `VALANCH` bit.
    pub fn rem_val_anchor(&mut self, id: NodeId) {
        self.core.rem_val_anchor(id)
    }

    /// Clear the key anchor view and the `KEYREF` bit; the key scalar is kept.
    pub fn rem_key_ref(&mut self, id: NodeId) {
        self.core.rem_key_ref(id)
    }

    /// Clear the val anchor view and the `VALREF` bit; the val scalar is kept.
    pub fn rem_val_ref(&mut self, id: NodeId) {
        self.core.rem_val_ref(id)
    }

    /// Change the node type to `next`, clearing the map/seq/val bit and all
    /// style bits first and removing all children. Style bits can be requested
    /// by OR'ing them into `next` (e.g. `NodeType::SEQ | NodeType::FLOW_SL`).
    /// Returns `false` without touching the node when the map/seq/val kind is
    /// unchanged.
    pub fn change_type(&mut self, id: NodeId, next: NodeType) -> bool {
        self.core.change_type(id, next)
    }

    /// OR `flags` into the node's type bits, e.g.
    /// `set_type_flags(id, NodeType::VAL_DQUO)` to double-quote the val.
    pub fn set_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.core.add_type_flags(id, flags)
    }

    /// Remove `flags` from the node's type bits.
    pub fn rem_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.core.rem_type_flags(id, flags)
    }

    /// Replace the container style bits with `style` (e.g. `FLOW_SL`,
    /// `BLOCK`), masked to the container style.
    pub fn set_container_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_container_style(id, style)
    }

    /// Replace the key scalar style bits with `style` (e.g. `KEY_DQUO`),
    /// masked to the key style.
    pub fn set_key_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_key_style(id, style)
    }

    /// Replace the val scalar style bits with `style` (e.g. `VAL_SQUO`),
    /// masked to the val style.
    pub fn set_val_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_val_style(id, style)
    }

    /// Turn the node into a map: assign `MAP`, clearing the key and val
    /// scalars. Style bits can be OR'd in afterwards with
    /// [`Tree::set_type_flags`].
    ///
    #[allow(clippy::wrong_self_convention)]
    pub fn to_map(&mut self, id: NodeId) {
        self.core.make_map(id)
    }

    /// Turn the node into a seq: assign `SEQ`, clearing the key and val
    /// scalars.
    ///
    #[allow(clippy::wrong_self_convention)]
    pub fn to_seq(&mut self, id: NodeId) {
        self.core.make_seq(id)
    }

    /// Turn the node into a val: assign `VAL`, clear the key, and copy `val`
    /// into the arena as the val scalar. Fails with [`CapacityError`] when
    /// the arena cannot grow.
    ///
    #[allow(clippy::wrong_self_convention)]
    pub fn to_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        self.core.make_val(id, val)
    }

    /// Turn the node into a keyval: assign `KEYVAL` and copy `key` then `val`
    /// into the arena. Fails with [`CapacityError`] when the arena cannot
    /// grow.
    ///
    #[allow(clippy::wrong_self_convention)]
    pub fn to_keyval(&mut self, id: NodeId, key: &[u8], val: &[u8]) -> Result<(), CapacityError> {
        self.core.make_keyval(id, key, val)
    }

    /// Move a node after one of its siblings, or to the front when `after` is
    /// `None`. The node's complete subtree moves with it.
    pub fn move_after(&mut self, id: NodeId, after: Option<NodeId>) {
        self.core.move_after(id, NodeId::from_option(after))
    }

    /// Move a subtree beneath `parent`, after one of its children.
    pub fn move_to(&mut self, id: NodeId, parent: NodeId, after: Option<NodeId>) {
        self.core.move_to(id, parent, NodeId::from_option(after))
    }

    /// Recursively duplicate a subtree, reusing scalar spans in this tree.
    pub fn duplicate(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        self.core.duplicate(id, parent, NodeId::from_option(after))
    }

    pub(crate) fn duplicate_using<S: Buf<DuplicateFrame>>(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.core
            .duplicate_with(id, parent, NodeId::from_option(after), stack)
    }

    pub(crate) fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError> {
        self.core.duplicate_contents_with(src, dst, stack)
    }

    pub(crate) fn duplicate_children_using<S: Buf<DuplicateFrame>>(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.core
            .duplicate_children_with(id, parent, NodeId::from_option(after), stack)
    }

    pub(crate) fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool {
        self.core.is_ancestor(node, ancestor)
    }

    pub(crate) fn clear_node_anchors(&mut self, id: NodeId) {
        self.core.clear_node_anchors(id);
    }

    /// Copy one possibly-unset scalar view into this tree's arena.
    fn copy_span_from(
        &mut self,
        src: &Tree,
        span: Option<Span>,
    ) -> Result<Option<Span>, CapacityError> {
        let Some(span) = span else {
            return Ok(None);
        };
        // Invariant: spans stored in a tree resolve against that tree's own
        // source or arena. Public mutation cannot manufacture invalid spans.
        let bytes = src.resolve(span).unwrap_or(&[]);
        let copy = self.core.arena_alloc(bytes.len())?;
        let start = copy.start() as usize;
        self.core.arena.as_mut_slice()[start..start + bytes.len()].copy_from_slice(bytes);
        Ok(Some(copy))
    }

    fn copy_scalar_from(&mut self, src: &Tree, scalar: Scalar) -> Result<Scalar, CapacityError> {
        let tag = self.copy_span_from(src, scalar.tag())?;
        let value = self.copy_span_from(src, scalar.get())?;
        let anchor = self.copy_span_from(src, scalar.anchor())?;
        let mut copy = Scalar::default();
        copy.set_tag(tag);
        copy.set(value);
        copy.set_anchor(anchor);
        Ok(copy)
    }

    fn copy_props_from(
        &mut self,
        dst: NodeId,
        src: &Tree,
        id: NodeId,
    ) -> Result<(), CapacityError> {
        self.copy_props_masked_from(dst, src, id, !NodeType::NOTYPE)
    }

    fn copy_props_masked_from(
        &mut self,
        dst: NodeId,
        src: &Tree,
        id: NodeId,
        mask: NodeType,
    ) -> Result<(), CapacityError> {
        let source = src.node(id);
        let src_ty = source.ty();
        let dst_ty = self.node(dst).ty();
        let key = self.copy_scalar_from(src, *source.key())?;
        let val = self.copy_scalar_from(src, *source.val())?;
        let dest = self.node_mut(dst);
        dest.ty_mut().set((src_ty & mask) | (dst_ty & !mask));
        *dest.key_mut() = key;
        *dest.val_mut() = val;
        Ok(())
    }

    /// Copy value properties without key properties, with C++'s merge mask.
    fn copy_val_masked_from(
        &mut self,
        dst: NodeId,
        src: &Tree,
        id: NodeId,
        mask: NodeType,
    ) -> Result<(), CapacityError> {
        let source = src.node(id);
        let src_ty = source.ty();
        let dst_ty = self.node(dst).ty();
        let val = self.copy_scalar_from(src, *source.val())?;
        let source_mask = !NodeType::KEYMASK_ | mask;
        let dest_mask = NodeType::KEYMASK_ | !mask;
        let dest = self.node_mut(dst);
        dest.ty_mut()
            .set((src_ty & source_mask) | (dst_ty & dest_mask));
        *dest.val_mut() = val;
        Ok(())
    }

    /// Recursively duplicate a subtree from another tree. All scalar, tag and
    /// anchor bytes are copied into this tree's arena, making the result
    /// independent of `src`. (C++ copies its non-owning `csubstr` views
    /// shallowly; the owning Rust representation cannot do that safely.)
    pub fn duplicate_from(
        &mut self,
        src: &Tree,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        debug_assert!(id != NodeId::ROOT && parent.is_some());
        let after = NodeId::from_option(after);
        debug_assert!(after.is_none() || self.node(after).raw_parent() == parent);
        let copy = self.core.claim()?;
        self.copy_props_from(copy, src, id)?;
        self.core.set_hierarchy(copy, parent, after);
        self.duplicate_children_from(src, id, copy, None)?;
        Ok(copy)
    }

    /// Duplicate all children of `id` beneath `parent`, returning the last
    /// new child, or `after` when there are no children.
    pub fn duplicate_children(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        self.core
            .duplicate_children(id, parent, NodeId::from_option(after))
    }

    /// Duplicate all children from another tree, deep-copying their scalar
    /// bytes into this tree's arena. Returns `after` when `id` has no children.
    pub fn duplicate_children_from(
        &mut self,
        src: &Tree,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        let mut prev = NodeId::from_option(after);
        debug_assert!(prev.is_none() || self.node(prev).raw_parent() == parent);
        let mut child = src.node(id).raw_first_child();
        while child.is_some() {
            prev = self.duplicate_from(src, child, parent, prev.into_option())?;
            child = src.node(child).raw_next_sibling();
        }
        Ok(prev)
    }

    /// Move a subtree from another tree by deep-copying it and then removing
    /// the source branch (C++ cross-tree `move`).
    pub fn move_from(
        &mut self,
        src: &mut Tree,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
    ) -> Result<NodeId, CapacityError> {
        let copy = self.duplicate_from(src, id, parent, after)?;
        src.remove(id);
        Ok(copy)
    }

    /// Recursively merge the source root into this tree's root. Maps merge by
    /// key, sequences append, and scalar values override. All copied scalar
    /// bytes are owned by this tree's arena (C++ `merge_with`).
    pub fn merge_with(&mut self, src: &Tree) -> Result<(), CapacityError> {
        self.merge_node(src, src.root(), self.root())
    }

    /// Merge an arbitrary source node into an arbitrary destination node.
    pub fn merge_node(
        &mut self,
        src: &Tree,
        src_id: NodeId,
        dst_id: NodeId,
    ) -> Result<(), CapacityError> {
        let src_ty = src.node(src_id).ty();
        let dst_ty = self.node(dst_id).ty();
        if src_ty.has_val() {
            let mut mask = !NodeType::STYLE;
            if !dst_ty.has_val() {
                if self.node(dst_id).raw_first_child().is_some() {
                    self.remove_children(dst_id);
                }
                mask |= NodeType::VAL_STYLE;
            }
            if src_ty.is_keyval() {
                self.copy_props_masked_from(dst_id, src, src_id, mask)?;
            } else {
                debug_assert!(src_ty.is_val());
                self.copy_val_masked_from(dst_id, src, src_id, mask)?;
            }
        } else if src_ty.is_seq() {
            if !dst_ty.is_seq() {
                self.prepare_merge_container(src, src_id, dst_id)?;
            }
            let mut child = src.node(src_id).raw_first_child();
            while child.is_some() {
                let dest = self.append_child(dst_id)?;
                self.merge_new_child(src, child, dest, false)?;
                child = src.node(child).raw_next_sibling();
            }
        } else {
            debug_assert!(src_ty.is_map(), "merge source must be a val, seq or map");
            if !dst_ty.is_map() {
                self.prepare_merge_container(src, src_id, dst_id)?;
            }
            let mut child = src.node(src_id).raw_first_child();
            while child.is_some() {
                let key = src.key(child).unwrap_or(&[]);
                if let Some(dest) = self.find_child(dst_id, key) {
                    self.merge_node(src, child, dest)?;
                } else {
                    let dest = self.append_child(dst_id)?;
                    self.merge_new_child(src, child, dest, true)?;
                }
                child = src.node(child).raw_next_sibling();
            }
        }
        Ok(())
    }

    /// Convert a destination to the source container kind. C++ clears only
    /// the type and uses set_key(), so existing tag/anchor views remain as-is.
    fn prepare_merge_container(
        &mut self,
        src: &Tree,
        src_id: NodeId,
        dst_id: NodeId,
    ) -> Result<(), CapacityError> {
        if self.node(dst_id).raw_first_child().is_some() {
            self.remove_children(dst_id);
        }
        let source = src.node(src_id);
        if source.ty().has_key() {
            let key = self.copy_span_from(src, source.key().get())?;
            self.node_mut(dst_id).key_mut().set(key);
        }
        self.node_mut(dst_id).ty_mut().set(source.ty());
        Ok(())
    }

    /// Initialize an appended child and merge its descendants. The scalar
    /// fast path is equivalent to C++'s initial copy followed by merge, but
    /// avoids copying every scalar into the arena twice.
    fn merge_new_child(
        &mut self,
        src: &Tree,
        src_id: NodeId,
        dst_id: NodeId,
        with_key: bool,
    ) -> Result<(), CapacityError> {
        let src_ty = src.node(src_id).ty();
        if src_ty.has_val() {
            if with_key || src_ty.is_keyval() {
                self.copy_props_from(dst_id, src, src_id)?;
            } else {
                self.copy_val_masked_from(dst_id, src, src_id, !NodeType::NOTYPE)?;
            }
            return Ok(());
        }
        if with_key {
            self.copy_props_from(dst_id, src, src_id)?;
        } else {
            self.copy_val_masked_from(dst_id, src, src_id, !NodeType::NOTYPE)?;
        }
        self.merge_node(src, src_id, dst_id)
    }

    /// Compact live nodes into depth-first id order without moving scalar
    /// bytes. All existing non-root ids are invalidated (C++ `reorder`).
    pub fn reorder(&mut self) {
        self.core.reorder()
    }

    /// Release a childless node back to the free list. Its id is reused by
    /// the next claim, matching C++.
    pub fn release(&mut self, id: NodeId) {
        self.core.release(id)
    }

    /// Drop all nodes but the root, keeping the allocation (C++ `clear`).
    pub fn clear(&mut self) -> Result<(), CapacityError> {
        self.core.clear()
    }

    /// Ensure room for at least `cap` node slots (C++ `reserve`).
    pub fn reserve(&mut self, cap: usize) -> Result<(), CapacityError> {
        self.core.nodes.reserve(cap)
    }

    /// The used arena bytes.
    pub fn arena(&self) -> &[u8] {
        self.core.arena.as_slice()
    }

    /// The used arena bytes (alias of [`Tree::arena`]`::len()`).
    pub fn arena_len(&self) -> usize {
        self.arena().len()
    }

    /// The used arena bytes, mutable (for writing filtered scalars).
    pub fn arena_mut(&mut self) -> &mut [u8] {
        self.core.arena.as_mut_slice()
    }

    /// Arena capacity in bytes.
    pub fn arena_capacity(&self) -> usize {
        self.core.arena.capacity()
    }

    /// Bump-allocate `n` arena bytes, returning their span.
    pub fn arena_alloc(&mut self, n: usize) -> Result<Span, CapacityError> {
        self.core.arena_alloc(n)
    }

    /// Reset the arena to empty, keeping the allocation (C++ `clear_arena`).
    /// Existing arena-backed scalar views become unresolvable.
    pub fn clear_arena(&mut self) {
        self.core.arena.clear();
    }

    /// Install the tree-owned source copy (owned parse mode, §6.3.1).
    /// Existing source-backed scalar views are resolved against this new
    /// source, so callers must replace the tree contents together with it.
    pub fn set_source(&mut self, source: Vec<u8>) {
        self.source = Some(source);
    }

    /// Take the owned source buffer, leaving no installed source. Existing
    /// source-backed scalar views become unresolvable until a source is
    /// reinstalled. Reusing the returned allocation avoids a fresh source
    /// allocation on the next parse.
    pub fn take_source(&mut self) -> Option<Vec<u8>> {
        self.source.take()
    }

    /// The owned source, if installed.
    pub fn source(&self) -> Option<&[u8]> {
        self.source.as_deref()
    }

    /// Resolve a span against the owned source and the arena.
    ///
    /// Returns `None` for out-of-bounds spans, and for `Origin::Source`
    /// spans when no owned source is installed.
    pub fn resolve(&self, span: Span) -> Option<&[u8]> {
        match span.origin() {
            Origin::Source => span.resolve(self.source.as_deref()?, self.core.arena.as_slice()),
            Origin::Arena => span.resolve(&[], self.core.arena.as_slice()),
        }
    }

    /// Snapshot the newline offsets of `src` for later location queries
    /// (C++ `ParseEngine::_prepare_locations`).
    ///
    /// The table stores the offset of every `\n` plus `src.len()` as a final
    /// sentinel. It must be built from the original source, before parsing
    /// mutates scalars in place.
    pub fn prepare_locations(&mut self, src: &[u8]) -> Result<(), CapacityError> {
        if src.len() > u32::MAX as usize {
            return Err(CapacityError::locations(src.len()));
        }
        let count = 1 + src.iter().filter(|&&b| b == b'\n').count();
        // C++ `_resize_locations` never allocates fewer than 16 entries.
        let capacity = count.max(16);
        let mut offsets: Vec<u32> = Vec::new();
        offsets
            .try_reserve(capacity)
            .map_err(|_| CapacityError::locations(capacity))?;
        for (i, &b) in src.iter().enumerate() {
            if b == b'\n' {
                offsets.push(i as u32);
            }
        }
        offsets.push(src.len() as u32);
        self.locations = Some(offsets);
        Ok(())
    }

    /// Drop the newline-offset table (location queries return `None`).
    pub fn clear_locations(&mut self) {
        self.locations = None;
    }

    /// Whether a newline-offset table is installed.
    pub fn has_locations(&self) -> bool {
        self.locations.is_some()
    }

    /// Zero-based source location of `offset` (C++ `Parser::val_location`).
    ///
    /// Returns `None` when locations were not enabled, when no source is
    /// installed, or when `offset` is past the source.
    pub fn val_location(&self, offset: usize) -> Option<Location> {
        let src = self.source.as_deref()?;
        let offsets = self.locations.as_deref()?;
        if src.is_empty() {
            return Some(Location {
                offset: 0,
                line: 0,
                col: 0,
            });
        }
        if offset > src.len() {
            return None;
        }
        // C++ uses a linear scan for small tables and bisection otherwise;
        // both find the first newline at or after the offset (the linear scan
        // is strict, but scalars never start on a newline).
        let idx = if offsets.len() < 30 {
            offsets.iter().position(|&o| o as usize > offset)?
        } else {
            let mut count = offsets.len();
            let mut base = 0usize;
            while count > 0 {
                let step = count >> 1;
                let it = base + step;
                if (offsets[it] as usize) < offset {
                    base = it + 1;
                    count -= step + 1;
                } else {
                    count = step;
                }
            }
            base
        };
        if idx >= offsets.len() {
            return None;
        }
        let line = idx;
        let col = if idx > 0 {
            // C++ does not query exact newline offsets; saturate so arbitrary
            // callers cannot underflow on that boundary.
            offset
                .saturating_sub(offsets[idx - 1] as usize)
                .saturating_sub(1)
        } else {
            offset
        };
        Some(Location { offset, line, col })
    }

    /// Zero-based source location of a node (C++ `Tree::location`).
    ///
    /// Keys win over values; containers use the position saved when the
    /// container began (adjusted to the first child key when that is
    /// earlier); otherwise the previous sibling, next sibling and parent are
    /// tried in that order. When nothing resolves, the location of the start
    /// of the source is returned, matching C++'s fallback.
    ///
    /// Returns `None` when locations were not enabled for the parse, or when
    /// no owned source is installed.
    pub fn location(&self, node: NodeId) -> Option<Location> {
        self.locations.as_ref()?;
        self.source.as_ref()?;
        let mut loc = Location::default();
        if self.location_from_node(node, &mut loc, 0) {
            Some(loc)
        } else {
            self.val_location(0)
        }
    }

    fn location_from_node(&self, node: NodeId, loc: &mut Location, level: u32) -> bool {
        let n = self.node(node);
        let ty = n.ty();
        if ty.has_key() {
            if let Some(k) = n.key().get() {
                if k.origin() == Origin::Source {
                    if let Some(l) = self.val_location(k.start() as usize) {
                        *loc = l;
                        return true;
                    }
                }
            }
        }
        if ty.has_val() {
            if let Some(v) = n.val().get() {
                if v.origin() == Origin::Source {
                    if let Some(l) = self.val_location(v.start() as usize) {
                        *loc = l;
                        return true;
                    }
                }
            }
        }
        if ty.is_container() && self.location_from_cont(node, loc) {
            return true;
        }
        if !ty.is_notype() && level == 0 {
            if let Some(prev) = n.prev_sibling() {
                if self.location_from_node(prev, loc, level + 1) {
                    return true;
                }
            }
            if let Some(next) = n.next_sibling() {
                if self.location_from_node(next, loc, level + 1) {
                    return true;
                }
            }
            if let Some(parent) = n.parent() {
                if self.location_from_node(parent, loc, level + 1) {
                    return true;
                }
            }
        }
        false
    }

    fn location_from_cont(&self, node: NodeId, loc: &mut Location) -> bool {
        let n = self.node(node);
        if !n.ty().is_stream() {
            let mut node_start = n.val().get().map_or(0, |s| s.start() as usize);
            if let Some(child) = n.first_child() {
                let c = self.node(child);
                if c.ty().has_key() {
                    if let Some(k) = c.key().get() {
                        if k.origin() == Origin::Source && node_start > k.start() as usize {
                            node_start = k.start() as usize;
                        }
                    }
                }
            }
            match self.val_location(node_start) {
                Some(l) => {
                    *loc = l;
                    true
                }
                None => false,
            }
        } else {
            match self.val_location(0) {
                Some(l) => {
                    *loc = l;
                    true
                }
                None => false,
            }
        }
    }
}

struct FixedLocations<'a> {
    buf: &'a mut [u32],
    len: usize,
    active: bool,
}

/// A tree over caller-provided node and arena buffers. No allocation:
/// growth fails with the required capacity.
pub struct FixedTree<'a> {
    core: TreeCore<FixedNodes<'a>, FixedBytes<'a>>,
    locations: FixedLocations<'a>,
}

impl<'a> FixedTree<'a> {
    /// Claim the buffers. Fails with `Resource::Nodes` when the node buffer
    /// cannot even hold the root.
    pub fn new(nodes: &'a mut [Node], arena: &'a mut [u8]) -> Result<Self, CapacityError> {
        FixedTree::with_locations(nodes, arena, &mut [])
    }

    /// Claim node, arena and source-location buffers. The location buffer is
    /// used only when [`ParserOptions::locations`](crate::parse::ParserOptions::locations)
    /// is enabled.
    pub fn with_locations(
        nodes: &'a mut [Node],
        arena: &'a mut [u8],
        locations: &'a mut [u32],
    ) -> Result<Self, CapacityError> {
        Ok(FixedTree {
            core: TreeCore::new(FixedNodes::new(nodes), FixedBytes::new(arena))?,
            locations: FixedLocations {
                buf: locations,
                len: 0,
                active: false,
            },
        })
    }

    /// The root node id (always 0).
    pub fn root(&self) -> NodeId {
        NodeId::ROOT
    }

    /// Retained `%TAG` directives in parse order.
    pub fn tag_directives(&self) -> &[TagDirective] {
        self.core.directives()
    }

    /// The number of retained `%TAG` directives.
    pub fn num_tag_directives(&self) -> usize {
        self.core.directives().len()
    }

    /// The number of live nodes, including the root.
    pub fn size(&self) -> u32 {
        self.core.size()
    }

    /// The number of live nodes, including the root (alias of
    /// [`FixedTree::size`]).
    pub fn len(&self) -> usize {
        self.size() as usize
    }

    /// Whether the tree has no live nodes. Always `false`: the root always
    /// exists.
    pub fn is_empty(&self) -> bool {
        self.size() == 0
    }

    /// Node slots available without growing.
    pub fn node_capacity(&self) -> usize {
        self.core.nodes.capacity()
    }

    /// Read a node.
    pub fn node(&self, id: NodeId) -> &Node {
        self.core.nodes.get(id)
    }

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.core.nodes.get_mut(id)
    }

    pub(crate) fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        self.core.set_root_as_stream()
    }

    pub(crate) fn add_directive(&mut self, handle: Span, prefix: Span, doc_id: NodeId) -> bool {
        self.core.add_directive(handle, prefix, doc_id)
    }

    /// Append a child as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        self.core.append_child(parent)
    }

    /// Release a childless node back to the free list.
    pub fn release(&mut self, id: NodeId) {
        self.core.release(id)
    }

    /// Remove a node and its complete subtree.
    pub fn remove(&mut self, id: NodeId) {
        self.core.remove(id);
    }

    /// Remove all descendants while keeping `id` itself.
    pub fn remove_children(&mut self, id: NodeId) {
        self.core.remove_children(id);
    }

    /// Set the key scalar, copying `key` into the tree arena (C++ `set_key`).
    ///
    /// Adds the `KEY` bit; a previous key tag or anchor is kept. The bytes are
    /// copied, so the node never borrows from `key`. Fails with
    /// [`CapacityError`] when the fixed arena is full. Extra type flags can
    /// be OR'd in afterwards with [`FixedTree::set_type_flags`] (C++
    /// `set_key(node, key, more_flags)`).
    ///
    pub fn set_key(&mut self, id: NodeId, key: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key(id, key)
    }

    /// Set the val scalar, copying `val` into the tree arena (C++ `set_val`).
    ///
    /// Adds the `VAL` bit; a previous val tag or anchor is kept. The bytes are
    /// copied, so the node never borrows from `val`. Fails with
    /// [`CapacityError`] when the fixed arena is full. Extra type flags can
    /// be OR'd in afterwards with [`FixedTree::set_type_flags`] (C++
    /// `set_val(node, val, more_flags)`).
    ///
    pub fn set_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val(id, val)
    }

    /// Set the key tag, copying `tag` into the arena (C++ `set_key_tag`).
    /// Adds the `KEYTAG` bit. Fails with [`CapacityError`] when the fixed
    /// arena is full.
    ///
    pub fn set_key_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key_tag(id, tag)
    }

    /// Set the val tag, copying `tag` into the arena (C++ `set_val_tag`).
    /// Adds the `VALTAG` bit. Fails with [`CapacityError`] when the fixed
    /// arena is full.
    ///
    pub fn set_val_tag(&mut self, id: NodeId, tag: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val_tag(id, tag)
    }

    /// Set the key anchor, copying `anchor` into the arena (C++
    /// `set_key_anchor`). Leading `&` bytes are stripped from the anchor view
    /// (`triml('&')`), but kept in the arena. Adds the `KEYANCH` bit.
    ///
    pub fn set_key_anchor(&mut self, id: NodeId, anchor: &[u8]) -> Result<(), CapacityError> {
        self.core.set_key_anchor(id, anchor)
    }

    /// Set the val anchor, copying `anchor` into the arena (C++
    /// `set_val_anchor`). Leading `&` bytes are stripped from the anchor view
    /// (`triml('&')`), but kept in the arena. Adds the `VALANCH` bit.
    ///
    pub fn set_val_anchor(&mut self, id: NodeId, anchor: &[u8]) -> Result<(), CapacityError> {
        self.core.set_val_anchor(id, anchor)
    }

    /// Set the key to a `*ref`, copying `r` into the arena (C++ `set_key_ref`
    /// and `NodeScalar::set_ref_maybe_replacing_scalar`). The leading `*` is
    /// stripped from the anchor view; the scalar becomes the full `r` unless
    /// the node already has a key ending with the anchor name. Adds
    /// `KEY|KEYREF`. The current key (if any) is resolved against `source`.
    ///
    pub fn set_key_ref(
        &mut self,
        id: NodeId,
        r: &[u8],
        source: &[u8],
    ) -> Result<(), CapacityError> {
        self.core.set_key_ref(id, r, Some(source))
    }

    /// Set the val to a `*ref`, copying `r` into the arena (C++ `set_val_ref`).
    /// The leading `*` is stripped from the anchor view; the scalar becomes
    /// the full `r` unless the node already has a val ending with the anchor
    /// name. Adds `VAL|VALREF`. The current val (if any) is resolved against
    /// `source`.
    ///
    pub fn set_val_ref(
        &mut self,
        id: NodeId,
        r: &[u8],
        source: &[u8],
    ) -> Result<(), CapacityError> {
        self.core.set_val_ref(id, r, Some(source))
    }

    /// Clear the key anchor view and the `KEYANCH` bit (C++ `rem_key_anchor`).
    pub fn rem_key_anchor(&mut self, id: NodeId) {
        self.core.rem_key_anchor(id)
    }

    /// Clear the val anchor view and the `VALANCH` bit (C++ `rem_val_anchor`).
    pub fn rem_val_anchor(&mut self, id: NodeId) {
        self.core.rem_val_anchor(id)
    }

    /// Clear the key anchor view and the `KEYREF` bit; the key scalar is
    /// kept (C++ `rem_key_ref`).
    pub fn rem_key_ref(&mut self, id: NodeId) {
        self.core.rem_key_ref(id)
    }

    /// Clear the val anchor view and the `VALREF` bit; the val scalar is kept.
    pub fn rem_val_ref(&mut self, id: NodeId) {
        self.core.rem_val_ref(id)
    }

    /// Change the node type to `next`, clearing the map/seq/val bit and all
    /// style bits first and removing all children. Style bits can be requested
    /// by OR'ing them into `next` (e.g. `NodeType::SEQ | NodeType::FLOW_SL`).
    /// Returns `false` without touching the node when the map/seq/val kind is
    /// unchanged.
    pub fn change_type(&mut self, id: NodeId, next: NodeType) -> bool {
        self.core.change_type(id, next)
    }

    /// OR `flags` into the node's type bits, e.g.
    /// `set_type_flags(id, NodeType::VAL_DQUO)` to double-quote the val.
    pub fn set_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.core.add_type_flags(id, flags)
    }

    /// Remove `flags` from the node's type bits.
    pub fn rem_type_flags(&mut self, id: NodeId, flags: NodeType) {
        self.core.rem_type_flags(id, flags)
    }

    /// Replace the container style bits with `style` (e.g. `FLOW_SL`,
    /// `BLOCK`), masked to the container style.
    pub fn set_container_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_container_style(id, style)
    }

    /// Replace the key scalar style bits with `style` (e.g. `KEY_DQUO`),
    /// masked to the key style.
    pub fn set_key_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_key_style(id, style)
    }

    /// Replace the val scalar style bits with `style` (e.g. `VAL_SQUO`),
    /// masked to the val style.
    pub fn set_val_style(&mut self, id: NodeId, style: NodeType) {
        self.core.set_val_style(id, style)
    }

    /// Turn the node into a map: assign `MAP`, clearing the key and val
    /// scalars. Style bits can be OR'd in afterwards with
    /// [`FixedTree::set_type_flags`].
    #[allow(clippy::wrong_self_convention)]
    pub fn to_map(&mut self, id: NodeId) {
        self.core.make_map(id)
    }

    /// Turn the node into a seq: assign `SEQ`, clearing the key and val
    /// scalars.
    #[allow(clippy::wrong_self_convention)]
    pub fn to_seq(&mut self, id: NodeId) {
        self.core.make_seq(id)
    }

    /// Turn the node into a val: assign `VAL`, clear the key, and copy `val`
    /// into the arena as the val scalar. Fails with [`CapacityError`] when
    /// the fixed arena is full.
    #[allow(clippy::wrong_self_convention)]
    pub fn to_val(&mut self, id: NodeId, val: &[u8]) -> Result<(), CapacityError> {
        self.core.make_val(id, val)
    }

    /// Turn the node into a keyval: assign `KEYVAL` and copy `key` then `val`
    /// into the arena. Fails with [`CapacityError`] when the fixed arena is
    /// full.
    #[allow(clippy::wrong_self_convention)]
    pub fn to_keyval(&mut self, id: NodeId, key: &[u8], val: &[u8]) -> Result<(), CapacityError> {
        self.core.make_keyval(id, key, val)
    }

    /// Move a node after one of its siblings, or to the front when `after` is
    /// `None`. The node's complete subtree moves with it.
    pub fn move_after(&mut self, id: NodeId, after: Option<NodeId>) {
        self.core.move_after(id, NodeId::from_option(after));
    }

    /// Duplicate a subtree without allocating, reusing scalar spans.
    pub fn duplicate_with(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        scratch: &mut FixedTreeScratch<'_>,
    ) -> Result<NodeId, CapacityError> {
        let mut stack = FixedBuf::new(scratch.frames);
        self.core
            .duplicate_with(id, parent, NodeId::from_option(after), &mut stack)
    }

    /// Duplicate all children without allocating, returning the last new
    /// child, or `after` when `id` has no children.
    pub fn duplicate_children_with(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        scratch: &mut FixedTreeScratch<'_>,
    ) -> Result<NodeId, CapacityError> {
        let mut stack = FixedBuf::new(scratch.frames);
        self.core
            .duplicate_children_with(id, parent, NodeId::from_option(after), &mut stack)
    }

    pub(crate) fn duplicate_using<S: Buf<DuplicateFrame>>(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.core
            .duplicate_with(id, parent, NodeId::from_option(after), stack)
    }

    pub(crate) fn duplicate_children_using<S: Buf<DuplicateFrame>>(
        &mut self,
        id: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.core
            .duplicate_children_with(id, parent, NodeId::from_option(after), stack)
    }

    pub(crate) fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError> {
        self.core.duplicate_contents_with(src, dst, stack)
    }

    pub(crate) fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool {
        self.core.is_ancestor(node, ancestor)
    }

    pub(crate) fn clear_node_anchors(&mut self, id: NodeId) {
        self.core.clear_node_anchors(id);
    }

    /// Drop all nodes but the root, keeping the buffers (C++ `clear`).
    pub fn clear(&mut self) -> Result<(), CapacityError> {
        self.core.clear()
    }

    /// Ensure room for at least `cap` node slots; fails beyond the buffer.
    pub fn reserve(&mut self, cap: usize) -> Result<(), CapacityError> {
        self.core.nodes.reserve(cap)
    }

    /// The used arena bytes.
    pub fn arena(&self) -> &[u8] {
        self.core.arena.as_slice()
    }

    /// The used arena bytes (alias of [`FixedTree::arena`]`::len()`).
    pub fn arena_len(&self) -> usize {
        self.arena().len()
    }

    /// The used arena bytes, mutable (for writing filtered scalars).
    pub fn arena_mut(&mut self) -> &mut [u8] {
        self.core.arena.as_mut_slice()
    }

    /// Arena capacity in bytes.
    pub fn arena_capacity(&self) -> usize {
        self.core.arena.capacity()
    }

    /// Bump-allocate `n` arena bytes, returning their span.
    pub fn arena_alloc(&mut self, n: usize) -> Result<Span, CapacityError> {
        self.core.arena_alloc(n)
    }

    /// Reset the arena to empty, keeping the buffer (C++ `clear_arena`).
    pub fn clear_arena(&mut self) {
        self.core.arena.clear();
    }

    /// Deserialize a key against the caller's source buffer.
    pub fn read_key<T: FromScalar>(&self, id: NodeId, source: &[u8]) -> Result<T, ReadError> {
        let node = self.node(id);
        if !node.ty().has_key() {
            return Err(ReadError::MissingKey { node: id });
        }
        let bytes = match node.key().get() {
            Some(span) => self.resolve(span, source).unwrap_or(&[]),
            None => &[],
        };
        T::from_scalar(bytes).map_err(|source| ReadError::InvalidScalar { node: id, source })
    }

    /// Deserialize a value against the caller's source buffer.
    pub fn read_val<T: FromScalar>(&self, id: NodeId, source: &[u8]) -> Result<T, ReadError> {
        let node = self.node(id);
        if !node.ty().has_val() {
            return Err(ReadError::MissingValue { node: id });
        }
        let bytes = match node.val().get() {
            Some(span) => self.resolve(span, source).unwrap_or(&[]),
            None => &[],
        };
        T::from_scalar(bytes).map_err(|source| ReadError::InvalidScalar { node: id, source })
    }

    pub(crate) fn prepare_locations(&mut self, src: &[u8]) -> Result<(), CapacityError> {
        if src.len() > u32::MAX as usize {
            return Err(CapacityError::locations(src.len()));
        }
        let count = 1 + src.iter().filter(|&&byte| byte == b'\n').count();
        let required = count.max(16);
        if self.locations.buf.len() < required {
            return Err(CapacityError::locations(required));
        }
        let mut len = 0;
        for (idx, &byte) in src.iter().enumerate() {
            if byte == b'\n' {
                self.locations.buf[len] = idx as u32;
                len += 1;
            }
        }
        self.locations.buf[len] = src.len() as u32;
        self.locations.len = count;
        self.locations.active = true;
        Ok(())
    }

    pub(crate) fn clear_locations(&mut self) {
        self.locations.len = 0;
        self.locations.active = false;
    }

    /// Whether a source-location table is installed.
    pub fn has_locations(&self) -> bool {
        self.locations.active
    }

    /// Zero-based source location of `offset`, using the newline table captured
    /// before parsing. Returns `None` when locations are disabled or the offset
    /// is past the original source.
    pub fn val_location(&self, offset: usize) -> Option<Location> {
        if !self.locations.active {
            return None;
        }
        let offsets = &self.locations.buf[..self.locations.len];
        let source_len = *offsets.last()? as usize;
        if source_len == 0 {
            return Some(Location::default());
        }
        if offset > source_len {
            return None;
        }
        let idx = if offsets.len() < 30 {
            offsets.iter().position(|&o| o as usize > offset)?
        } else {
            let mut count = offsets.len();
            let mut base = 0usize;
            while count > 0 {
                let step = count >> 1;
                let it = base + step;
                if (offsets[it] as usize) < offset {
                    base = it + 1;
                    count -= step + 1;
                } else {
                    count = step;
                }
            }
            base
        };
        if idx >= offsets.len() {
            return None;
        }
        let col = if idx > 0 {
            // C++ does not query exact newline offsets; saturate so arbitrary
            // callers cannot underflow on that boundary.
            offset
                .saturating_sub(offsets[idx - 1] as usize)
                .saturating_sub(1)
        } else {
            offset
        };
        Some(Location {
            offset,
            line: idx,
            col,
        })
    }

    /// Zero-based source location of a node, with the same key/value/container
    /// precedence and sibling/parent fallback as the owning tree's location
    /// query.
    pub fn location(&self, node: NodeId) -> Option<Location> {
        if !self.locations.active {
            return None;
        }
        let mut loc = Location::default();
        if self.location_from_node(node, &mut loc, 0) {
            Some(loc)
        } else {
            self.val_location(0)
        }
    }

    fn location_from_node(&self, node: NodeId, loc: &mut Location, level: u32) -> bool {
        let n = self.node(node);
        let ty = n.ty();
        if ty.has_key() {
            if let Some(k) = n.key().get() {
                if k.origin() == Origin::Source {
                    if let Some(l) = self.val_location(k.start() as usize) {
                        *loc = l;
                        return true;
                    }
                }
            }
        }
        if ty.has_val() {
            if let Some(v) = n.val().get() {
                if v.origin() == Origin::Source {
                    if let Some(l) = self.val_location(v.start() as usize) {
                        *loc = l;
                        return true;
                    }
                }
            }
        }
        if ty.is_container() && self.location_from_cont(node, loc) {
            return true;
        }
        if !ty.is_notype() && level == 0 {
            if let Some(prev) = n.prev_sibling() {
                if self.location_from_node(prev, loc, level + 1) {
                    return true;
                }
            }
            if let Some(next) = n.next_sibling() {
                if self.location_from_node(next, loc, level + 1) {
                    return true;
                }
            }
            if let Some(parent) = n.parent() {
                if self.location_from_node(parent, loc, level + 1) {
                    return true;
                }
            }
        }
        false
    }

    fn location_from_cont(&self, node: NodeId, loc: &mut Location) -> bool {
        let n = self.node(node);
        let node_start = if n.ty().is_stream() {
            0
        } else {
            let mut start = n.val().get().map_or(0, |s| s.start() as usize);
            if let Some(child) = n.first_child() {
                let child = self.node(child);
                if child.ty().has_key() {
                    if let Some(k) = child.key().get() {
                        if k.origin() == Origin::Source && start > k.start() as usize {
                            start = k.start() as usize;
                        }
                    }
                }
            }
            start
        };
        if let Some(found) = self.val_location(node_start) {
            *loc = found;
            true
        } else {
            false
        }
    }

    /// Resolve a span against the caller's source buffer and the arena.
    pub fn resolve<'s>(&'s self, span: Span, source: &'s [u8]) -> Option<&'s [u8]> {
        span.resolve(source, self.core.arena.as_slice())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::TreeCore;
    use crate::error::Resource;
    use crate::id::NodeId;
    use crate::node::Node;
    use crate::span::Span;
    use crate::store::{ByteStore, NodeStore};
    use crate::tree::FixedTree;
    #[cfg(feature = "alloc")]
    use crate::tree::Tree;
    use std::collections::HashSet;
    use std::vec::Vec;

    /// Deterministic LCG so property tests are reproducible without a
    /// dependency on a rand crate.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 16
        }
    }

    /// §8.4 invariants: links consistent, no cycles, free list consistent,
    /// every slot either live or free.
    fn check_core<N: NodeStore, B: ByteStore>(core: &TreeCore<N, B>, live: &[NodeId]) {
        let mut live_set = HashSet::new();
        live_set.insert(NodeId::ROOT);
        for id in live {
            live_set.insert(*id);
        }
        assert_eq!(core.size() as usize, live_set.len());

        for &id in &live_set {
            let node = core.nodes.get(id);
            let first = node.raw_first_child();
            let last = node.raw_last_child();
            if first.is_none() {
                assert_eq!(last, NodeId::NONE, "node {id:?} has last but no first");
                continue;
            }
            let mut seen = HashSet::new();
            let mut count = 0usize;
            let mut prev = NodeId::NONE;
            let mut cur = first;
            while cur.is_some() {
                assert!(live_set.contains(&cur), "child {cur:?} of {id:?} not live");
                assert!(seen.insert(cur), "cycle at {cur:?}");
                let child = core.nodes.get(cur);
                assert_eq!(child.raw_parent(), id, "bad parent link at {cur:?}");
                assert_eq!(child.raw_prev_sibling(), prev, "bad prev link at {cur:?}");
                prev = cur;
                cur = child.raw_next_sibling();
                count += 1;
                assert!(count <= live_set.len(), "runaway sibling chain");
            }
            assert_eq!(prev, last, "last_child does not end the chain of {id:?}");
            assert!(core.nodes.get(first).raw_prev_sibling().is_none());
            if last.is_some() {
                assert!(core.nodes.get(last).raw_next_sibling().is_none());
            }
        }

        let mut free_count = 0usize;
        let mut seen = HashSet::new();
        let mut prev = NodeId::NONE;
        let mut tail = NodeId::NONE;
        let mut cur = core.free_head;
        while cur.is_some() {
            assert!(!live_set.contains(&cur), "free node {cur:?} also live");
            assert!(seen.insert(cur), "cycle in free list at {cur:?}");
            let node = core.nodes.get(cur);
            assert_eq!(node.raw_prev_sibling(), prev);
            assert_eq!(node.raw_parent(), NodeId::NONE);
            assert_eq!(node.raw_first_child(), NodeId::NONE);
            prev = cur;
            tail = cur;
            cur = node.raw_next_sibling();
            free_count += 1;
        }
        assert_eq!(tail, core.free_tail);
        assert_eq!(
            free_count + core.size() as usize,
            core.nodes.len(),
            "slots must be live or free"
        );
    }

    /// Interleave appends and leaf releases; check invariants periodically.
    fn property<N: NodeStore, B: ByteStore>(core: &mut TreeCore<N, B>, seed: u64, steps: usize) {
        let mut rng = Lcg(seed);
        let mut live: Vec<NodeId> = Vec::new();
        for step in 0..steps {
            let append = live.is_empty() || rng.next() % 3 != 0;
            if append {
                let parent = if live.is_empty() || rng.next() % 2 == 0 {
                    NodeId::ROOT
                } else {
                    live[(rng.next() as usize) % live.len()]
                };
                let id = core.append_child(parent).unwrap();
                live.push(id);
            } else {
                let leaves: Vec<usize> = live
                    .iter()
                    .enumerate()
                    .filter(|(_, id)| core.nodes.get(**id).raw_first_child().is_none())
                    .map(|(i, _)| i)
                    .collect();
                if leaves.is_empty() {
                    continue;
                }
                let idx = leaves[(rng.next() as usize) % leaves.len()];
                let id = live.remove(idx);
                core.release(id);
            }
            if step % 64 == 0 {
                check_core(core, &live);
            }
        }
        check_core(core, &live);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn property_growable() {
        let mut tree = Tree::new().unwrap();
        property(&mut tree.core, 0x5EED, 2000);
    }

    #[test]
    fn property_fixed() {
        let mut nodes = std::vec![Node::default(); 4096];
        let mut arena = std::vec![0u8; 16];
        let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
        property(&mut tree.core, 0xC0FFEE, 2000);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn root_and_children_link() {
        let mut tree = Tree::new().unwrap();
        let root = tree.root();
        assert_eq!(root, NodeId::ROOT);
        let a = tree.append_child(root).unwrap();
        let b = tree.append_child(root).unwrap();
        let c = tree.append_child(root).unwrap();
        assert_eq!(tree.size(), 4);
        let r = tree.node(root);
        assert_eq!(r.first_child(), Some(a));
        assert_eq!(r.last_child(), Some(c));
        assert_eq!(tree.node(a).parent(), Some(root));
        assert_eq!(tree.node(a).next_sibling(), Some(b));
        assert_eq!(tree.node(b).prev_sibling(), Some(a));
        assert_eq!(tree.node(b).next_sibling(), Some(c));
        assert_eq!(tree.node(c).prev_sibling(), Some(b));
        assert_eq!(tree.node(c).next_sibling(), None);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn release_recycles_ids() {
        let mut tree = Tree::new().unwrap();
        let root = tree.root();
        let a = tree.append_child(root).unwrap();
        let b = tree.append_child(root).unwrap();
        let c = tree.append_child(root).unwrap();
        tree.release(b);
        assert_eq!(tree.size(), 3);
        // Free list is LIFO: the last released id is claimed first.
        let d = tree.append_child(root).unwrap();
        assert_eq!(d, b);
        // b is now the last child again.
        assert_eq!(tree.node(root).last_child(), Some(d));
        assert_eq!(tree.node(c).next_sibling(), Some(d));
        tree.release(a);
        tree.release(c);
        tree.release(d);
        assert_eq!(tree.size(), 1);
        assert_eq!(tree.node(root).first_child(), None);
        // Claim order is LIFO over the release order [a, c, d]: d, then c, then a.
        assert_eq!(tree.append_child(root).unwrap(), d);
        assert_eq!(tree.append_child(root).unwrap(), c);
        assert_eq!(tree.append_child(root).unwrap(), a);
    }

    #[test]
    fn fixed_tree_typed_reads() {
        let mut nodes = [Node::default(); 2];
        let mut arena = [];
        let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
        let child = tree.append_child(tree.root()).unwrap();
        let node = tree.core.nodes.get_mut(child);
        node.ty_mut()
            .set(crate::NodeType::KEY | crate::NodeType::VAL);
        node.key_mut().set(Some(Span::source(0, 3)));
        node.val_mut().set(Some(Span::source(4, 2)));
        assert_eq!(tree.read_key::<u16>(child, b"123 42"), Ok(123));
        assert_eq!(tree.read_val::<u8>(child, b"123 42"), Ok(42));
        assert!(matches!(
            tree.read_key::<u32>(tree.root(), b"123 42"),
            Err(crate::ReadError::MissingKey { node }) if node == tree.root()
        ));
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn clear_keeps_capacity() {
        let mut tree = Tree::with_capacity(64).unwrap();
        let root = tree.root();
        for _ in 0..10 {
            tree.append_child(root).unwrap();
        }
        tree.clear().unwrap();
        assert_eq!(tree.size(), 1);
        assert_eq!(tree.node(root).first_child(), None);
        assert!(tree.node_capacity() >= 64);
        // The high-water mark is reset: the next claim is id 1 again.
        assert_eq!(tree.append_child(root).unwrap(), NodeId::new(1));
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn reserve_grows() {
        let mut tree = Tree::new().unwrap();
        tree.reserve(128).unwrap();
        assert!(tree.node_capacity() >= 128);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn arena_spans_survive_growth() {
        // §8.4 span stability: after arbitrary arena growth every span still
        // resolves to the same bytes.
        let mut tree = Tree::new().unwrap();
        let mut expected: Vec<(Span, Vec<u8>)> = Vec::new();
        let mut rng = Lcg(0xA11CE);
        for round in 0..400usize {
            let n = (rng.next() % 64) as usize;
            let span = tree.arena_alloc(n).unwrap();
            assert_eq!(span.len() as usize, n);
            let byte = (round % 251) as u8 + 1;
            for b in
                &mut tree.arena_mut()[span.start() as usize..(span.start() + span.len()) as usize]
            {
                *b = byte;
            }
            expected.push((span, std::vec![byte; n]));
            for (sp, data) in &expected {
                assert_eq!(
                    tree.resolve(*sp),
                    Some(&data[..]),
                    "span {sp:?} corrupted after round {round}"
                );
            }
        }
        assert!(tree.arena_capacity() > 256);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn arena_clear_resets() {
        let mut tree = Tree::new().unwrap();
        let span = tree.arena_alloc(16).unwrap();
        assert_eq!(span.start(), 0);
        tree.clear_arena();
        assert_eq!(tree.arena(), &[] as &[u8]);
        assert!(tree.arena_capacity() >= 16);
        let span = tree.arena_alloc(4).unwrap();
        assert_eq!(span.start(), 0);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn resolve_needs_owned_source() {
        let mut tree = Tree::new().unwrap();
        let span = tree.arena_alloc(3).unwrap();
        assert_eq!(tree.resolve(span), Some(&[0u8, 0, 0][..]));
        // Source spans cannot resolve without an owned source.
        let src = Span::source(0, 2);
        assert_eq!(tree.resolve(src), None);
        tree.set_source(std::vec![b'a', b'b', b'c']);
        assert_eq!(tree.resolve(src), Some(&b"ab"[..]));
        assert_eq!(tree.resolve(Span::source(2, 1)), Some(&b"c"[..]));
        assert_eq!(tree.resolve(Span::source(0, 4)), None);
    }

    #[test]
    fn fixed_tree_basics() {
        let mut nodes = std::vec![Node::default(); 4];
        let mut arena = std::vec![0u8; 8];
        let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
        let root = tree.root();
        let a = tree.append_child(root).unwrap();
        let b = tree.append_child(root).unwrap();
        assert_eq!(tree.size(), 3);
        // One slot left: the fourth node fits, the fifth fails cleanly.
        tree.append_child(a).unwrap();
        let err = tree.append_child(b).unwrap_err();
        assert_eq!(err.resource, Resource::Nodes);
        assert_eq!(err.required, Some(5));
        tree.clear().unwrap();
        assert_eq!(tree.size(), 1);
        assert_eq!(tree.append_child(root).unwrap(), NodeId::new(1));

        let span = tree.arena_alloc(8).unwrap();
        assert_eq!(span, Span::arena(0, 8));
        let err = tree.arena_alloc(1).unwrap_err();
        assert_eq!(err.resource, Resource::Arena);
        assert_eq!(err.required, Some(9));
        tree.clear_arena();
        assert_eq!(tree.arena_capacity(), 8);

        let source = b"hello";
        assert_eq!(tree.resolve(Span::source(1, 3), source), Some(&b"ell"[..]));
        assert_eq!(tree.resolve(Span::source(4, 2), source), None);
    }

    #[test]
    fn fixed_tree_root_slot() {
        let mut nodes = std::vec![Node::default(); 0];
        let mut arena = std::vec![0u8; 0];
        let result = FixedTree::new(&mut nodes, &mut arena);
        assert!(result.is_err(), "empty node buffer must fail");
        // FixedTree is not Debug, so extract without unwrap_err.
        let Err(err) = result else { return };
        assert_eq!(err.resource, Resource::Nodes);
        assert_eq!(err.required, Some(1));
    }
}
