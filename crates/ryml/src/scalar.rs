//! Key/value scalar storage: three optional spans, mirroring `NodeScalar`.

use crate::span::Span;

/// The tag, scalar and anchor views of one side (key or val) of a node.
///
/// `None` and `Some(empty)` are distinct states, matching ryml's null view
/// versus present-but-empty view (`NodeScalar::clear()` versus an
/// empty-but-set scalar).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scalar {
    tag: Option<Span>,
    scalar: Option<Span>,
    anchor: Option<Span>,
}

impl Scalar {
    /// The tag span, if a tag is set.
    pub fn tag(&self) -> Option<Span> {
        self.tag
    }

    /// The scalar span, if the scalar is set (possibly empty).
    pub fn get(&self) -> Option<Span> {
        self.scalar
    }

    /// The anchor span, if an anchor is set.
    pub fn anchor(&self) -> Option<Span> {
        self.anchor
    }

    /// Set the tag span (`None` clears it).
    pub fn set_tag(&mut self, tag: Option<Span>) {
        self.tag = tag;
    }

    /// Set the scalar span (`None` clears it).
    pub fn set(&mut self, scalar: Option<Span>) {
        self.scalar = scalar;
    }

    /// Set the anchor span (`None` clears it).
    pub fn set_anchor(&mut self, anchor: Option<Span>) {
        self.anchor = anchor;
    }

    /// Reset all three views to unset, like `NodeScalar::clear()`.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::Scalar;
    use crate::span::Span;

    #[test]
    fn null_vs_empty() {
        let mut s = Scalar::default();
        assert_eq!(s.get(), None);
        s.set(Some(Span::source(0, 0)));
        assert_ne!(s.get(), None);
        assert_eq!(s.get().map(|sp| sp.is_empty()), Some(true));
        s.clear();
        assert_eq!(s.get(), None);
        assert_eq!(s.tag(), None);
        assert_eq!(s.anchor(), None);
    }

    #[test]
    fn views_are_independent() {
        let mut s = Scalar::default();
        s.set_tag(Some(Span::source(0, 2)));
        s.set(Some(Span::arena(4, 3)));
        s.set_anchor(Some(Span::source(6, 1)));
        assert_eq!(s.tag().map(|sp| sp.start()), Some(0));
        assert_eq!(s.get().map(|sp| sp.start()), Some(4));
        assert_eq!(s.anchor().map(|sp| sp.len()), Some(1));
    }
}
