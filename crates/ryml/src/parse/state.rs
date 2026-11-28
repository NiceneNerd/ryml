//! Parser state: source views, line contents, position, flags and the state
//! stack.
//!
//! Tracks where the parser is in the source: current line, column, offset,
//! and which container or scalar style is active.

use crate::{NodeId, NodeType};

/// `npos` for offsets/lengths.
pub const NPOS: usize = usize::MAX;

/// A view into a buffer: byte offset + length. This is the Rust stand-in for
/// C++ `substr`/`csubstr` — but unlike C++ it never carries a pointer, so
/// buffer reallocation cannot invalidate it. Byte access goes through the
/// buffer explicitly: `sub.begins_with(src, "...")`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sub {
    /// Byte offset of the view in its buffer.
    pub off: usize,
    /// Length of the view in bytes.
    pub len: usize,
}

impl Sub {
    /// Create a view from a byte offset and length.
    #[inline(always)]
    pub const fn new(off: usize, len: usize) -> Sub {
        Sub { off, len }
    }
    /// Create an empty view at offset zero.
    #[inline(always)]
    pub const fn empty() -> Sub {
        Sub { off: 0, len: 0 }
    }
    /// Return the absolute byte offset one past the end of the view.
    #[inline(always)]
    pub const fn end(&self) -> usize {
        self.off + self.len
    }
    /// Return whether the view contains no bytes.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Return the suffix starting at `start`, clamped to the view length.
    #[inline(always)]
    pub fn sub(&self, start: usize) -> Sub {
        // C++ substr::sub clamps; callers rely on this (e.g. _line_progressed)
        let start = start.min(self.len);
        Sub {
            off: self.off + start,
            len: self.len - start,
        }
    }
    /// Return at most `len` bytes starting at `start`, with both bounds clamped.
    #[inline(always)]
    pub fn sub_len(&self, start: usize, len: usize) -> Sub {
        let start = start.min(self.len);
        let len = len.min(self.len - start);
        Sub {
            off: self.off + start,
            len,
        }
    }
    /// Return the prefix of at most `len` bytes.
    #[inline(always)]
    pub fn first(&self, len: usize) -> Sub {
        Sub {
            off: self.off,
            len: len.min(self.len),
        }
    }
    /// Return the suffix of at most `len` bytes.
    #[inline(always)]
    pub fn last(&self, len: usize) -> Sub {
        let len = len.min(self.len);
        Sub {
            off: self.off + self.len - len,
            len,
        }
    }
    /// Return the half-open relative range `[start, end)`, clamped to the view.
    #[inline(always)]
    pub fn range(&self, start: usize, end: usize) -> Sub {
        let start = start.min(self.len);
        let end = end.min(self.len);
        let end = end.max(start);
        Sub {
            off: self.off + start,
            len: end - start,
        }
    }
    /// Return the prefix before `pos`, optionally including the byte at `pos`.
    #[inline(always)]
    pub fn left_of(&self, pos: usize, include_pos: bool) -> Sub {
        let pos = pos.min(self.len);
        let len = if include_pos { pos + 1 } else { pos };
        Sub {
            off: self.off,
            len: len.min(self.len),
        }
    }
    /// Return the suffix after `pos`, optionally starting with the byte at `pos`.
    #[inline(always)]
    pub fn right_of(&self, pos: usize, include_pos: bool) -> Sub {
        let pos = pos.min(self.len);
        let start = if include_pos { pos } else { pos + 1 };
        self.sub(start)
    }
    /// Borrow the bytes of this view from `buf`.
    #[inline(always)]
    pub fn bytes<'a>(&self, buf: &'a [u8]) -> &'a [u8] {
        &buf[self.off..self.off + self.len]
    }
    /// Return whether the view starts with `pat`.
    #[inline(always)]
    pub fn begins_with(&self, buf: &[u8], pat: &str) -> bool {
        let p = pat.as_bytes();
        self.len >= p.len() && &buf[self.off..self.off + p.len()] == p
    }
    /// Return whether the first byte is one of `chars`.
    #[inline(always)]
    pub fn begins_with_any(&self, buf: &[u8], chars: &str) -> bool {
        if self.len == 0 {
            return false;
        }
        chars.as_bytes().contains(&buf[self.off])
    }
    /// Return whether the first byte equals `c`.
    #[inline(always)]
    pub fn begins_with_char(&self, buf: &[u8], c: u8) -> bool {
        self.len > 0 && buf[self.off] == c
    }
    /// Return the relative offset of the first byte not in `chars`, or [`NPOS`].
    #[inline(always)]
    pub fn first_not_of(&self, buf: &[u8], chars: &str) -> usize {
        let cs = chars.as_bytes();
        let b = self.bytes(buf);
        if cs.len() == 1 {
            // Leading whitespace is normally short; avoid setting up a SWAR
            // scan for the common zero-or-one-byte case.
            let c = cs[0];
            return b.iter().position(|&x| x != c).unwrap_or(NPOS);
        }
        b.iter().position(|&c| !cs.contains(&c)).unwrap_or(NPOS)
    }
    /// Return the relative offset of the last byte not in `chars`, or [`NPOS`].
    #[inline(always)]
    pub fn last_not_of(&self, buf: &[u8], chars: &str) -> usize {
        let cs = chars.as_bytes();
        let b = self.bytes(buf);
        if cs.len() == 1 {
            let c = cs[0];
            return b.iter().rposition(|&x| x != c).unwrap_or(NPOS);
        }
        b.iter().rposition(|&c| !cs.contains(&c)).unwrap_or(NPOS)
    }
    /// Return the relative offset of the first byte in `chars`, or [`NPOS`].
    #[inline(always)]
    pub fn first_of(&self, buf: &[u8], chars: &str) -> usize {
        let b = self.bytes(buf);
        let found = match chars.as_bytes() {
            [a] => crate::swar::find_byte(b, *a),
            [a, c] => crate::swar::find_byte2(b, *a, *c),
            [a, c, d] => crate::swar::find_byte3(b, *a, *c, *d),
            [a, c, d, e, f] => crate::swar::find_any5(b, [*a, *c, *d, *e, *f]),
            [a, c, d, e, f, g, h] => crate::swar::find_any7(b, [*a, *c, *d, *e, *f, *g, *h]),
            cs => b.iter().position(|&c| cs.contains(&c)),
        };
        found.unwrap_or(NPOS)
    }
    /// Return the relative offset of the first `c`, or [`NPOS`].
    #[inline(always)]
    pub fn find(&self, buf: &[u8], c: u8) -> usize {
        crate::swar::find_byte(self.bytes(buf), c).unwrap_or(NPOS)
    }
    /// Count occurrences of `c` in the view.
    #[inline(always)]
    pub fn count(&self, buf: &[u8], c: u8) -> usize {
        self.bytes(buf).iter().filter(|&&x| x == c).count()
    }
    /// Remove trailing bytes contained in `chars`.
    #[inline(always)]
    pub fn trimr(&self, buf: &[u8], chars: &str) -> Sub {
        let pos = self.last_not_of(buf, chars);
        if pos == NPOS {
            Sub {
                off: self.off,
                len: 0,
            }
        } else {
            Sub {
                off: self.off,
                len: pos + 1,
            }
        }
    }
    /// Remove leading bytes contained in `chars`.
    #[inline(always)]
    pub fn triml(&self, buf: &[u8], chars: &str) -> Sub {
        let pos = self.first_not_of(buf, chars);
        if pos == NPOS {
            Sub {
                off: self.off,
                len: 0,
            }
        } else {
            self.sub(pos)
        }
    }
    /// Remove leading and trailing bytes contained in `chars`.
    #[inline(always)]
    pub fn trim(&self, buf: &[u8], chars: &str) -> Sub {
        self.triml(buf, chars).trimr(buf, chars)
    }
}

