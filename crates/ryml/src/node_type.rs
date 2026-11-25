//! Type and style bit flags, copied verbatim from C++ `node_type.hpp`.
//!
//! The raw `u32` bitset stays private behind this facade: invalid flag
//! combinations are unrepresentable at the API boundary, while the hot path
//! remains a plain integer compare. The `_val2key_` shift trick used by the
//! tree handler relies on `VALMASK_ >> 1 == KEYMASK_`, asserted in tests.

/// A bit mask of node type and style flags (C++ `NodeTypeBits`/`NodeType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NodeType(u32);

#[allow(non_upper_case_globals)]
impl NodeType {
    /// No node type or style is set.
    pub const NOTYPE: NodeType = NodeType(0);
    /// The scalar to the left of `:` in a map's member.
    pub const KEY: NodeType = NodeType(1 << 0);
    /// A scalar: has a scalar value, possibly empty. Leaf only.
    pub const VAL: NodeType = NodeType(1 << 1);
    /// A map: a parent of KEYVAL/KEYSEQ/KEYMAP nodes.
    pub const MAP: NodeType = NodeType(1 << 2);
    /// A seq: a parent of VAL/SEQ/MAP nodes.
    pub const SEQ: NodeType = NodeType(1 << 3);
    /// A document.
    pub const DOC: NodeType = NodeType(1 << 4);
    /// A stream: a seq of docs.
    pub const STREAM: NodeType = NodeType((1 << 5) | (1 << 3));
    /// A `*reference` key: the key references an `&anchor`.
    pub const KEYREF: NodeType = NodeType(1 << 6);
    /// A `*reference` val: the val references an `&anchor`.
    pub const VALREF: NodeType = NodeType(1 << 7);
    /// The key has an `&anchor`.
    pub const KEYANCH: NodeType = NodeType(1 << 8);
    /// The val has an `&anchor`.
    pub const VALANCH: NodeType = NodeType(1 << 9);
    /// The key has a tag.
    pub const KEYTAG: NodeType = NodeType(1 << 10);
    /// The val has a tag.
    pub const VALTAG: NodeType = NodeType(1 << 11);
    /// The key is null (e.g. `{ : b}` results in a null key).
    pub const KEYNIL: NodeType = NodeType(1 << 12);
    /// The val is null (e.g. `{a : }` results in a null val).
    pub const VALNIL: NodeType = NodeType(1 << 13);
    /// All the type bits.
    pub const TYMASK_: NodeType = NodeType((1 << 14) - 1);
    /// The key scalar was left unfiltered (`scalar_filtering(false)`).
    pub const KEY_UNFILT: NodeType = NodeType(1 << 14);
    /// The val scalar was left unfiltered (`scalar_filtering(false)`).
    pub const VAL_UNFILT: NodeType = NodeType(1 << 15);
    /// Single-line flow style: `[val1, val2]`, `{key1: val1}`.
    pub const FLOW_SL: NodeType = NodeType(1 << 16);
    /// Multi-line flow style, one element per line.
    pub const FLOW_ML1: NodeType = NodeType(1 << 17);
    /// Multi-line flow style, `max_cols`-wrapped, n elements per line.
    pub const FLOW_MLN: NodeType = NodeType(1 << 18);
    /// Spaces after comma in flow style (not for `FLOW_ML1`).
    pub const FLOW_SPC: NodeType = NodeType(1 << 19);
    /// Block style: `- val` seqs and `key: val` maps.
    pub const BLOCK: NodeType = NodeType(1 << 20);
    /// Key scalar is a multiline block literal `|`.
    pub const KEY_LITERAL: NodeType = NodeType(1 << 21);
    /// Val scalar is a multiline block literal `|`.
    pub const VAL_LITERAL: NodeType = NodeType(1 << 22);
    /// Key scalar is a multiline block folded `>`.
    pub const KEY_FOLDED: NodeType = NodeType(1 << 23);
    /// Val scalar is a multiline block folded `>`.
    pub const VAL_FOLDED: NodeType = NodeType(1 << 24);
    /// Key scalar is single quoted `'`.
    pub const KEY_SQUO: NodeType = NodeType(1 << 25);
    /// Val scalar is single quoted `'`.
    pub const VAL_SQUO: NodeType = NodeType(1 << 26);
    /// Key scalar is double quoted `"`.
    pub const KEY_DQUO: NodeType = NodeType(1 << 27);
    /// Val scalar is double quoted `"`.
    pub const VAL_DQUO: NodeType = NodeType(1 << 28);
    /// Key scalar is plain (unquoted, even when multiline).
    pub const KEY_PLAIN: NodeType = NodeType(1 << 29);
    /// Val scalar is plain (unquoted, even when multiline).
    pub const VAL_PLAIN: NodeType = NodeType(1 << 30);

