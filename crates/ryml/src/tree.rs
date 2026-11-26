//! The tree core (claim/release, hierarchy, arena) and its two public shells.
//!
//! `TreeCore` is the single algorithm implementation, generic over the node
//! and arena stores. The free list, hierarchy linking and arena growth are
//! ports of C++ `tree.cpp`: `_claim`, `_release`, `_free_list_add`,
//! `_set_hierarchy`, `_rem_hierarchy`, `reserve`, `clear`, `_grow_arena`.
//! C++'s `_relocate` (rewriting every scalar view on arena growth) is
//! deleted: offsets survive growth (plan §2.3).

use crate::error::CapacityError;
use crate::id::NodeId;
use crate::node::Node;
#[cfg(feature = "alloc")]
use crate::node_type::NodeType;
#[cfg(feature = "alloc")]
use crate::parse::state::Location;
#[cfg(feature = "alloc")]
use crate::span::Origin;
use crate::span::Span;
use crate::store::{ByteStore, FixedBytes, FixedNodes, NodeStore};

#[cfg(feature = "alloc")]
use crate::store::{VecBytes, VecNodes};
#[cfg(feature = "alloc")]
use alloc::vec::Vec;

/// All tree algorithms, generic over the stores.
pub(crate) struct TreeCore<N: NodeStore, B: ByteStore> {
    pub(crate) nodes: N,
    pub(crate) arena: B,
    free_head: NodeId,
    free_tail: NodeId,
    size: u32,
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
        self.set_hierarchy(child, parent, prev);
        Ok(child)
    }

    /// Move a child beneath another parent, preserving sibling order.
    #[cfg(feature = "alloc")]
    fn move_child(&mut self, child: NodeId, parent: NodeId, prev: NodeId) {
        self.rem_hierarchy(child);
        self.set_hierarchy(child, parent, prev);
    }

    /// Copy value/container properties without copying key properties.
    #[cfg(feature = "alloc")]
    fn copy_props_wo_key(&mut self, dst: NodeId, src: NodeId) {
        let (src_ty, src_val) = {
            let src = self.nodes.get(src);
            (src.ty(), *src.val())
        };
        let dst_node = self.nodes.get_mut(dst);
        let mut ty = src_ty;
        ty.rem(NodeType::KEYMASK_);
        dst_node.ty_mut().set(ty);
        *dst_node.val_mut() = src_val;
    }

    /// Port of `Tree::set_root_as_stream()` for parser stream promotion.
    #[cfg(feature = "alloc")]
    pub(crate) fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        let root = NodeId::ROOT;
        let root_ty = self.nodes.get(root).ty();
        if root_ty.is_stream() {
            return Ok(self.nodes.get(root).raw_first_child());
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
        Ok(next_doc)
    }

    /// Port of C++ `Tree::clear()`: drop all nodes but the root, keeping the
    /// allocation. The arena is *not* cleared (C++ `clear_arena` is separate).
    pub(crate) fn clear(&mut self) -> Result<(), CapacityError> {
        self.size = 0;
        self.free_head = NodeId::NONE;
        self.free_tail = NodeId::NONE;
        self.nodes.clear();
        self.claim_root()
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
}

/// A growable tree owning its node array and arena, with an optional owned
/// source copy (T1/T2; owned parse mode, plan §6.3.1).
///
/// The tree is lifetime-free: it stores offsets and owns its arena, never a
/// reference to a source buffer, so reuse across different buffers needs no
/// rebinding.
#[cfg(feature = "alloc")]
pub struct Tree {
    core: TreeCore<VecNodes, VecBytes>,
    source: Option<Vec<u8>>,
    locations: Option<Vec<u32>>,
}

/// Iterator over the children of a node, in document order
/// (C++ `Tree::children`).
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
impl Tree {
    /// A tree with the C++ default initial node capacity (16).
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

    /// The number of live nodes, including the root.
    pub fn size(&self) -> u32 {
        self.core.size()
    }

    /// Node slots available without growing.
    pub fn node_capacity(&self) -> usize {
        self.core.nodes.capacity()
    }

