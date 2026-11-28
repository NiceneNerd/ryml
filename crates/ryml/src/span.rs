//! Byte spans: offsets, not pointers. Resolved to slices only on access.
//!
//! A span addresses bytes in a buffer: which buffer, where it starts,
//! how long it is. No pointers or references — just numbers that stay valid
//! even when the underlying buffer grows.

/// Which buffer a [`Span`] addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Origin {
    /// The parse source (caller buffer, or the tree-owned source copy).
    Source,
    /// The tree arena (filtered or extended scalars).
    Arena,
}

/// A `(origin, start, len)` triple addressing bytes in the source or arena.
///
/// Offsets survive buffer growth. The layout is 12 bytes, and `Option<Span>`
/// is also 12: the discriminant lives in `Span`'s padding bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    origin: Origin,
    start: u32,
    len: u32,
}

impl Span {
    /// A span over `len` bytes starting at `start` in `origin`.
    pub const fn new(origin: Origin, start: u32, len: u32) -> Self {
        Span { origin, start, len }
    }

    /// A span into the source buffer.
    pub const fn source(start: u32, len: u32) -> Self {
        Span::new(Origin::Source, start, len)
    }

    /// A span into the arena.
    pub const fn arena(start: u32, len: u32) -> Self {
        Span::new(Origin::Arena, start, len)
    }

    /// The addressed buffer.
    pub const fn origin(self) -> Origin {
        self.origin
    }

    /// The byte offset within the origin buffer.
    pub const fn start(self) -> u32 {
        self.start
    }

    /// The length in bytes.
    pub const fn len(self) -> u32 {
        self.len
    }

    /// Whether the span covers zero bytes. An empty span is still present;
    /// absence is `Option<Span>::None`.
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Resolve against the two candidate buffers.
    ///
    /// Returns `None` when the span is out of bounds for its origin buffer,
    /// never panics.
    pub fn resolve<'a>(self, source: &'a [u8], arena: &'a [u8]) -> Option<&'a [u8]> {
        let buf = match self.origin {
            Origin::Source => source,
            Origin::Arena => arena,
        };
        let start = self.start as usize;
        let end = start.checked_add(self.len as usize)?;
        buf.get(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, Span};

    #[test]
    fn layout_baseline() {
        assert_eq!(core::mem::size_of::<Span>(), 12);
        assert_eq!(core::mem::size_of::<Option<Span>>(), 12);
    }

    #[test]
    fn resolve_selects_origin() {
        let source = b"source-bytes";
        let arena = b"arena-bytes";
        let s = Span::source(1, 5);
        assert_eq!(s.resolve(source, arena), Some(&b"ource"[..]));
        let a = Span::arena(0, 5);
        assert_eq!(a.resolve(source, arena), Some(&b"arena"[..]));
        assert_eq!(s.origin(), Origin::Source);
        assert_eq!(a.origin(), Origin::Arena);
    }

    #[test]
    fn resolve_bounds_and_empty() {
        let buf = b"abc";
        assert_eq!(Span::source(1, 3).resolve(buf, buf), None);
        assert_eq!(Span::source(3, 0).resolve(buf, buf), Some(&b""[..]));
        assert_eq!(Span::source(u32::MAX, 2).resolve(buf, buf), None);
        let empty = Span::arena(0, 0);
        assert!(empty.is_empty());
        assert_eq!(empty.resolve(buf, buf), Some(&b""[..]));
    }
}
