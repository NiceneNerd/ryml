//! Error types shared by every tier.

use core::fmt;

/// The resource whose caller- or allocator-provided capacity was exhausted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// The node array.
    Nodes,
    /// The tree arena.
    Arena,
    /// The source-location newline table.
    Locations,
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Resource::Nodes => f.write_str("nodes"),
            Resource::Arena => f.write_str("arena"),
            Resource::Locations => f.write_str("locations"),
        }
    }
}

/// A storage capacity was insufficient for the requested operation.
///
/// In the fixed (no-alloc) backends this is the routine failure mode: the
/// caller sizes the buffers, and `required` reports how much was needed at
/// the point of failure. Growable backends report it only when an allocation
/// fails or the `u32` index ceiling is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacityError {
    /// The resource that ran out.
    pub resource: Resource,
    /// The capacity required at the point of failure, when known.
    pub required: Option<usize>,
}

impl CapacityError {
    pub(crate) fn nodes(required: usize) -> Self {
        CapacityError {
            resource: Resource::Nodes,
            required: Some(required),
        }
    }

    pub(crate) fn arena(required: usize) -> Self {
        CapacityError {
            resource: Resource::Arena,
            required: Some(required),
        }
    }

    #[cfg(feature = "alloc")]
    pub(crate) fn locations(required: usize) -> Self {
        CapacityError {
            resource: Resource::Locations,
            required: Some(required),
        }
    }
}

impl fmt::Display for CapacityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "insufficient {} capacity", self.resource)?;
        if let Some(required) = self.required {
            write!(f, ": {required} required")?;
        }
        Ok(())
    }
}

impl core::error::Error for CapacityError {}
