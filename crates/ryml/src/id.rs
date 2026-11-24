//! Node identity: an index, never a pointer.

/// An index into the node array.
///
/// `NONE` replaces C++'s `NONE = (id_type)-1` sentinel and occupies the top
/// `u32` value, so the 4-billion-node ceiling is `u32::MAX - 1` live slots;
/// reaching it is reported as a capacity error (plan §6.1). Node identity
/// survives node-array growth, unlike a pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct NodeId(u32);

impl Default for NodeId {
    fn default() -> Self {
        NodeId::NONE
    }
}

impl NodeId {
    /// The absent-id sentinel (C++ `NONE`).
    pub const NONE: NodeId = NodeId(u32::MAX);
    /// The root id: always the first slot.
    pub const ROOT: NodeId = NodeId(0);

    /// An id for `index` (`index` must not be `u32::MAX`).
    pub const fn new(index: u32) -> Self {
        NodeId(index)
    }

    /// The raw index.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The index as `usize`, for slice indexing.
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Whether this is the `NONE` sentinel.
    pub const fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    /// Whether this id is present (not `NONE`).
    pub const fn is_some(self) -> bool {
        !self.is_none()
    }

    /// `Some(id)` for a present id, `None` for `NONE`.
    pub const fn into_option(self) -> Option<NodeId> {
        if self.is_none() { None } else { Some(self) }
    }

    /// Collapse an optional id into the `NONE`-sentinel representation.
    pub const fn from_option(id: Option<NodeId>) -> NodeId {
        match id {
            Some(id) => id,
            None => NodeId::NONE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NodeId;

    #[test]
    fn none_roundtrip() {
        assert!(NodeId::NONE.is_none());
        assert_eq!(NodeId::NONE.into_option(), None);
        assert_eq!(NodeId::from_option(None), NodeId::NONE);
        let id = NodeId::new(7);
        assert!(id.is_some());
        assert_eq!(id.into_option(), Some(id));
        assert_eq!(NodeId::from_option(Some(id)), id);
        assert_eq!(id.get(), 7);
        assert_eq!(id.index(), 7);
        assert_eq!(NodeId::default(), NodeId::NONE);
        assert_eq!(NodeId::ROOT.get(), 0);
    }
}