    /// Mask of `KEY|VAL`.
    pub const KEYVAL: NodeType = NodeType((1 << 0) | (1 << 1));
    /// Mask of `KEY|SEQ`.
    pub const KEYSEQ: NodeType = NodeType((1 << 0) | (1 << 3));
    /// Mask of `KEY|MAP`.
    pub const KEYMAP: NodeType = NodeType((1 << 0) | (1 << 2));
    /// Mask of `DOC|MAP`.
    pub const DOCMAP: NodeType = NodeType((1 << 4) | (1 << 2));
    /// Mask of `DOC|SEQ`.
    pub const DOCSEQ: NodeType = NodeType((1 << 4) | (1 << 3));
    /// Mask of `DOC|VAL`.
    pub const DOCVAL: NodeType = NodeType((1 << 4) | (1 << 1));

    /// Mask of `KEY_LITERAL|VAL_LITERAL`.
    pub const SCALAR_LITERAL: NodeType = NodeType((1 << 21) | (1 << 22));
    /// Mask of `KEY_FOLDED|VAL_FOLDED`.
    pub const SCALAR_FOLDED: NodeType = NodeType((1 << 23) | (1 << 24));
    /// Mask of `KEY_SQUO|VAL_SQUO`.
    pub const SCALAR_SQUO: NodeType = NodeType((1 << 25) | (1 << 26));
    /// Mask of `KEY_DQUO|VAL_DQUO`.
    pub const SCALAR_DQUO: NodeType = NodeType((1 << 27) | (1 << 28));
    /// Mask of `KEY_PLAIN|VAL_PLAIN`.
    pub const SCALAR_PLAIN: NodeType = NodeType((1 << 29) | (1 << 30));
    /// Key style is one of `'">|`.
    pub const KEYQUO: NodeType = NodeType((1 << 25) | (1 << 27) | (1 << 23) | (1 << 21));
    /// Val style is one of `'">|`.
    pub const VALQUO: NodeType = NodeType((1 << 26) | (1 << 28) | (1 << 24) | (1 << 22));
    /// All the key scalar styles (not container styles).
    pub const KEY_STYLE: NodeType = NodeType(NodeType::KEYQUO.0 | (1 << 29));
    /// All the val scalar styles (not container styles).
    pub const VAL_STYLE: NodeType = NodeType(NodeType::VALQUO.0 | (1 << 30));
    /// All the key+val scalar styles.
    pub const SCALAR_STYLE: NodeType = NodeType(NodeType::KEY_STYLE.0 | NodeType::VAL_STYLE.0);
    /// Mask of `FLOW_ML1|FLOW_MLN`.
    pub const FLOW_MLX: NodeType = NodeType((1 << 17) | (1 << 18));
    /// All flow flags.
    pub const CONTAINER_STYLE_FLOW: NodeType =
        NodeType((1 << 16) | NodeType::FLOW_MLX.0 | (1 << 19));
    /// Alias to `BLOCK`.
    pub const CONTAINER_STYLE_BLOCK: NodeType = NodeType(1 << 20);
    /// All container style flags.
    pub const CONTAINER_STYLE: NodeType =
        NodeType(NodeType::CONTAINER_STYLE_FLOW.0 | NodeType::CONTAINER_STYLE_BLOCK.0);
    /// All style flags.
    pub const STYLE: NodeType = NodeType(NodeType::SCALAR_STYLE.0 | NodeType::CONTAINER_STYLE.0);
    /// Type+anchor+ref+tag bits relating to the key.
    pub const KEYMASK_: NodeType =
        NodeType((1 << 0) | NodeType::KEYQUO.0 | (1 << 8) | (1 << 6) | (1 << 10));
    /// Type+anchor+ref+tag bits relating to the val.
    pub const VALMASK_: NodeType =
        NodeType((1 << 1) | NodeType::VALQUO.0 | (1 << 9) | (1 << 7) | (1 << 11));