    /// Read a node.
    ///
    /// Invariant: ids are minted by this tree (or [`Tree::append_child`]),
    /// so `id` is within the live range.
    pub fn node(&self, id: NodeId) -> &Node {
        self.core.nodes.get(id)
    }

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.core.nodes.get_mut(id)
    }

    /// Whether the key scalar is set (C++ `Tree::has_key`).
    pub fn has_key(&self, id: NodeId) -> bool {
        self.node(id).ty().has_key()
    }

    /// Whether the val scalar is set (C++ `Tree::has_val`).
    pub fn has_val(&self, id: NodeId) -> bool {
        self.node(id).ty().has_val()
    }

    /// Whether the node is a map (C++ `Tree::is_map`).
    pub fn is_map(&self, id: NodeId) -> bool {
        self.node(id).ty().is_map()
    }

    /// Whether the node is a seq (C++ `Tree::is_seq`).
    pub fn is_seq(&self, id: NodeId) -> bool {
        self.node(id).ty().is_seq()
    }

    /// Whether the node is a map or seq (C++ `Tree::is_container`).
    pub fn is_container(&self, id: NodeId) -> bool {
        self.node(id).ty().is_container()
    }

    /// Whether the node is a stream (C++ `Tree::is_stream`).
    pub fn is_stream(&self, id: NodeId) -> bool {
        self.node(id).ty().is_stream()
    }

    /// The key bytes (C++ `Tree::key`).
    ///
    /// `None` when the key scalar is not set (the `KEY` bit is clear). A set
    /// but empty or null-view key resolves to an empty slice, as in C++.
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

    /// The val bytes (C++ `Tree::val`), with the same empty/null convention
    /// as [`Tree::key`].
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

    /// The key tag bytes (C++ `Tree::key_tag`).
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

    /// The val tag bytes (C++ `Tree::val_tag`).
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

    /// The key anchor bytes (C++ `Tree::key_anchor`).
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

    /// The val anchor bytes (C++ `Tree::val_anchor`).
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

    /// The number of children (C++ `Tree::num_children`).
    pub fn num_children(&self, id: NodeId) -> u32 {
        self.children(id).count() as u32
    }

    /// The `index`-th child, or `None` when out of range (C++ `Tree::child`).
    pub fn child(&self, id: NodeId, index: u32) -> Option<NodeId> {
        self.children(id).nth(index as usize)
    }

    /// The first child whose key equals `key`, or `None`
    /// (C++ `Tree::find_child`). Duplicate keys are allowed; the first match
    /// in document order wins.
    pub fn find_child(&self, id: NodeId, key: &[u8]) -> Option<NodeId> {
        self.children(id).find(|&c| self.key(c) == Some(key))
    }

    /// Iterate over the children in document order (C++ `Tree::children`).
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            tree: self,
            next: self.node(id).first_child(),
        }
    }

    pub(crate) fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        self.core.set_root_as_stream()
    }

    /// Append a child as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        self.core.append_child(parent)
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
    pub fn clear_arena(&mut self) {
        self.core.arena.clear();
    }

    /// Install the tree-owned source copy (owned parse mode, §6.3.1).
    pub fn set_source(&mut self, source: Vec<u8>) {
        self.source = Some(source);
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
            offset - offsets[idx - 1] as usize - 1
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

/// A tree over caller-provided node and arena buffers (T3). No allocation:
/// growth fails with the required capacity.
pub struct FixedTree<'a> {
    core: TreeCore<FixedNodes<'a>, FixedBytes<'a>>,
}

impl<'a> FixedTree<'a> {
    /// Claim the buffers. Fails with `Resource::Nodes` when the node buffer
    /// cannot even hold the root.
    pub fn new(nodes: &'a mut [Node], arena: &'a mut [u8]) -> Result<Self, CapacityError> {
        Ok(FixedTree {
            core: TreeCore::new(FixedNodes::new(nodes), FixedBytes::new(arena))?,
        })
    }

    /// The root node id (always 0).
    pub fn root(&self) -> NodeId {
        NodeId::ROOT
    }

    /// The number of live nodes, including the root.
    pub fn size(&self) -> u32 {
        self.core.size()
    }

    /// Node slots available without growing.
    pub fn node_capacity(&self) -> usize {
        self.core.nodes.capacity()
    }

    /// Read a node; ids are minted by this tree, so `id` is in range.
    pub fn node(&self, id: NodeId) -> &Node {
        self.core.nodes.get(id)
    }

    /// Append a child as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        self.core.append_child(parent)
    }

    /// Release a childless node back to the free list.
    pub fn release(&mut self, id: NodeId) {
        self.core.release(id)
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