/// Position in the YAML source.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Location {
    /// Zero-based byte offset in the source.
    pub offset: usize,
    /// Zero-based source line number.
    pub line: usize,
    /// Zero-based source column number.
    pub col: usize,
}

/// Helper to control the line contents while parsing a buffer
/// (port of `LineContents`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LineContents {
    /// current line remainder, without newline characters
    pub rem: Sub,
    /// full line, including newline characters `\n` and `\r`
    pub full: Sub,
    /// number of columns in the line, excluding newline characters
    pub num_cols: usize,
    /// number of spaces at the beginning of the line
    pub indentation: usize,
}

impl LineContents {
    /// Reset the views and measurements to the line starting at `start`.
    #[inline(always)]
    pub fn reset_with_next_line(&mut self, buf: &[u8], start: usize) {
        // C++ asserts start <= buf.len
        let start = start.min(buf.len());
        // get the current line stripped of newline chars; the SWAR scan keeps
        // this tight (the C++ loop is equivalent)
        let end = match crate::swar::find_byte(&buf[start..], b'\n') {
            Some(offset) => start + offset,
            None => buf.len(),
        };
        if end < buf.len() {
            // buf[end] == '\n'
            self.full = Sub::new(start, end + 1 - start);
            self.rem = Sub::new(start, end - start);
        } else {
            // buffer ends without newline
            self.full = Sub::new(start, buf.len() - start);
            self.rem = self.full;
        }
        let pos = self.rem.last_not_of(buf, "\r");
        self.rem.len = if pos != NPOS { pos + 1 } else { 0 };
        self.num_cols = self.rem.len;
        // buf[rem] has no '\r' now
        self.indentation = self.rem.first_not_of(buf, " ");
    }