    /// The raw bitset (read-only).
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Convert value properties to key properties (C++ `_val2key_`).
    #[cfg_attr(not(feature = "alloc"), allow(dead_code))]
    pub(crate) const fn val_to_key(self) -> NodeType {
        let mut bits = (self.0 & (Self::VALMASK_.0 | Self::VAL_STYLE.0)) >> 1;
        bits &= !(Self::VALMASK_.0 | Self::VAL_STYLE.0);
        bits |= Self::KEY.0;
        if self.has_any(Self::VALNIL) {
            bits |= Self::KEYNIL.0;
        }
        NodeType(bits)
    }

    /// Whether any bit of `t` is set.
    pub const fn has_any(self, t: NodeType) -> bool {
        (self.0 & t.0) != 0
    }

    /// Whether every bit of `t` is set.
    pub const fn has_all(self, t: NodeType) -> bool {
        (self.0 & t.0) == t.0
    }

    /// Whether no bit of `t` is set.
    pub const fn has_none(self, t: NodeType) -> bool {
        (self.0 & t.0) == 0
    }

    /// Replace the bits with `t`.
    pub fn set(&mut self, t: NodeType) {
        self.0 = t.0;
    }

    /// Add the bits of `t`.
    pub fn add(&mut self, t: NodeType) {
        self.0 |= t.0;
    }

    /// Remove the bits of `t`.
    pub fn rem(&mut self, t: NodeType) {
        self.0 &= !t.0;
    }

    /// Add `bits_to_add` and remove `bits_to_remove` in one pass.
    pub fn addrem(&mut self, bits_to_add: NodeType, bits_to_remove: NodeType) {
        self.0 |= bits_to_add.0;
        self.0 &= !bits_to_remove.0;
    }

    /// Reset to `NOTYPE`.
    pub fn clear(&mut self) {
        self.0 = Self::NOTYPE.0;
    }

