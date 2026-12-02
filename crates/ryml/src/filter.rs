//! Scalar filtering: per-style filters for plain, single-quoted,
//! double-quoted, literal and folded block scalars.
//!
//! Filter a scalar subject into a destination buffer, or in place. When the
//! destination is too small, the filter reports the required length so the
//! caller can retry with more room.

use core::fmt;

/// The chomping indicator of a block scalar (C++ `BlockChomp_e`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chomp {
    /// Single newline at end (default).
    Clip,
    /// No newline at end (`-`).
    Strip,
    /// All newlines from end (`+`).
    Keep,
}

/// A filtering failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterError {
    /// The destination was too small; `required` is the length needed.
    Capacity {
        /// The capacity required to complete the filter.
        required: usize,
    },
    /// Malformed scalar content at byte position `pos` of the subject
    /// (a stray single quote, or an unknown or truncated escape).
    Syntax {
        /// The read position at which the error was found.
        pos: usize,
    },
    /// An in-place subject or write range was outside the supplied buffer.
    InvalidRange {
        /// The requested subject length.
        len: usize,
        /// The requested write capacity.
        cap: usize,
        /// The actual buffer length.
        buf_len: usize,
    },
}

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FilterError::Capacity { required } => {
                write!(f, "filter destination too small: {required} required")
            }
            FilterError::Syntax { pos } => write!(f, "filter syntax error at {pos}"),
            FilterError::InvalidRange { len, cap, buf_len } => write!(
                f,
                "invalid in-place filter range: len={len}, cap={cap}, buffer length={buf_len}"
            ),
        }
    }
}

impl core::error::Error for FilterError {}

// ---------------------------------------------------------------------------
// processors
// ---------------------------------------------------------------------------

/// The set of characters which stop a bulk copy run in the style filters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StopSet {
    /// Plain style: space, newline, carriage return.
    Plain,
    /// Single-quoted style: space, tab, newline, carriage return, quote.
    Squoted,
    /// Double-quoted style: space, tab, newline, carriage return, backslash.
    Dquoted,
}

impl StopSet {
    /// The first stop byte in `haystack` (SWAR-accelerated; the plain set is
    /// narrower, so it uses the three-byte scan).
    #[inline(always)]
    pub fn find_stop(self, haystack: &[u8]) -> Option<usize> {
        match self {
            StopSet::Plain => crate::swar::find_byte3(haystack, b' ', b'\n', b'\r'),
            StopSet::Squoted => crate::swar::find_any5(haystack, *b" \t\n\r'"),
            StopSet::Dquoted => crate::swar::find_any5(haystack, *b" \t\n\r\\"),
        }
    }
}

/// The shared mechanical surface of the filter processors.
trait Processor {
    /// The current subject (for `InplaceMid` the length grows in place).
    fn src(&self) -> &[u8];
    fn rpos(&self) -> usize;
    fn wpos(&self) -> usize;
    fn set_rpos(&mut self, rpos: usize);
    fn has_more(&self) -> bool {
        self.rpos() < self.src().len()
    }
    fn has_more_to(&self, maxpos: usize) -> bool {
        self.rpos() < maxpos
    }
    /// The current char; only called when `has_more()`.
    fn curr(&self) -> u8 {
        self.src()[self.rpos()]
    }
    /// The next char, or 0 at the end (C++ `next()`).
    fn nextch(&self) -> u8 {
        let rpos = self.rpos() + 1;
        if rpos < self.src().len() {
            self.src()[rpos]
        } else {
            0
        }
    }
    /// Copy the maximal run of characters which are not in `stop`, returning
    /// how many were copied.
    fn copy_run(&mut self, stop: StopSet) -> usize;
    fn skip(&mut self, n: usize) {
        self.set_rpos(self.rpos() + n);
    }
    fn set_at_end(&mut self) {
        let n = self.src().len() - self.rpos();
        self.skip(n);
    }
    fn rem(&self) -> &[u8] {
        &self.src()[self.rpos()..]
    }
    fn set(&mut self, c: u8);
    fn set_n(&mut self, c: u8, num: usize);
    fn set_at(&mut self, pos: usize, c: u8);
    fn copy1(&mut self);
    fn copy_n(&mut self, num: usize);
    fn translate_esc(&mut self, c: u8);
    /// Write `s`, consume `nr` chars plus the escape character.
    fn translate_bulk(&mut self, s: &[u8], nr: usize);
    /// As `translate_bulk`, but may shift the unread tail right (`\L`, `\P`).
    fn translate_extending(&mut self, s: &[u8], nr: usize);
}

/// C++ `FilterProcessorSrcDst`: separate source and destination.
pub(crate) struct SrcDst<'a> {
    src: &'a [u8],
    dst: &'a mut [u8],
    rpos: usize,
    wpos: usize,
}

impl<'a> SrcDst<'a> {
    /// Filter `src` into `dst`; the buffers must not overlap (enforced by
    /// the borrow checker).
    pub fn new(src: &'a [u8], dst: &'a mut [u8]) -> Self {
        SrcDst {
            src,
            dst,
            rpos: 0,
            wpos: 0,
        }
    }

    /// C++ `FilterResult`: valid when everything fit; the length is the
    /// total write count either way (the required length on overflow).
    pub fn finish(&self) -> Result<usize, FilterError> {
        if self.wpos <= self.dst.len() {
            Ok(self.wpos)
        } else {
            Err(FilterError::Capacity {
                required: self.wpos,
            })
        }
    }
}