    /// Return the zero-based column of the remainder's first byte.
    #[inline(always)]
    pub fn current_col(&self) -> usize {
        // C++ asserts rem.str >= full.str
        self.rem.off - self.full.off
    }

    /// Return the zero-based column of `s` relative to the full line.
    #[inline(always)]
    pub fn current_col_of(&self, s: Sub) -> usize {
        // C++ asserts s.str >= full.str && s.str <= rem.end()
        s.off - self.full.off
    }
}

/// Parser state flags (`ParserState_e` in C++, `ParserFlag_t` = int).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(transparent)]
pub struct Flags(
    /// Raw parser flag bits.
    pub i32,
);

#[allow(non_upper_case_globals)]
impl Flags {
    /// Reading at the top level.
    pub const RTOP: Flags = Flags(0x01 << 0);
    /// Reading in an unknown state.
    pub const RUNK: Flags = Flags(0x01 << 1);
    /// Reading a map.
    pub const RMAP: Flags = Flags(0x01 << 2);
    /// Reading a sequence.
    pub const RSEQ: Flags = Flags(0x01 << 3);
    /// Inside explicit flow delimiters (`[]` or `{}`).
    pub const RFLOW: Flags = Flags(0x01 << 4);
    /// Reading in block mode.
    pub const RBLCK: Flags = Flags(0x01 << 5);
    /// Reading an explicit key (`? key`).
    pub const QMRK: Flags = Flags(0x01 << 6);
    /// Reading a key.
    pub const RKEY: Flags = Flags(0x01 << 7);
    /// Reading the key colon.
    pub const RKCL: Flags = Flags(0x01 << 8);
    /// Reading a value.
    pub const RVAL: Flags = Flags(0x01 << 9);
    /// Read the next sibling.
    pub const RNXT: Flags = Flags(0x01 << 10);
    /// A scalar is stored in the state.
    pub const SSCL: Flags = Flags(0x01 << 11);
    /// The stored scalar was quoted.
    pub const QSCL: Flags = Flags(0x01 << 12);
    /// The implicit map is a `!!set`.
    pub const RSET: Flags = Flags(0x01 << 13);
    /// Reading a document.
    pub const RDOC: Flags = Flags(0x01 << 14);
    /// Document mode is disabled.
    pub const NDOC: Flags = Flags(0x01 << 15);
    /// The node style is unknown.
    pub const USTY: Flags = Flags(0x01 << 16);
    /// The previous document ended suddenly.
    pub const SDDN: Flags = Flags(0x01 << 17);
    /// An implicit map is nested in an explicit sequence.
    pub const RSEQIMAP: Flags = Flags(0x01 << 18);
}