    /// Whether no type or style is set.
    pub const fn is_notype(self) -> bool {
        self.0 == Self::NOTYPE.0
    }
    /// Whether this is a stream (`STREAM` fully present).
    pub const fn is_stream(self) -> bool {
        (self.0 & Self::STREAM.0) == Self::STREAM.0
    }
    /// Whether the `DOC` bit is set.
    pub const fn is_doc(self) -> bool {
        self.has_any(Self::DOC)
    }
    /// Whether this is a map, seq or stream.
    pub const fn is_container(self) -> bool {
        self.has_any(NodeType(
            NodeType::MAP.0 | NodeType::SEQ.0 | NodeType::STREAM.0,
        ))
    }
    /// Whether the `MAP` bit is set.
    pub const fn is_map(self) -> bool {
        self.has_any(Self::MAP)
    }
    /// Whether the `SEQ` bit is set.
    pub const fn is_seq(self) -> bool {
        self.has_any(Self::SEQ)
    }
    /// Whether the `KEY` bit is set.
    pub const fn has_key(self) -> bool {
        self.has_any(Self::KEY)
    }
    /// Whether the `VAL` bit is set.
    pub const fn has_val(self) -> bool {
        self.has_any(Self::VAL)
    }
    /// Whether this is a val but not a key.
    pub const fn is_val(self) -> bool {
        (self.0 & Self::KEYVAL.0) == Self::VAL.0
    }
    /// Whether both key and val bits are set.
    pub const fn is_keyval(self) -> bool {
        (self.0 & Self::KEYVAL.0) == Self::KEYVAL.0
    }
    /// Whether the key is null.
    pub const fn key_is_null(self) -> bool {
        self.has_any(Self::KEYNIL)
    }
    /// Whether the val is null.
    pub const fn val_is_null(self) -> bool {
        self.has_any(Self::VALNIL)
    }
    /// Whether the key has a tag.
    pub const fn has_key_tag(self) -> bool {
        self.has_any(Self::KEYTAG)
    }
    /// Whether the val has a tag.
    pub const fn has_val_tag(self) -> bool {
        self.has_any(Self::VALTAG)
    }
    /// Whether the key has an anchor.
    pub const fn has_key_anchor(self) -> bool {
        self.has_any(Self::KEYANCH)
    }
    /// Whether the val has an anchor.
    pub const fn has_val_anchor(self) -> bool {
        self.has_any(Self::VALANCH)
    }
    /// Whether key or val has an anchor.
    pub const fn has_anchor(self) -> bool {
        self.has_any(NodeType(NodeType::KEYANCH.0 | NodeType::VALANCH.0))
    }
    /// Whether the key is a reference.
    pub const fn is_key_ref(self) -> bool {
        self.has_any(Self::KEYREF)
    }
    /// Whether the val is a reference.
    pub const fn is_val_ref(self) -> bool {
        self.has_any(Self::VALREF)
    }
    /// Whether key or val is a reference.
    pub const fn is_ref(self) -> bool {
        self.has_any(NodeType(NodeType::KEYREF.0 | NodeType::VALREF.0))
    }
    /// Whether the key scalar was left unfiltered.
    pub const fn is_key_unfiltered(self) -> bool {
        self.has_any(Self::KEY_UNFILT)
    }
    /// Whether the val scalar was left unfiltered.
    pub const fn is_val_unfiltered(self) -> bool {
        self.has_any(Self::VAL_UNFILT)
    }