impl Processor for SrcDst<'_> {
    fn src(&self) -> &[u8] {
        self.src
    }
    fn rpos(&self) -> usize {
        self.rpos
    }
    fn wpos(&self) -> usize {
        self.wpos
    }
    fn set_rpos(&mut self, rpos: usize) {
        self.rpos = rpos;
    }
    fn has_more(&self) -> bool {
        self.rpos < self.src.len()
    }
    fn curr(&self) -> u8 {
        self.src[self.rpos]
    }
    fn nextch(&self) -> u8 {
        let rpos = self.rpos + 1;
        if rpos < self.src.len() {
            self.src[rpos]
        } else {
            0
        }
    }
    fn copy_run(&mut self, stop: StopSet) -> usize {
        let n = stop
            .find_stop(&self.src[self.rpos..])
            .unwrap_or(self.src.len() - self.rpos);
        if n > 0 {
            if self.wpos + n <= self.dst.len() {
                self.copy_n(n);
            } else {
                // Not enough room: copy one by one, as the C++ does, so the
                // partially written destination matches byte for byte.
                for _ in 0..n {
                    self.copy1();
                }
            }
        }
        n
    }
    fn set(&mut self, c: u8) {
        if self.wpos < self.dst.len() {
            self.dst[self.wpos] = c;
        }
        self.wpos += 1;
    }
    fn set_n(&mut self, c: u8, num: usize) {
        if self.wpos + num <= self.dst.len() {
            self.dst[self.wpos..self.wpos + num].fill(c);
        }
        self.wpos += num;
    }
    fn set_at(&mut self, pos: usize, c: u8) {
        // C++ asserts pos < wpos and writes unguarded (UB when a caller
        // overflowed); the port drops the out-of-region write instead.
        if pos < self.dst.len() {
            self.dst[pos] = c;
        }
    }
    fn copy1(&mut self) {
        if self.wpos < self.dst.len() {
            self.dst[self.wpos] = self.src[self.rpos];
        }
        self.wpos += 1;
        self.rpos += 1;
    }
    fn copy_n(&mut self, num: usize) {
        if self.wpos + num <= self.dst.len() {
            self.dst[self.wpos..self.wpos + num]
                .copy_from_slice(&self.src[self.rpos..self.rpos + num]);
        }
        self.wpos += num;
        self.rpos += num;
    }
    fn translate_esc(&mut self, c: u8) {
        if self.wpos < self.dst.len() {
            self.dst[self.wpos] = c;
        }
        self.wpos += 1;
        self.rpos += 2;
    }
    fn translate_bulk(&mut self, s: &[u8], nr: usize) {
        let nw = s.len();
        if self.wpos + nw <= self.dst.len() {
            self.dst[self.wpos..self.wpos + nw].copy_from_slice(s);
        }
        self.wpos += nw;
        self.rpos += 1 + nr;
    }
    fn translate_extending(&mut self, s: &[u8], nr: usize) {
        self.translate_bulk(s, nr);
    }
}

/// C++ `FilterProcessorInplaceEndExtending`: in place; growth only at the
/// end, so no character can be left unfiltered.
pub(crate) struct InplaceEnd<'a> {
    buf: &'a mut [u8],
    /// The subject length (constant for this processor).
    len: usize,
    wcap: usize,
    rpos: usize,
    wpos: usize,
}

impl<'a> InplaceEnd<'a> {
    /// The subject is `buf[..len]`; writes may extend up to `cap` bytes
    /// (`cap >= len`).
    pub fn new(buf: &'a mut [u8], len: usize, cap: usize) -> Self {
        InplaceEnd {
            buf,
            len,
            wcap: cap,
            rpos: 0,
            wpos: 0,
        }
    }

    /// C++ `FilterResult`: valid when the result fit in the capacity; the
    /// error carries the required length.
    pub fn finish(&self) -> Result<usize, FilterError> {
        if self.wpos <= self.wcap {
            Ok(self.wpos)
        } else {
            Err(FilterError::Capacity {
                required: self.wpos,
            })
        }
    }
}

impl Processor for InplaceEnd<'_> {
    fn src(&self) -> &[u8] {
        &self.buf[..self.len]
    }
    fn rpos(&self) -> usize {
        self.rpos
    }
    fn wpos(&self) -> usize {
        self.wpos
    }
    fn set_rpos(&mut self, rpos: usize) {
        self.rpos = rpos;
    }
    fn has_more(&self) -> bool {
        self.rpos < self.len
    }
    fn curr(&self) -> u8 {
        self.buf[self.rpos]
    }
    fn nextch(&self) -> u8 {
        let rpos = self.rpos + 1;
        if rpos < self.len { self.buf[rpos] } else { 0 }
    }
    fn copy_run(&mut self, stop: StopSet) -> usize {
        let n = stop
            .find_stop(&self.buf[self.rpos..self.len])
            .unwrap_or(self.len - self.rpos);
        if n > 0 {
            if self.wpos + n <= self.wcap {
                self.copy_n(n);
            } else {
                for _ in 0..n {
                    self.copy1();
                }
            }
        }
        n
    }
    fn set(&mut self, c: u8) {
        if self.wpos < self.wcap {
            self.buf[self.wpos] = c;
        }
        self.wpos += 1;
    }
    fn set_n(&mut self, c: u8, num: usize) {
        if self.wpos + num <= self.wcap {
            self.buf[self.wpos..self.wpos + num].fill(c);
        }
        self.wpos += num;
    }
    fn set_at(&mut self, pos: usize, c: u8) {
        let save = self.wpos;
        self.wpos = pos;
        self.set(c);
        self.wpos = save;
    }
    fn copy1(&mut self) {
        // Invariant: wpos <= rpos (the filtered output never overtakes the
        // read position in the end-extending filters).
        let c = self.buf[self.rpos];
        if self.wpos < self.wcap {
            self.buf[self.wpos] = c;
        }
        self.rpos += 1;
        self.wpos += 1;
    }
    fn copy_n(&mut self, num: usize) {
        if self.wpos + num <= self.wcap {
            // Invariant: wpos <= rpos; copy_within has memmove semantics,
            // covering both the disjoint and the overlapping C++ branches.
            self.buf.copy_within(self.rpos..self.rpos + num, self.wpos);
        }
        self.rpos += num;
        self.wpos += num;
    }
    fn translate_esc(&mut self, c: u8) {
        if self.wpos < self.wcap {
            self.buf[self.wpos] = c;
        }
        self.rpos += 2;
        self.wpos += 1;
    }
    fn translate_bulk(&mut self, s: &[u8], nr: usize) {
        let nw = s.len();
        let wpos_next = self.wpos + nw;
        if wpos_next <= self.wcap {
            self.buf[self.wpos..wpos_next].copy_from_slice(s);
        }
        self.rpos += nr + 1;
        self.wpos = wpos_next;
    }
    fn translate_extending(&mut self, s: &[u8], nr: usize) {
        self.translate_bulk(s, nr);
    }
}

