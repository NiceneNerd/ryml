//! SWAR byte scanning helpers.
//!
//! The scanners only need "find the first byte equal to X" and "find the
//! first byte equal to X or Y". A plain byte loop costs about one iteration
//! per byte; these helpers test eight bytes per iteration with the standard
//! "has a zero byte" bit trick, which keeps the port within reach of (and
//! for the longer scans ahead of) the C++ byte loops.
//!
//! Everything here is safe Rust: the eight-byte reads go through
//! `copy_from_slice` into a fixed array.

/// Low bit of every byte.
const LO: u64 = 0x0101_0101_0101_0101;
/// High bit of every byte.
const HI: u64 = 0x8080_8080_8080_8080;

/// Flag (with the high bit) every byte of `word` which is zero.
#[inline(always)]
fn zero_byte_mask(word: u64) -> u64 {
    word.wrapping_sub(LO) & !word & HI
}

/// Flag every byte of `word` which equals `needle`.
#[inline(always)]
fn eq_mask(word: u64, needle: u8) -> u64 {
    zero_byte_mask(word ^ (u64::from(needle) * LO))
}

/// Index of the first flagged byte in a mask built by `eq_mask`/`zero_byte_mask`.
#[inline(always)]
fn first_flagged(mask: u64) -> usize {
    // The mask flags bit 7 of the matching byte; the bytes are packed in
    // little-endian order, so the lowest flag is the earliest byte.
    (mask.trailing_zeros() / 8) as usize
}

/// Read eight bytes at `pos` as a little-endian word.
#[inline(always)]
fn word_at(haystack: &[u8], pos: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&haystack[pos..pos + 8]);
    u64::from_le_bytes(bytes)
}

/// The first index at or after 0 where `haystack` equals `needle`.
#[inline]
pub fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let mask = eq_mask(word_at(haystack, i), needle);
        if mask != 0 {
            return Some(i + first_flagged(mask));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&b| b == needle)
        .map(|p| i + p)
}

/// The first index where `haystack` equals `a` or `b`.
///
/// Only the parser (alloc tier) needs the two-byte scan today.
#[cfg_attr(not(feature = "alloc"), allow(dead_code))]
#[inline]
pub fn find_byte2(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let mask = eq_mask(word, a) | eq_mask(word, b);
        if mask != 0 {
            return Some(i + first_flagged(mask));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&c| c == a || c == b)
        .map(|p| i + p)
}

/// The first index where `haystack` equals one of `a`, `b` or `c`.
#[inline]
pub fn find_byte3(haystack: &[u8], a: u8, b: u8, c: u8) -> Option<usize> {
    find_any5(haystack, [a, b, c, c, c])
}

/// The first index where `haystack` equals any of the five set bytes
/// (duplicated entries are harmless).
#[inline]
pub fn find_any5(haystack: &[u8], set: [u8; 5]) -> Option<usize> {
    let [a, b, c, d, e] = set;
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let mask = eq_mask(word, a)
            | eq_mask(word, b)
            | eq_mask(word, c)
            | eq_mask(word, d)
            | eq_mask(word, e);
        if mask != 0 {
            return Some(i + first_flagged(mask));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&x| x == a || x == b || x == c || x == d || x == e)
        .map(|p| i + p)
}

/// The first index where `haystack` is neither `a` nor `b`.
#[inline]
pub fn find_not_any2(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let matching = eq_mask(word, a) | eq_mask(word, b);
        let other = !matching & HI;
        if other != 0 {
            return Some(i + first_flagged(other));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&x| x != a && x != b)
        .map(|p| i + p)
}

/// The first index where `haystack` is not `needle`.
#[inline]
pub fn find_not_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let matching = eq_mask(word_at(haystack, i), needle);
        let other = !matching & HI;
        if other != 0 {
            return Some(i + first_flagged(other));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&x| x != needle)
        .map(|p| i + p)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    extern crate alloc;
    use alloc::vec;

    #[test]
    fn find_byte_matches_position() {
        let haystacks: [&[u8]; 8] = [
            b"",
            b"a",
            b"\n",
            b"abcdefg\n",
            b"abcdefgh\n",
            b"abcdefghi\n",
            b"no newline at all",
            b"0123456789abcdef\n0123456789abcdef\n",
        ];
        for haystack in haystacks {
            assert_eq!(
                find_byte(haystack, b'\n'),
                haystack.iter().position(|&b| b == b'\n')
            );
        }
    }

    #[test]
    fn scans_every_offset() {
        // Exercise every alignment of the needle relative to the SWAR words.
        for prefix in 0..40usize {
            let mut buf = vec![b'x'; prefix];
            buf.push(b'{');
            buf.extend_from_slice(b"yyyyyyyyyyyy");
            assert_eq!(find_byte(&buf, b'{'), Some(prefix));
            assert_eq!(find_byte(&buf, b'}'), None);
            assert_eq!(find_byte2(&buf, b'}', b'{'), Some(prefix));
            assert_eq!(find_byte3(&buf, b'}', b'z', b'{'), Some(prefix));
            assert_eq!(find_any5(&buf, *b"}z{{{"), Some(prefix));
            assert_eq!(find_not_byte(&buf, b'x'), Some(prefix));
            assert_eq!(find_not_any2(&buf, b'x', b'q'), Some(prefix));
        }
        let all_x = vec![b'x'; 24];
        assert_eq!(find_not_byte(&all_x, b'x'), None);
        assert_eq!(find_not_any2(&all_x, b'x', b'q'), None);
    }

    #[test]
    fn non_ascii_is_bytewise() {
        let buf = "héllo\u{2028}wörld\"tail".as_bytes();
        let quote = buf.iter().position(|&b| b == b'"').unwrap();
        assert_eq!(find_byte(buf, b'"'), Some(quote));
        assert_eq!(find_byte2(buf, b'\\', b'"'), Some(quote));
        assert_eq!(find_byte(buf, b'\n'), None);
    }
}