    /// Whether any container style is set.
    pub const fn is_container_styled(self) -> bool {
        self.has_any(Self::CONTAINER_STYLE)
    }
    /// Whether the container style is block.
    pub const fn is_block(self) -> bool {
        self.has_any(Self::BLOCK)
    }
    /// Whether the container style is single-line flow.
    pub const fn is_flow_sl(self) -> bool {
        self.has_any(Self::FLOW_SL)
    }
    /// Whether the container style is multi-line flow, one per line.
    pub const fn is_flow_ml1(self) -> bool {
        self.has_any(Self::FLOW_ML1)
    }
    /// Whether the container style is multi-line flow, n per line.
    pub const fn is_flow_mln(self) -> bool {
        self.has_any(Self::FLOW_MLN)
    }
    /// Whether the container style is any multi-line flow.
    pub const fn is_flow_mlx(self) -> bool {
        self.has_any(Self::FLOW_MLX)
    }
    /// Whether the container style is any flow.
    pub const fn is_flow(self) -> bool {
        self.has_any(NodeType(
            NodeType::FLOW_ML1.0 | NodeType::FLOW_MLN.0 | NodeType::FLOW_SL.0,
        ))
    }
    /// Whether flow style uses spaces after commas.
    pub const fn has_flow_space(self) -> bool {
        self.has_any(Self::FLOW_SPC)
    }
    /// Whether any key scalar style is set.
    pub const fn is_key_styled(self) -> bool {
        self.has_any(Self::KEY_STYLE)
    }
    /// Whether any val scalar style is set.
    pub const fn is_val_styled(self) -> bool {
        self.has_any(Self::VAL_STYLE)
    }
    /// Whether the key scalar is a block literal.
    pub const fn is_key_literal(self) -> bool {
        self.has_any(Self::KEY_LITERAL)
    }
    /// Whether the val scalar is a block literal.
    pub const fn is_val_literal(self) -> bool {
        self.has_any(Self::VAL_LITERAL)
    }
    /// Whether the key scalar is block folded.
    pub const fn is_key_folded(self) -> bool {
        self.has_any(Self::KEY_FOLDED)
    }
    /// Whether the val scalar is block folded.
    pub const fn is_val_folded(self) -> bool {
        self.has_any(Self::VAL_FOLDED)
    }
    /// Whether the key scalar is single quoted.
    pub const fn is_key_squo(self) -> bool {
        self.has_any(Self::KEY_SQUO)
    }
    /// Whether the val scalar is single quoted.
    pub const fn is_val_squo(self) -> bool {
        self.has_any(Self::VAL_SQUO)
    }
    /// Whether the key scalar is double quoted.
    pub const fn is_key_dquo(self) -> bool {
        self.has_any(Self::KEY_DQUO)
    }
    /// Whether the val scalar is double quoted.
    pub const fn is_val_dquo(self) -> bool {
        self.has_any(Self::VAL_DQUO)
    }
    /// Whether the key scalar is plain.
    pub const fn is_key_plain(self) -> bool {
        self.has_any(Self::KEY_PLAIN)
    }
    /// Whether the val scalar is plain.
    pub const fn is_val_plain(self) -> bool {
        self.has_any(Self::VAL_PLAIN)
    }
    /// Whether the key scalar is quoted (`'` or `"`).
    pub const fn is_key_quoted(self) -> bool {
        self.has_any(Self::KEYQUO)
    }
    /// Whether the val scalar is quoted (`'` or `"`).
    pub const fn is_val_quoted(self) -> bool {
        self.has_any(Self::VALQUO)
    }
    /// Whether key or val scalar is quoted.
    pub const fn is_quoted(self) -> bool {
        self.has_any(NodeType(NodeType::KEYQUO.0 | NodeType::VALQUO.0))
    }

    /// The key scalar style bits.
    pub const fn key_style(self) -> NodeType {
        NodeType(self.0 & Self::KEY_STYLE.0)
    }

    /// The val scalar style bits.
    pub const fn val_style(self) -> NodeType {
        NodeType(self.0 & Self::VAL_STYLE.0)
    }

    /// Replace the container style with `style` (masked to style bits).
    pub fn set_container_style(&mut self, style: NodeType) {
        self.0 = (style.0 & Self::CONTAINER_STYLE.0) | (self.0 & !Self::CONTAINER_STYLE.0);
    }

    /// Replace the key scalar style with `style` (masked to key style bits).
    pub fn set_key_style(&mut self, style: NodeType) {
        self.0 = (style.0 & Self::KEY_STYLE.0) | (self.0 & !Self::KEY_STYLE.0);
    }

    /// Replace the val scalar style with `style` (masked to val style bits).
    pub fn set_val_style(&mut self, style: NodeType) {
        self.0 = (style.0 & Self::VAL_STYLE.0) | (self.0 & !Self::VAL_STYLE.0);
    }

    /// Remove all style bits.
    pub fn clear_style(&mut self) {
        self.0 &= !Self::STYLE.0;
    }
}

// C++ `type_bits` is an integer, so bitwise operators are part of its API.
impl core::ops::BitOr for NodeType {
    type Output = NodeType;
    #[inline(always)]
    fn bitor(self, rhs: NodeType) -> NodeType {
        NodeType(self.0 | rhs.0)
    }
}