/// Where an in-place double-quoted filter stopped when it ran out of room.
///
/// `buf[..prefix]` holds the output filtered so far and `buf[tail..end]` still
/// holds the original subject bytes. Filtering that tail and appending it to
/// the prefix gives the same result as filtering the whole subject, which a
/// second pass over the buffer would not: the prefix was rewritten in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DquotedRest {
    /// Length of the filtered prefix at the start of the buffer.
    pub prefix: usize,
    /// Start of the untouched subject tail.
    pub tail: usize,
    /// End of the subject tail.
    pub end: usize,
}

/// Why an in-place double-quoted filter did not finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DquotedSplit {
    /// The buffer was too small; the payload says where to resume.
    Capacity(DquotedRest),
    /// The subject could not be filtered at all.
    Error(FilterError),
}

/// C++ `FilterProcessorInplaceMidExtending`: in place; growth may happen
/// anywhere, so characters can be left unfiltered when there is no slack
/// (only double-quoted `\L`/`\P` in practice). The parser then retries into
/// the arena.
pub(crate) struct InplaceMid<'a> {
    buf: &'a mut [u8],
    /// The subject length — grows when the unread tail is shifted right.
    len: usize,
    wcap: usize,
    rpos: usize,
    wpos: usize,
    maxcap: usize,
    unfiltered: bool,
    /// Resume point of the first capacity failure, if any.
    rest: Option<DquotedRest>,
}

impl<'a> InplaceMid<'a> {
    /// The subject is `buf[..len]`; writes may extend up to `cap` bytes.
    pub fn new(buf: &'a mut [u8], len: usize, cap: usize) -> Self {
        InplaceMid {
            buf,
            len,
            wcap: cap,
            rpos: 0,
            wpos: 0,
            maxcap: len,
            unfiltered: false,
            rest: None,
        }
    }

    /// C++ `FilterResultExtending`: valid when everything fit *and* nothing
    /// was left unfiltered; the required length is `maxcap`.
    pub fn finish(&self) -> Result<usize, FilterError> {
        if self.wpos <= self.wcap && !self.unfiltered {
            Ok(self.wpos)
        } else {
            Err(FilterError::Capacity {
                required: self.maxcap,
            })
        }
    }

    /// Stop writing, keeping the resume point of the first failure. Only that
    /// one describes a usable split: later failures have the write position
    /// ahead of the read position, so the prefix is no longer just output.
    #[cold]
    #[inline(never)]
    fn stop(&mut self) {
        if self.rest.is_none() {
            self.rest = Some(DquotedRest {
                prefix: self.wpos,
                tail: self.rpos,
                end: self.len,
            });
        }
        self.unfiltered = true;
    }
}

