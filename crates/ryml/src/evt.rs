//! Integer event bits — the public event vocabulary of the parser.
//!
//! The parser emits a flat array of `i32` slots. A flag-only event takes one
//! slot; a string-bearing event takes three (`bits, offset, length`). String
//! offsets index the source buffer or the arena.

/// Integer event bits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(transparent)]
pub struct Evt(pub i32);

#[allow(non_upper_case_globals)]
impl Evt {
    /// YAML structure flags
    /// as key
    pub const KEY: Evt = Evt(1 << 0);
    /// as value
    pub const VAL: Evt = Evt(1 << 1);
    /// scope: begin
    pub const BEG: Evt = Evt(1 << 2);
    /// scope: end
    pub const END: Evt = Evt(1 << 3);
    /// scope: seq
    pub const SEQ: Evt = Evt(1 << 4);
    /// scope: map
    pub const MAP: Evt = Evt(1 << 5);
    /// scope: doc
    pub const DOC: Evt = Evt(1 << 6);
    /// scope: stream
    pub const STRM: Evt = Evt(1 << 7);
    /// begin seq
    pub const BSEQ: Evt = Evt((1 << 2) | (1 << 4));
    /// end seq
    pub const ESEQ: Evt = Evt((1 << 3) | (1 << 4));
    /// begin map
    pub const BMAP: Evt = Evt((1 << 2) | (1 << 5));
    /// end map
    pub const EMAP: Evt = Evt((1 << 3) | (1 << 5));
    /// begin doc
    pub const BDOC: Evt = Evt((1 << 2) | (1 << 6));
    /// end doc
    pub const EDOC: Evt = Evt((1 << 3) | (1 << 6));
    /// begin stream
    pub const BSTR: Evt = Evt((1 << 2) | (1 << 7));
    /// end stream
    pub const ESTR: Evt = Evt((1 << 3) | (1 << 7));

    /// scalar
    pub const SCLR: Evt = Evt(1 << 8);
    /// alias: *anchor
    pub const ALIA: Evt = Evt(1 << 9);
    /// &anchor
    pub const ANCH: Evt = Evt(1 << 10);
    /// !tag
    pub const TAG: Evt = Evt(1 << 11);
    /// `\%YAML <version>`
    pub const YAML: Evt = Evt(1 << 12);
    /// `\%TAG <handle> ........`
    pub const TAGH: Evt = Evt(1 << 13);
    /// `\%TAG ........ <prefix>`
    pub const TAGP: Evt = Evt(1 << 14);

    /// scalar: plain
    pub const PLAI: Evt = Evt(1 << 15);
    /// scalar: single-quoted (')
    pub const SQUO: Evt = Evt(1 << 16);
    /// scalar: double-quoted (")
    pub const DQUO: Evt = Evt(1 << 17);
    /// scalar: block literal (|)
    pub const LITL: Evt = Evt(1 << 18);
    /// scalar: block folded (>)
    pub const FOLD: Evt = Evt(1 << 19);

    /// scalar: unfiltered
    pub const UNFL: Evt = Evt(1 << 20);

    /// container flow style; doc explicit mark
    pub const FLOW: Evt = Evt(1 << 21);
    /// alias for use with docs
    pub const EXPL: Evt = Evt(1 << 21);

    /// mask of all events that encode a string following the event.
    pub const WSTR: Evt =
        Evt((1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12) | (1 << 13) | (1 << 14));

    /// the string was placed in the arena (implies [`Evt::WSTR`]).
    pub const AREN: Evt = Evt(1 << 22);

    /// resolved reference: followed by two extra ints.
    pub const RREF: Evt = Evt(1 << 23);

    /// reserved
    pub const JUMP: Evt = Evt(1 << 24);

    /// reserved
    pub const QWRD: Evt = Evt(1 << 25);

    /// the previous event is followed by two extra ints (look-back).
    pub const PEX2: Evt = Evt(1 << 26);