impl core::ops::BitOrAssign for NodeType {
    #[inline(always)]
    fn bitor_assign(&mut self, rhs: NodeType) {
        self.0 |= rhs.0;
    }
}

impl core::ops::BitAnd for NodeType {
    type Output = NodeType;
    #[inline(always)]
    fn bitand(self, rhs: NodeType) -> NodeType {
        NodeType(self.0 & rhs.0)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::NodeType;

    /// Every constant with its value from C++ `node_type.hpp`, so a
    /// transcription slip in any bit position fails here.
    #[test]
    fn bits_match_cpp_header() {
        let table: [(NodeType, u32); 51] = [
            (NodeType::NOTYPE, 0x0000_0000),
            (NodeType::KEY, 0x0000_0001),
            (NodeType::VAL, 0x0000_0002),
            (NodeType::MAP, 0x0000_0004),
            (NodeType::SEQ, 0x0000_0008),
            (NodeType::DOC, 0x0000_0010),
            (NodeType::STREAM, 0x0000_0028),
            (NodeType::KEYREF, 0x0000_0040),
            (NodeType::VALREF, 0x0000_0080),
            (NodeType::KEYANCH, 0x0000_0100),
            (NodeType::VALANCH, 0x0000_0200),
            (NodeType::KEYTAG, 0x0000_0400),
            (NodeType::VALTAG, 0x0000_0800),
            (NodeType::KEYNIL, 0x0000_1000),
            (NodeType::VALNIL, 0x0000_2000),
            (NodeType::TYMASK_, 0x0000_3fff),
            (NodeType::KEY_UNFILT, 0x0000_4000),
            (NodeType::VAL_UNFILT, 0x0000_8000),
            (NodeType::FLOW_SL, 0x0001_0000),
            (NodeType::FLOW_ML1, 0x0002_0000),
            (NodeType::FLOW_MLN, 0x0004_0000),
            (NodeType::FLOW_SPC, 0x0008_0000),
            (NodeType::BLOCK, 0x0010_0000),
            (NodeType::KEY_LITERAL, 0x0020_0000),
            (NodeType::VAL_LITERAL, 0x0040_0000),
            (NodeType::KEY_FOLDED, 0x0080_0000),
            (NodeType::VAL_FOLDED, 0x0100_0000),
            (NodeType::KEY_SQUO, 0x0200_0000),
            (NodeType::VAL_SQUO, 0x0400_0000),
            (NodeType::KEY_DQUO, 0x0800_0000),
            (NodeType::VAL_DQUO, 0x1000_0000),
            (NodeType::KEY_PLAIN, 0x2000_0000),
            (NodeType::VAL_PLAIN, 0x4000_0000),
            (NodeType::KEYVAL, 0x0000_0003),
            (NodeType::KEYSEQ, 0x0000_0009),
            (NodeType::KEYMAP, 0x0000_0005),
            (NodeType::DOCMAP, 0x0000_0014),
            (NodeType::DOCSEQ, 0x0000_0018),
            (NodeType::DOCVAL, 0x0000_0012),
            (NodeType::SCALAR_LITERAL, 0x0060_0000),
            (NodeType::SCALAR_FOLDED, 0x0180_0000),
            (NodeType::SCALAR_SQUO, 0x0600_0000),
            (NodeType::SCALAR_DQUO, 0x1800_0000),
            (NodeType::SCALAR_PLAIN, 0x6000_0000),
            (NodeType::KEYQUO, 0x0aa0_0000),
            (NodeType::VALQUO, 0x1540_0000),
            (NodeType::KEY_STYLE, 0x2aa0_0000),
            (NodeType::VAL_STYLE, 0x5540_0000),
            (NodeType::SCALAR_STYLE, 0x7fe0_0000),
            (NodeType::KEYMASK_, 0x0aa0_0541),
            (NodeType::VALMASK_, 0x1540_0a82),
        ];
        for (ty, expected) in table {
            assert_eq!(ty.bits(), expected);
        }
    }

    /// Remaining masks, including the shift relation the tree handler needs.
    #[test]
    fn mask_relations() {
        assert_eq!(NodeType::VALMASK_.bits() >> 1, NodeType::KEYMASK_.bits());
        assert_eq!(
            NodeType::FLOW_MLX.bits(),
            NodeType::FLOW_ML1.bits() | NodeType::FLOW_MLN.bits()
        );
        assert_eq!(
            NodeType::CONTAINER_STYLE.bits(),
            NodeType::CONTAINER_STYLE_FLOW.bits() | NodeType::CONTAINER_STYLE_BLOCK.bits()
        );
        assert_eq!(
            NodeType::STYLE.bits(),
            NodeType::SCALAR_STYLE.bits() | NodeType::CONTAINER_STYLE.bits()
        );
        assert_eq!(NodeType::STYLE.bits(), 0x7fff_0000);
    }

    #[test]
    fn type_predicates() {
        let mut t = NodeType::KEYMAP;
        assert!(t.is_container() && t.is_map() && t.has_key());
        assert!(!t.is_val() && !t.is_seq() && !t.is_doc());
        t.set(NodeType::MAP);
        t.add(NodeType::DOC);
        assert!(t.is_doc());
        assert_eq!(t.bits(), NodeType::DOCMAP.bits());
        assert!(NodeType::STREAM.is_stream() && NodeType::STREAM.is_seq());
        t.set(NodeType::VAL);
        assert!(t.is_val() && !t.is_keyval());
        t.add(NodeType::KEY);
        assert!(t.is_keyval());
        t.rem(NodeType::KEY);
        assert!(t.is_val());
        t.addrem(NodeType::KEY, NodeType::VAL);
        assert!(t.has_key() && !t.has_val());
        t.clear();
        assert!(t.is_notype());
    }

    #[test]
    fn special_flag_predicates() {
        let t = NodeType::VALNIL;
        assert!(t.val_is_null() && !t.key_is_null());
        let t = NodeType::KEYNIL;
        assert!(t.key_is_null());
        let t = NodeType::VALANCH;
        assert!(t.has_val_anchor() && t.has_anchor() && !t.has_key_anchor());
        let t = NodeType::KEYREF;
        assert!(t.is_key_ref() && t.is_ref() && !t.is_val_ref());
        let t = NodeType::VALTAG;
        assert!(t.has_val_tag() && !t.has_key_tag());
        let t = NodeType::KEY_UNFILT;
        assert!(t.is_key_unfiltered() && !t.is_val_unfiltered());
    }

    #[test]
    fn style_predicates_and_setters() {
        let mut t = NodeType::VAL;
        t.set_val_style(NodeType::VAL_DQUO);
        assert!(t.is_val_dquo() && t.is_val_quoted() && t.is_val_styled());
        assert_eq!(t.val_style().bits(), NodeType::VAL_DQUO.bits());
        t.set_val_style(NodeType::VAL_PLAIN);
        assert!(t.is_val_plain() && !t.is_val_dquo());
        t.add(NodeType::KEY);
        t.set_key_style(NodeType::KEY_SQUO);
        assert!(t.is_key_squo() && t.is_key_quoted() && t.is_quoted());
        t.set(NodeType::MAP);
        t.set_container_style(NodeType::FLOW_SL);
        assert!(t.is_flow_sl() && t.is_flow() && t.is_container_styled() && !t.is_block());
        t.set_container_style(NodeType::BLOCK);
        assert!(t.is_block() && !t.is_flow());
        t.set_container_style(NodeType::FLOW_MLN);
        t.add(NodeType::FLOW_SPC);
        assert!(t.is_flow_mln() && t.is_flow_mlx() && t.has_flow_space());
        t.clear_style();
        assert!(!t.is_container_styled());
        assert_eq!(t.bits(), NodeType::MAP.bits());
    }
}