impl Processor for InplaceMid<'_> {
    fn src(&self) -> &[u8] {
        &self.buf[..self.len]
    }
    fn rpos(&self) -> usize {
        self.rpos
    }
    fn wpos(&self) -> usize {
        self.wpos
    }
    fn set_rpos(&mut self, rpos: usize) {
        self.rpos = rpos;
    }
    fn has_more(&self) -> bool {
        self.rpos < self.len
    }
    fn curr(&self) -> u8 {
        self.buf[self.rpos]
    }
    fn nextch(&self) -> u8 {
        let rpos = self.rpos + 1;
        if rpos < self.len { self.buf[rpos] } else { 0 }
    }
    fn copy_run(&mut self, stop: StopSet) -> usize {
        let n = stop
            .find_stop(&self.buf[self.rpos..self.len])
            .unwrap_or(self.len - self.rpos);
        if n > 0 {
            if self.wpos + n <= self.wcap {
                self.copy_n(n);
            } else {
                for _ in 0..n {
                    self.copy1();
                }
            }
        }
        n
    }
    fn set(&mut self, c: u8) {
        if self.wpos < self.wcap {
            if self.wpos <= self.rpos && !self.unfiltered {
                self.buf[self.wpos] = c;
            }
        } else {
            self.stop();
        }
        self.wpos += 1;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn set_n(&mut self, c: u8, num: usize) {
        if self.wpos + num <= self.wcap {
            if self.wpos <= self.rpos && !self.unfiltered {
                self.buf[self.wpos..self.wpos + num].fill(c);
            }
        } else {
            self.stop();
        }
        self.wpos += num;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn set_at(&mut self, pos: usize, c: u8) {
        let save = self.wpos;
        self.wpos = pos;
        self.set(c);
        self.wpos = save;
    }
    fn copy1(&mut self) {
        if self.wpos < self.wcap {
            if self.wpos < self.rpos && !self.unfiltered {
                let c = self.buf[self.rpos];
                self.buf[self.wpos] = c;
            }
        } else {
            self.stop();
        }
        self.rpos += 1;
        self.wpos += 1;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn copy_n(&mut self, num: usize) {
        if self.wpos + num <= self.wcap {
            if self.wpos < self.rpos && !self.unfiltered {
                // Invariant: wpos <= rpos; copy_within covers both the
                // disjoint and overlapping C++ branches.
                self.buf.copy_within(self.rpos..self.rpos + num, self.wpos);
            }
        } else {
            self.stop();
        }
        self.rpos += num;
        self.wpos += num;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn translate_esc(&mut self, c: u8) {
        if self.wpos < self.wcap {
            if self.wpos <= self.rpos && !self.unfiltered {
                self.buf[self.wpos] = c;
            }
        } else {
            self.stop();
        }
        self.rpos += 2;
        self.wpos += 1;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn translate_bulk(&mut self, s: &[u8], nr: usize) {
        let nw = s.len();
        let wpos_next = self.wpos + nw;
        let rpos_next = self.rpos + nr + 1;
        if wpos_next <= self.wcap {
            if self.wpos <= self.rpos && !self.unfiltered {
                self.buf[self.wpos..wpos_next].copy_from_slice(s);
            }
        } else {
            self.stop();
        }
        self.rpos = rpos_next;
        self.wpos = wpos_next;
        self.maxcap = self.maxcap.max(self.wpos);
    }
    fn translate_extending(&mut self, s: &[u8], nr: usize) {
        let nw = s.len();
        let wpos_next = self.wpos + nw;
        let rpos_next = self.rpos + nr + 1;
        if wpos_next <= rpos_next {
            // Read and write do not overlap: a vanilla copy.
            if wpos_next <= self.wcap && !self.unfiltered {
                self.buf[self.wpos..wpos_next].copy_from_slice(s);
            }
            self.rpos = rpos_next;
            self.wpos = wpos_next;
            self.maxcap = self.maxcap.max(self.wpos);
        } else {
            // Overlap: move the unread tail right to make room.
            let excess = wpos_next - rpos_next;
            if self.len + excess <= self.wcap {
                if wpos_next <= self.wcap {
                    if !self.unfiltered {
                        let tail = self.len - rpos_next;
                        self.buf.copy_within(rpos_next..rpos_next + tail, wpos_next);
                        self.buf[self.wpos..wpos_next].copy_from_slice(s);
                        self.rpos = wpos_next; // wpos, not rpos
                    } else {
                        self.rpos = rpos_next;
                        self.stop();
                    }
                } else {
                    self.stop();
                    self.rpos = rpos_next;
                }
                self.wpos = wpos_next;
                // Extend the subject up to capacity.
                self.len += excess;
                self.maxcap = self.maxcap.max(self.wpos);
            } else {
                let required_size = wpos_next + (self.len - rpos_next);
                self.stop();
                self.maxcap = self.maxcap.max(required_size);
                self.wpos = wpos_next;
                self.rpos = rpos_next;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// byte-string helpers (csubstr equivalents)
// ---------------------------------------------------------------------------

fn first_not_of_set(s: &[u8], from: usize, set: &[u8]) -> Option<usize> {
    (from..s.len()).find(|&i| !set.contains(&s[i]))
}

fn first_of(s: &[u8], from: usize, c: u8) -> Option<usize> {
    crate::swar::find_byte(&s[from..], c).map(|p| from + p)
}

/// `csubstr::trimr` restricted to the given set: the length after trimming
/// trailing members of `set`.
fn trimr_len(s: &[u8], set: &[u8]) -> usize {
    let mut len = s.len();
    while len > 0 && set.contains(&s[len - 1]) {
        len -= 1;
    }
    len
}

fn hex_val(c: u8) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u32),
        b'a'..=b'f' => Some(10 + (c - b'a') as u32),
        b'A'..=b'F' => Some(10 + (c - b'A') as u32),
        _ => None,
    }
}

/// c4core `decode_code_point`: standard UTF-8 encoding, with C++'s absence of
/// surrogate rejection.
fn decode_code_point(code: u32) -> Option<([u8; 4], usize)> {
    match code {
        0x00..=0x7f => Some(([code as u8, 0, 0, 0], 1)),
        0x80..=0x7ff => Some((
            [0xc0 | (code >> 6) as u8, 0x80 | (code & 0x3f) as u8, 0, 0],
            2,
        )),
        0x800..=0xffff => Some((
            [
                0xe0 | (code >> 12) as u8,
                0x80 | ((code >> 6) & 0x3f) as u8,
                0x80 | (code & 0x3f) as u8,
                0,
            ],
            3,
        )),
        0x1_0000..=0x10_ffff => Some((
            [
                0xf0 | (code >> 18) as u8,
                0x80 | ((code >> 12) & 0x3f) as u8,
                0x80 | ((code >> 6) & 0x3f) as u8,
                0x80 | (code & 0x3f) as u8,
            ],
            4,
        )),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// shared filter helpers (ParseEngine methods)
// ---------------------------------------------------------------------------

/// C++ `_filter_ws_to_first_nonspace`. `curr` is `' '` or `'\t'`.
/// Returns false only when everything to the end is whitespace (the caller
/// then copies or skips the rest). When the next non-space is a line end,
/// the whitespace up to it is skipped and the line-end char is left for the
/// main loop; a legit whitespace char is copied.
fn ws_to_first_nonspace<P: Processor>(p: &mut P) -> bool {
    let rpos = p.rpos();
    // At the start of the subject only spaces are looked at (C++ branch).
    let found = {
        let src = p.src();
        let first_pos = if rpos > 0 {
            crate::swar::find_not_any2(&src[rpos..], b' ', b'\t').map(|p| rpos + p)
        } else {
            crate::swar::find_not_byte(&src[rpos..], b' ').map(|p| rpos + p)
        };
        first_pos.map(|fp| (fp, src[fp]))
    };
    match found {
        Some((fp, fc)) => {
            if fc == b'\n' || fc == b'\r' {
                p.skip(fp - rpos);
            } else {
                p.copy1();
            }
            true
        }
        None => false,
    }
}

fn ws_copy_trailing<P: Processor>(p: &mut P) {
    if !ws_to_first_nonspace(p) {
        let n = p.src().len() - p.rpos();
        p.copy_n(n);
    }
}

fn ws_skip_trailing<P: Processor>(p: &mut P) {
    if !ws_to_first_nonspace(p) {
        let n = p.src().len() - p.rpos();
        p.skip(n);
    }
}

/// C++ `_count_following_newlines(r, &i)` — the flow variant (squoted,
/// dquoted). `src[i]` must be `'\n'` when called.
fn count_following_newlines_flow(src: &[u8], i: &mut usize) -> usize {
    let mut numnl = 0usize;
    *i += 1;
    while *i < src.len() {
        let c = src[*i];
        if c == b'\n' {
            numnl += 1;
        } else if c != b' ' && c != b'\t' && c != b'\r' {
            break;
        }
        *i += 1;
    }
    numnl
}

/// C++ `_count_following_newlines(r, &i, indentation)` — the plain variant.
/// The C++ indentation-overrun assertion is compiled out in release builds,
/// so the inner scan simply consumes all spaces and CRs.
fn count_following_newlines_indent(src: &[u8], i: &mut usize, indentation: usize) -> usize {
    let mut numnl = 0usize;
    *i += 1;
    if indentation == 0 {
        while *i < src.len() {
            let c = src[*i];
            if c == b'\n' {
                numnl += 1;
            } else if c != b' ' && c != b'\t' && c != b'\r' {
                break;
            }
            *i += 1;
        }
    } else {
        while *i < src.len() {
            let c = src[*i];
            if c == b'\n' {
                numnl += 1;
                // Skip the indentation after the newline.
                while *i < src.len() {
                    let c = src[*i];
                    if c != b' ' && c != b'\r' {
                        break;
                    }
                    *i += 1;
                }
            } else if c != b' ' && c != b'\t' && c != b'\r' {
                break;
            }
            *i += 1;
        }
    }
    numnl
}

/// C++ `_filter_nl_plain`. `curr` is `'\n'`.
fn nl_plain<P: Processor>(p: &mut P, indentation: usize) {
    let mut ii = p.rpos();
    let numnl = count_following_newlines_indent(p.src(), &mut ii, indentation);
    if numnl > 0 {
        p.set_n(b'\n', numnl);
    } else {
        match first_not_of_set(p.src(), p.rpos() + 1, b" \t") {
            Some(_) => p.set(b' '),
            None => {
                ii = p.src().len();
            }
        }
    }
    p.set_rpos(ii);
}

/// C++ `_filter_nl_squoted`. Single newlines always become a space.
fn nl_squoted<P: Processor>(p: &mut P) {
    let mut ii = p.rpos();
    let numnl = count_following_newlines_flow(p.src(), &mut ii);
    if numnl > 0 {
        p.set_n(b'\n', numnl);
    } else {
        p.set(b' ');
    }
    p.set_rpos(ii);
}

/// C++ `_filter_nl_dquoted`. Like the squoted variant, plus: a backslash
/// directly after the folded line extends the skip into the escaped space.
fn nl_dquoted<P: Processor>(p: &mut P) {
    let mut ii = p.rpos();
    let numnl = count_following_newlines_flow(p.src(), &mut ii);
    if numnl > 0 {
        p.set_n(b'\n', numnl);
    } else {
        p.set(b' ');
        let bs = {
            let src = p.src();
            if ii < src.len() && src[ii] == b'\\' {
                Some(if ii + 1 < src.len() { src[ii + 1] } else { 0 })
            } else {
                None
            }
        };
        if let Some(next) = bs {
            if next == b' ' || next == b'\t' {
                ii += 1;
            }
        }
    }
    p.set_rpos(ii);
}

/// c4core `read_hex` for a `u32` codepoint (no overflow check, as in C++:
/// at most 8 hex digits always fit).
fn read_hex_u32(s: &[u8]) -> Option<u32> {
    let mut v: u32 = 0;
    for &c in s {
        v = v.wrapping_mul(16).checked_add(hex_val(c)?)?;
    }
    Some(v)
}

/// C++ `_filter_dquoted_backslash_decode` for `\x`, `\u`, `\U`.
fn dquoted_backslash_decode<P: Processor>(p: &mut P, sz: usize) -> Result<(), FilterError> {
    let szp1 = sz + 1;
    if p.rpos() + szp1 >= p.src().len() {
        return Err(FilterError::Syntax { pos: p.rpos() });
    }
    let cp_start = p.rpos() + 2;
    let mut codepoint = [0u8; 8];
    for (k, byte) in codepoint.iter_mut().enumerate().take(sz) {
        *byte = p.src()[cp_start + k];
    }
    let val = read_hex_u32(&codepoint[..sz]).ok_or(FilterError::Syntax { pos: p.rpos() })?;
    let (bytes, numbytes) = decode_code_point(val).ok_or(FilterError::Syntax { pos: p.rpos() })?;
    p.translate_bulk(&bytes[..numbytes], szp1);
    Ok(())
}

/// C++ `_filter_dquoted_backslash`. `curr` is `'\\'`.
fn dquoted_backslash<P: Processor>(p: &mut P) -> Result<(), FilterError> {
    let mut next = p.nextch();
    if next == b'\r' && p.rpos() + 2 < p.src().len() && p.src()[p.rpos() + 2] == b'\n' {
        p.skip(1);
        next = b'\n';
    }
    match next {
        b'\n' => {
            let mut ii = p.rpos() + 2;
            while ii < p.src().len() && (p.src()[ii] == b' ' || p.src()[ii] == b'\t') {
                ii += 1;
            }
            p.skip(ii - p.rpos());
        }
        // escapes for json compatibility
        b'"' | b'/' | b' ' | b'\t' => p.translate_esc(next),
        b'\r' => p.skip(1),
        b'n' => p.translate_esc(b'\n'),
        b'r' => p.translate_esc(b'\r'),
        b't' => p.translate_esc(b'\t'),
        b'\\' => p.translate_esc(b'\\'),
        b'x' => dquoted_backslash_decode(p, 2)?,
        b'u' => dquoted_backslash_decode(p, 4)?,
        b'U' => dquoted_backslash_decode(p, 8)?,
        b'0' => p.translate_esc(0),
        b'b' => p.translate_esc(0x08),
        b'f' => p.translate_esc(0x0c),
        b'a' => p.translate_esc(0x07),
        b'v' => p.translate_esc(0x0b),
        b'e' => p.translate_esc(0x1b),
        b'_' => p.translate_bulk(&[0xc2, 0xa0], 1), // U+00a0 nbsp
        b'N' => p.translate_bulk(&[0xc2, 0x85], 1), // U+0085 next line
        b'L' => p.translate_extending(&[0xe2, 0x80, 0xa8], 1), // U+2028
        b'P' => p.translate_extending(&[0xe2, 0x80, 0xa9], 1), // U+2029
        b'\0' => p.skip(1),
        _ => return Err(FilterError::Syntax { pos: p.rpos() }),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// the four style filters, generic over the processor
// ---------------------------------------------------------------------------

fn filter_plain_impl<P: Processor>(p: &mut P, indentation: usize) -> Result<(), FilterError> {
    while p.has_more() {
        // Copy the run of ordinary characters in one go.
        if p.copy_run(StopSet::Plain) > 0 {
            continue;
        }
        match p.curr() {
            b' ' => ws_skip_trailing(p), // no tab tokens by default
            b'\n' => nl_plain(p, indentation),
            b'\r' => p.skip(1),
            _ => p.copy1(),
        }
    }
    Ok(())
}

fn filter_squoted_impl<P: Processor>(p: &mut P) -> Result<(), FilterError> {
    while p.has_more() {
        if p.copy_run(StopSet::Squoted) > 0 {
            continue;
        }
        match p.curr() {
            b' ' | b'\t' => ws_copy_trailing(p),
            b'\n' => nl_squoted(p),
            b'\r' => p.skip(1),
            b'\'' => {
                if p.nextch() == b'\'' {
                    p.skip(1);
                    p.copy1();
                } else {
                    return Err(FilterError::Syntax { pos: p.rpos() });
                }
            }
            _ => p.copy1(),
        }
    }
    Ok(())
}

fn filter_dquoted_impl<P: Processor>(p: &mut P) -> Result<(), FilterError> {
    while p.has_more() {
        if p.copy_run(StopSet::Dquoted) > 0 {
            continue;
        }
        match p.curr() {
            b' ' | b'\t' => ws_copy_trailing(p),
            b'\n' => nl_dquoted(p),
            b'\r' => p.skip(1),
            b'\\' => dquoted_backslash(p)?,
            _ => p.copy1(),
        }
    }
    Ok(())
}

/// C++ `_filter_block_indentation`: drop the leading indentation of the next
/// line (all of it when it is shorter than the block indentation).
fn block_indentation<P: Processor>(p: &mut P, indentation: usize) {
    let first = {
        let rem = p.rem();
        if rem.is_empty() {
            None
        } else {
            first_not_of_set(rem, 0, b" ")
        }
    };
    if let Some(first) = first {
        if first < indentation {
            p.skip(first);
        } else {
            p.skip(indentation);
        }
    }
}

/// C++ `_handle_all_whitespace`: returns the content length; for an
/// all-whitespace subject with `chomp=KEEP`, copies the newlines through.
fn handle_all_whitespace<P: Processor>(p: &mut P, chomp: Chomp) -> usize {
    let contents_len = trimr_len(p.src(), b" \n\r");
    if contents_len == 0 && chomp == Chomp::Keep && !p.src().is_empty() {
        while p.has_more() {
            if p.curr() == b'\n' {
                p.copy1();
            } else {
                p.skip(1);
            }
        }
        if p.wpos() == 0 {
            p.set(b'\n');
        }
    }
    contents_len
}

/// C++ `_extend_to_chomp`: the filterable content runs to the first newline
/// at or after `contents_len` (or to the end).
fn extend_to_chomp<P: Processor>(p: &mut P, contents_len: usize) -> usize {
    match first_of(p.src(), contents_len, b'\n') {
        Some(pos) => pos,
        None => p.src().len(),
    }
}

/// C++ `_last_nl_larger_indent`.
fn last_nl_larger_indent(s: &[u8], indentation: usize) -> Option<usize> {
    if indentation.saturating_add(1) > s.len() {
        return None;
    }
    let mut i = s.len() - indentation - 1;
    loop {
        if s[i] == b'\n' {
            let rem = &s[i + 1..];
            let first = first_not_of_set(rem, 0, b" ").unwrap_or(rem.len());
            if first > indentation {
                return Some(i);
            }
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// C++ `_filter_chomp`: process the line-end region after the bulk.
fn filter_chomp<P: Processor>(
    p: &mut P,
    chomp: Chomp,
    indentation: usize,
) -> Result<(), FilterError> {
    // Advance to the last line having spaces beyond the indentation.
    if let Some(last_rel) = last_nl_larger_indent(p.rem(), indentation) {
        let last = p.rpos() + last_rel + 1 + indentation;
        while p.rpos() < last && p.has_more() {
            match p.curr() {
                b'\n' => {
                    p.copy1();
                    let first_non_space = {
                        let rem = p.rem();
                        if rem.first() == Some(&b' ') {
                            Some(first_not_of_set(rem, 0, b" ").unwrap_or(rem.len()))
                        } else {
                            None
                        }
                    };
                    if let Some(first_non_space) = first_non_space {
                        if first_non_space <= indentation {
                            p.skip(first_non_space);
                        } else {
                            p.skip(indentation);
                            p.copy_n(first_non_space - indentation);
                        }
                    }
                }
                b'\r' => p.skip(1),
                // Structurally unreachable in the block filters (everything
                // from here on is line ends or indentation); advancing keeps
                // the filter total where release-mode C++ would spin.
                _ => p.copy1(),
            }
        }
    }
    match chomp {
        Chomp::Clip => {
            let mut had_one = false;
            while p.has_more() {
                match p.curr() {
                    b'\n' => {
                        p.copy1();
                        p.set_at_end();
                        had_one = true;
                    }
                    b' ' | b'\r' => p.skip(1),
                    // See the note above: unreachable, keep total.
                    _ => p.copy1(),
                }
            }
            if !had_one {
                p.set(b'\n');
            }
        }
        Chomp::Keep => {
            while p.has_more() {
                match p.curr() {
                    b'\n' => p.copy1(),
                    b' ' | b'\r' => p.skip(1),
                    _ => p.copy1(),
                }
            }
        }
        Chomp::Strip => {}
    }
    Ok(())
}

/// C++ `_filter_block_folded_newlines_compress`: fold runs of newlines.
fn folded_newlines_compress<P: Processor>(
    p: &mut P,
    num_newl: usize,
    wpos_at_first_newl: usize,
) -> usize {
    match num_newl {
        1 => {
            let wpos = p.wpos();
            p.skip(1);
            p.set(b' ');
            wpos
        }
        2 => {
            p.skip(1);
            p.set_at(wpos_at_first_newl, b'\n');
            wpos_at_first_newl
        }
        _ => {
            p.copy1();
            wpos_at_first_newl
        }
    }
}

/// C++ `_filter_block_folded_indented_block`.
fn folded_indented_block<P: Processor>(
    p: &mut P,
    indentation: usize,
    len: usize,
    curr_indentation: usize,
) -> Result<(), FilterError> {
    if curr_indentation != 0 {
        p.copy_n(curr_indentation);
    }
    'outer: while p.has_more_to(len) {
        match p.curr() {
            b'\n' => {
                p.copy1();
                block_indentation(p, indentation);
                let found = {
                    let rem = p.rem();
                    first_not_of_set(rem, 0, b" ").map(|f| (f, rem[0]))
                };
                match found {
                    Some((0, c)) => {
                        if c != b'\n' && c != b'\r' {
                            break 'outer;
                        }
                    }
                    Some((first, _)) => p.copy_n(first),
                    None => {}
                }
            }
            b'\r' => p.skip(1),
            _ => p.copy1(),
        }
    }
    Ok(())
}

/// C++ `_filter_block_folded_newlines_leading`.
fn folded_newlines_leading<P: Processor>(
    p: &mut P,
    indentation: usize,
    len: usize,
) -> Result<(), FilterError> {
    block_indentation(p, indentation);
    while p.has_more_to(len) {
        match p.curr() {
            b'\n' => {
                p.copy1();
                block_indentation(p, indentation);
            }
            b'\r' => p.skip(1),
            b' ' | b'\t' => {
                let first = {
                    let rem = p.rem();
                    first_not_of_set(rem, 0, b" \t").unwrap_or(rem.len())
                };
                folded_indented_block(p, indentation, len, first)?;
            }
            _ => return Ok(()),
        }
    }
    Ok(())
}

/// C++ `_filter_block_folded_newlines`.
fn folded_newlines<P: Processor>(
    p: &mut P,
    indentation: usize,
    len: usize,
) -> Result<(), FilterError> {
    let mut num_newl = 0usize;
    let mut wpos_at_first_newl = usize::MAX; // npos
    while p.has_more_to(len) {
        match p.curr() {
            b'\n' => {
                num_newl += 1;
                wpos_at_first_newl = folded_newlines_compress(p, num_newl, wpos_at_first_newl);
                block_indentation(p, indentation);
            }
            b' ' | b'\t' => {
                let first = {
                    let rem = p.rem();
                    first_not_of_set(rem, 0, b" \t").unwrap_or(rem.len())
                };
                if num_newl > 0 {
                    p.set_at(wpos_at_first_newl, b'\n');
                }
                if num_newl > 1 {
                    p.set(b'\n');
                }
                folded_indented_block(p, indentation, len, first)?;
                num_newl = 0;
                wpos_at_first_newl = usize::MAX;
            }
            b'\r' => p.skip(1),
            _ => return Ok(()),
        }
    }
    Ok(())
}

fn filter_block_literal_impl<P: Processor>(
    p: &mut P,
    indentation: usize,
    chomp: Chomp,
) -> Result<(), FilterError> {
    let contents_len = handle_all_whitespace(p, chomp);
    if contents_len == 0 {
        return Ok(());
    }
    let contents_len = extend_to_chomp(p, contents_len);
    block_indentation(p, indentation);
    while p.has_more_to(contents_len) {
        match p.curr() {
            b'\n' => {
                p.copy1();
                block_indentation(p, indentation);
            }
            b'\r' => p.skip(1),
            _ => p.copy1(),
        }
    }
    filter_chomp(p, chomp, indentation)
}

fn filter_block_folded_impl<P: Processor>(
    p: &mut P,
    indentation: usize,
    chomp: Chomp,
) -> Result<(), FilterError> {
    let contents_len = handle_all_whitespace(p, chomp);
    if contents_len == 0 {
        return Ok(());
    }
    let contents_len = extend_to_chomp(p, contents_len);
    folded_newlines_leading(p, indentation, contents_len)?;
    while p.has_more_to(contents_len) {
        match p.curr() {
            b'\n' => folded_newlines(p, indentation, contents_len)?,
            b'\r' => p.skip(1),
            _ => p.copy1(),
        }
    }
    filter_chomp(p, chomp, indentation)
}

// ---------------------------------------------------------------------------
// public entry points (srcdst and in-place, matching the C++ engine API)
// ---------------------------------------------------------------------------

fn check_inplace_range(buf_len: usize, len: usize, cap: usize) -> Result<(), FilterError> {
    if len <= cap && cap <= buf_len {
        Ok(())
    } else {
        Err(FilterError::InvalidRange { len, cap, buf_len })
    }
}

macro_rules! entry_points {
    ($filter:ident, $in_place:ident, $style:expr, $($arg:ident : $ty:ty),*) => {
        /// Filter into a separate destination; returns the written length,
        /// or the required length when `dst` was too small.
        pub fn $filter(src: &[u8], dst: &mut [u8], $($arg: $ty),*) -> Result<usize, FilterError> {
            let mut p = SrcDst::new(src, dst);
            $style(&mut p, $($arg),*)?;
            p.finish()
        }

        /// Filter in place: the subject is `buf[..len]`, writes may extend up
        /// to `cap` bytes; returns the filtered length or the required one.
        pub fn $in_place(buf: &mut [u8], len: usize, cap: usize, $($arg: $ty),*) -> Result<usize, FilterError> {
            check_inplace_range(buf.len(), len, cap)?;
            let mut p = InplaceEnd::new(buf, len, cap);
            $style(&mut p, $($arg),*)?;
            p.finish()
        }
    };
}

entry_points!(filter_plain, filter_plain_inplace, filter_plain_impl, indentation: usize);
entry_points!(filter_block_literal, filter_block_literal_inplace, filter_block_literal_impl, indentation: usize, chomp: Chomp);

entry_points!(filter_squoted, filter_squoted_inplace, filter_squoted_impl,);

/// Filter into a separate destination.
pub fn filter_dquoted(src: &[u8], dst: &mut [u8]) -> Result<usize, FilterError> {
    let mut p = SrcDst::new(src, dst);
    filter_dquoted_impl(&mut p)?;
    p.finish()
}

/// Filter in place: the subject is `buf[..len]`, writes may extend up to
/// `cap` bytes; returns the filtered length or the required one.
pub fn filter_dquoted_inplace(
    buf: &mut [u8],
    len: usize,
    cap: usize,
) -> Result<usize, FilterError> {
    check_inplace_range(buf.len(), len, cap)?;
    let mut p = InplaceMid::new(buf, len, cap);
    filter_dquoted_impl(&mut p)?;
    p.finish()
}

/// Filter in place like [`filter_dquoted_inplace`], additionally reporting
/// where to resume when the subject outgrows the buffer.
///
/// The in-place pass rewrites the subject as it filters, so a second pass over
/// the buffer would decode the already-filtered prefix again. On
/// [`DquotedSplit::Capacity`] the buffer instead holds a filtered prefix and
/// the untouched subject tail, which together finish the scalar.
pub fn filter_dquoted_split(buf: &mut [u8], len: usize, cap: usize) -> Result<usize, DquotedSplit> {
    check_inplace_range(buf.len(), len, cap).map_err(DquotedSplit::Error)?;
    let mut p = InplaceMid::new(buf, len, cap);
    if let Err(err) = filter_dquoted_impl(&mut p) {
        return Err(DquotedSplit::Error(err));
    }
    match p.finish() {
        Ok(w) => Ok(w),
        Err(err) => match p.rest {
            Some(rest) => Err(DquotedSplit::Capacity(rest)),
            // Reaching capacity always records a resume point; without one
            // the rewritten buffer cannot be filtered a second time.
            None => Err(DquotedSplit::Error(err)),
        },
    }
}

entry_points!(filter_block_folded, filter_block_folded_inplace, filter_block_folded_impl, indentation: usize, chomp: Chomp);