    /// mask of all events followed by two extra integers.
    pub const EXT2: Evt =
        Evt(
            ((1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12) | (1 << 13) | (1 << 14))
                | (1 << 23)
                | (1 << 24),
        );

    /// flow collection on a single line
    pub const FSL: Evt = Evt(1 << 27);
    /// multi-line flow collection
    pub const FML1: Evt = Evt(1 << 28);
    /// multi-line flow collection
    pub const FMLN: Evt = Evt(1 << 29);
    /// any multi-line flow style (FML1 | FMLN)
    pub const FMLX: Evt = Evt((1 << 28) | (1 << 29));
    /// flow container emits spaces after commas
    pub const FSPC: Evt = Evt(1 << 30);
}

impl Evt {
    /// Whether every bit of `bits` is set.
    #[inline(always)]
    pub fn has_all(self, bits: Evt) -> bool {
        (self.0 & bits.0) == bits.0
    }
    /// Whether any bit of `bits` is set.
    #[inline(always)]
    pub fn has_any(self, bits: Evt) -> bool {
        (self.0 & bits.0) != 0
    }
    /// Whether no bit of `bits` is set.
    #[inline(always)]
    pub fn has_none(self, bits: Evt) -> bool {
        (self.0 & bits.0) == 0
    }
    /// The union of both bit sets.
    #[inline(always)]
    pub fn or(self, bits: Evt) -> Evt {
        Evt(self.0 | bits.0)
    }
    /// The intersection of both bit sets.
    #[inline(always)]
    pub fn and(self, bits: Evt) -> Evt {
        Evt(self.0 & bits.0)
    }
    /// This bit set with `bits` removed.
    #[inline(always)]
    pub fn without(self, bits: Evt) -> Evt {
        Evt(self.0 & !bits.0)
    }
}

impl core::ops::BitOr for Evt {
    type Output = Evt;
    #[inline(always)]
    fn bitor(self, rhs: Evt) -> Evt {
        Evt(self.0 | rhs.0)
    }
}

impl core::ops::BitOrAssign for Evt {
    #[inline(always)]
    fn bitor_assign(&mut self, rhs: Evt) {
        self.0 |= rhs.0
    }
}

impl core::ops::BitAnd for Evt {
    type Output = Evt;
    #[inline(always)]
    fn bitand(self, rhs: Evt) -> Evt {
        Evt(self.0 & rhs.0)
    }
}

/// Forward step in the flat event array: 3 slots for string/reference events,
/// else 1.
#[inline(always)]
pub fn nextstep(bits: Evt) -> i32 {
    if bits.has_any(Evt::EXT2) { 3 } else { 1 }
}

/// Backward step.
#[inline(always)]
pub fn prevstep(bits: Evt) -> i32 {
    if bits.has_any(Evt::PEX2) { 3 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_values_match_cpp() {
        assert_eq!(Evt::KEY.0, 1 << 0);
        assert_eq!(Evt::VAL.0, 1 << 1);
        assert_eq!(Evt::BSEQ.0, 0x14);
        assert_eq!(Evt::ESEQ.0, 0x18);
        assert_eq!(Evt::BMAP.0, 0x24);
        assert_eq!(Evt::EMAP.0, 0x28);
        assert_eq!(Evt::BDOC.0, 0x44);
        assert_eq!(Evt::EDOC.0, 0x48);
        assert_eq!(Evt::BSTR.0, 0x84);
        assert_eq!(Evt::ESTR.0, 0x88);
        assert_eq!(Evt::SCLR.0, 1 << 8);
        assert_eq!(Evt::AREN.0, 1 << 22);
        assert_eq!(Evt::PEX2.0, 1 << 26);
        assert_eq!(Evt::FSPC.0, 1 << 30);
        assert_eq!(Evt::WSTR.0, 0x7f00);
        assert_eq!(nextstep(Evt::VAL | Evt::SCLR | Evt::PLAI), 3);
        assert_eq!(nextstep(Evt::BSEQ), 1);
        assert_eq!(prevstep(Evt::PEX2 | Evt::BSEQ), 3);
    }
}
