//! The flat, index-linked node, mirroring C++ `NodeData`.

use crate::id::NodeId;
use crate::node_type::NodeType;
use crate::scalar::Scalar;

/// A tree node: type/style bits, key and val scalars, and five index links.
///
/// Node identity is an index ([`NodeId`]), never a pointer, so identity
/// survives node-array growth. The layout is 96 bytes, matching the plan's
/// §6.1 estimate (the packed 72-byte variant is Phase 7 work).
#[derive(Clone, Copy, Debug)]
pub struct Node {
    ty: NodeType,
    key: Scalar,
    val: Scalar,
    parent: NodeId,
    first_child: NodeId,
    last_child: NodeId,
    next_sibling: NodeId,
    prev_sibling: NodeId,
}

impl Default for Node {
    fn default() -> Self {
        Node {
            ty: NodeType::NOTYPE,
            key: Scalar::default(),
            val: Scalar::default(),
            parent: NodeId::NONE,
            first_child: NodeId::NONE,
            last_child: NodeId::NONE,
            next_sibling: NodeId::NONE,
            prev_sibling: NodeId::NONE,
        }
    }
}

impl Node {
    /// The type and style bits.
    pub fn ty(&self) -> NodeType {
        self.ty
    }

    /// The key scalar views.
    pub fn key(&self) -> &Scalar {
        &self.key
    }

    /// The val scalar views.
    pub fn val(&self) -> &Scalar {
        &self.val
    }

    #[cfg_attr(not(feature = "alloc"), allow(dead_code))]
    pub(crate) fn ty_mut(&mut self) -> &mut NodeType {
        &mut self.ty
    }

    #[cfg_attr(not(feature = "alloc"), allow(dead_code))]
    pub(crate) fn key_mut(&mut self) -> &mut Scalar {
        &mut self.key
    }

    #[cfg_attr(not(feature = "alloc"), allow(dead_code))]
    pub(crate) fn val_mut(&mut self) -> &mut Scalar {
        &mut self.val
    }

    /// The parent, or `None` for the root (and for free-list nodes).
    pub fn parent(&self) -> Option<NodeId> {
        self.parent.into_option()
    }

    /// The first child, if any.
    pub fn first_child(&self) -> Option<NodeId> {
        self.first_child.into_option()
    }

    /// The last child, if any.
    pub fn last_child(&self) -> Option<NodeId> {
        self.last_child.into_option()
    }

    /// The next sibling, if any.
    pub fn next_sibling(&self) -> Option<NodeId> {
        self.next_sibling.into_option()
    }

    /// The previous sibling, if any.
    pub fn prev_sibling(&self) -> Option<NodeId> {
        self.prev_sibling.into_option()
    }

    /// C++ `NodeData` field access for the tree algorithms: raw links carry
    /// the `NONE` sentinel because the free list reuses the sibling fields.
    pub(crate) fn raw_parent(&self) -> NodeId {
        self.parent
    }
    pub(crate) fn raw_first_child(&self) -> NodeId {
        self.first_child
    }
    pub(crate) fn raw_last_child(&self) -> NodeId {
        self.last_child
    }
    pub(crate) fn raw_next_sibling(&self) -> NodeId {
        self.next_sibling
    }
    pub(crate) fn raw_prev_sibling(&self) -> NodeId {
        self.prev_sibling
    }

    pub(crate) fn set_parent(&mut self, id: NodeId) {
        self.parent = id;
    }
    pub(crate) fn set_first_child(&mut self, id: NodeId) {
        self.first_child = id;
    }
    pub(crate) fn set_last_child(&mut self, id: NodeId) {
        self.last_child = id;
    }
    pub(crate) fn set_next_sibling(&mut self, id: NodeId) {
        self.next_sibling = id;
    }
    pub(crate) fn set_prev_sibling(&mut self, id: NodeId) {
        self.prev_sibling = id;
    }

    /// C++ `Tree::_clear(id)`: reset type and scalars and the parent/child
    /// links, but preserve the sibling links, which carry the free list.
    pub(crate) fn clear(&mut self) {
        self.ty = NodeType::NOTYPE;
        self.key.clear();
        self.val.clear();
        self.parent = NodeId::NONE;
        self.first_child = NodeId::NONE;
        self.last_child = NodeId::NONE;
    }
}

#[cfg(test)]
mod tests {
    use super::Node;
    use crate::id::NodeId;
    use crate::node_type::NodeType;

    #[test]
    fn default_is_unlinked() {
        let n = Node::default();
        assert_eq!(n.ty(), NodeType::NOTYPE);
        assert_eq!(n.key().get(), None);
        assert_eq!(n.val().get(), None);
        assert_eq!(n.parent(), None);
        assert_eq!(n.first_child(), None);
        assert_eq!(n.last_child(), None);
        assert_eq!(n.next_sibling(), None);
        assert_eq!(n.prev_sibling(), None);
    }

    #[test]
    fn clear_preserves_sibling_links() {
        let mut n = Node::default();
        n.set_next_sibling(NodeId::new(3));
        n.set_prev_sibling(NodeId::new(4));
        n.set_parent(NodeId::new(1));
        n.set_first_child(NodeId::new(5));
        n.set_last_child(NodeId::new(6));
        n.clear();
        // The free list lives in the sibling links (C++ `_clear`).
        assert_eq!(n.raw_next_sibling(), NodeId::new(3));
        assert_eq!(n.raw_prev_sibling(), NodeId::new(4));
        assert_eq!(n.raw_parent(), NodeId::NONE);
        assert_eq!(n.raw_first_child(), NodeId::NONE);
        assert_eq!(n.raw_last_child(), NodeId::NONE);
    }

    #[test]
    fn layout_baseline() {
        // 4 (type) + 2 x 36 (two Scalars of three 12-byte Option<Span>) +
        // 5 x 4 (links). The 72-byte packed variant is Phase 7 work.
        assert_eq!(core::mem::size_of::<Node>(), 96);
    }
}