impl Flags {
    /// Return whether all bits in `f` are set.
    #[inline(always)]
    pub fn has_all(self, f: Flags) -> bool {
        (self.0 & f.0) == f.0
    }
    /// Return whether any bit in `f` is set.
    #[inline(always)]
    pub fn has_any(self, f: Flags) -> bool {
        (self.0 & f.0) != 0
    }
    /// Return whether no bits in `f` are set.
    #[inline(always)]
    pub fn has_none(self, f: Flags) -> bool {
        (self.0 & f.0) == 0
    }
}

impl core::ops::BitOr for Flags {
    type Output = Flags;
    #[inline(always)]
    fn bitor(self, rhs: Flags) -> Flags {
        Flags(self.0 | rhs.0)
    }
}
impl core::ops::BitOrAssign for Flags {
    #[inline(always)]
    fn bitor_assign(&mut self, rhs: Flags) {
        self.0 |= rhs.0;
    }
}
impl core::ops::BitAnd for Flags {
    type Output = Flags;
    #[inline(always)]
    fn bitand(self, rhs: Flags) -> Flags {
        Flags(self.0 & rhs.0)
    }
}

/// One entry of the parser state stack (port of `ParserState` plus the
/// `evt_type`/`evt_id` extensions of `EventHandlerIntsState`; `node_id`
/// identifies the current tree node). All in one struct so the engine can stay
/// generic over the event sink.
#[derive(Clone, Copy, Debug)]
pub struct State {
    /// Views and measurements for the current line.
    pub line_contents: LineContents,
    /// Current source position.
    pub pos: Location,
    /// Active parser mode flags.
    pub flags: Flags,
    /// Reference indentation in the current block scope.
    pub indref: usize,
    /// Current nesting level.
    pub level: u32,
    /// Current destination node in a tree sink.
    pub node_id: NodeId,
    /// Column where the scalar, or its opening quote, begins.
    pub scalar_col: usize,
    /// Whether the current construct is indented beyond its reference level.
    pub more_indented: bool,
    /// Whether the current node has children.
    pub has_children: bool,
    // EventHandlerIntsState extensions:
    /// Node type accumulated for the current event or tree node.
    pub evt_type: NodeType,
    /// Index of the current integer event.
    pub evt_id: i32,
}

impl Default for State {
    fn default() -> Self {
        State {
            line_contents: LineContents::default(),
            pos: Location::default(),
            flags: Flags(0),
            indref: 0,
            level: 0,
            node_id: NodeId::NONE,
            scalar_col: 0,
            more_indented: false,
            has_children: false,
            evt_type: NodeType::NOTYPE,
            evt_id: 0,
        }
    }
}

impl State {
    /// Reset the root state for a new parse at `node_id`.
    pub fn start_parse(&mut self, node_id: NodeId) {
        self.level = 0;
        self.pos.offset = 0;
        self.pos.line = 1;
        self.pos.col = 1;
        self.node_id = node_id;
        self.more_indented = false;
        self.scalar_col = 0;
        self.indref = 0;
        self.has_children = false;
    }

    /// Reset fields that are not inherited by a newly pushed state.
    pub fn reset_after_push(&mut self) {
        self.node_id = NodeId::NONE;
        self.indref = NPOS;
        self.more_indented = false;
        self.level += 1;
        self.has_children = false;
    }

    /// Restore the position and line contents from a state being popped.
    pub fn reset_before_pop(&mut self, to_pop: &State) {
        self.pos = to_pop.pos;
        self.line_contents = to_pop.line_contents;
    }

    /// Return whether no bytes of the current line have been consumed.
    #[inline(always)]
    pub fn at_line_beginning(&self) -> bool {
        self.line_contents.rem.off == self.line_contents.full.off
    }
    /// Return whether the cursor is at the line's first non-space token.
    #[inline(always)]
    pub fn at_first_token(&self) -> bool {
        // C++ asserts line_contents.indentation != npos
        self.pos.col == self.line_contents.indentation + 1
    }
    /// Return whether indentation equals the reference indentation.
    #[inline(always)]
    pub fn indentation_eq(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation == self.indref
    }
    /// Return whether indentation is exactly one column past the reference.
    #[inline(always)]
    pub fn indentation_eq_extra(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation == self.indref + 1
    }
    /// Return whether indentation is at least the reference indentation.
    #[inline(always)]
    pub fn indentation_ge(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation >= self.indref
    }
    /// Return whether indentation is at least one column past the reference.
    #[inline(always)]
    pub fn indentation_ge_extra(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation > self.indref
    }
    /// Return whether indentation is greater than the reference indentation.
    #[inline(always)]
    pub fn indentation_gt(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation > self.indref
    }
    /// Return whether indentation is more than one column past the reference.
    #[inline(always)]
    pub fn indentation_gt_extra(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation > self.indref + 1
    }
    /// Return whether indentation is less than the reference indentation.
    #[inline(always)]
    pub fn indentation_lt(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation < self.indref
    }
    /// Return whether indentation is less than one column past the reference.
    #[inline(always)]
    pub fn indentation_lt_extra(&self) -> bool {
        self.line_contents.indentation != NPOS && self.line_contents.indentation < self.indref + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_values_match_cpp() {
        assert_eq!(Flags::RTOP.0, 0x01);
        assert_eq!(Flags::RUNK.0, 0x02);
        assert_eq!(Flags::RMAP.0, 0x04);
        assert_eq!(Flags::RSEQ.0, 0x08);
        assert_eq!(Flags::RFLOW.0, 0x10);
        assert_eq!(Flags::RBLCK.0, 0x20);
        assert_eq!(Flags::QMRK.0, 0x40);
        assert_eq!(Flags::RKEY.0, 0x80);
        assert_eq!(Flags::RKCL.0, 0x100);
        assert_eq!(Flags::RVAL.0, 0x200);
        assert_eq!(Flags::RNXT.0, 0x400);
        assert_eq!(Flags::SSCL.0, 0x800);
        assert_eq!(Flags::QSCL.0, 0x1000);
        assert_eq!(Flags::RSET.0, 0x2000);
        assert_eq!(Flags::RDOC.0, 0x4000);
        assert_eq!(Flags::NDOC.0, 0x8000);
        assert_eq!(Flags::USTY.0, 0x10000);
        assert_eq!(Flags::SDDN.0, 0x20000);
        assert_eq!(Flags::RSEQIMAP.0, 0x40000);
    }

    #[test]
    fn line_contents_scan() {
        let buf = b"  foo: bar\r\nnext\n";
        let mut lc = LineContents::default();
        lc.reset_with_next_line(buf, 0);
        assert_eq!(lc.full, Sub::new(0, 12));
        assert_eq!(lc.rem, Sub::new(0, 10)); // \r stripped
        assert_eq!(lc.num_cols, 10);
        assert_eq!(lc.indentation, 2);
        assert_eq!(lc.current_col(), 0);
        lc.reset_with_next_line(buf, 12);
        assert_eq!(lc.full, Sub::new(12, 5));
        assert_eq!(lc.rem, Sub::new(12, 4));
        assert_eq!(lc.indentation, 0);
        // last line without newline
        lc.reset_with_next_line(buf, 17);
        assert_eq!(lc.full, Sub::new(17, 0));
        assert_eq!(lc.rem, Sub::new(17, 0));
    }
}
