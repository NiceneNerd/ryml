//! SWAR byte scanning helpers.
//!
//! Find the first byte equal to X, or X or Y, or any of a set of bytes.
//! Tests eight bytes per iteration using bit tricks instead of one byte at a time.

/// Low bit of every byte.
const LO: u64 = 0x0101_0101_0101_0101;
/// High bit of every byte.
const HI: u64 = 0x8080_8080_8080_8080;

/// Flag (with the high bit) every byte of `word` which is zero.
///
/// This can also flag a 0x01 byte immediately after a zero through a borrow.
/// That is harmless for the first-positive-match scans: the preceding zero is
/// already a match. Inverted scans use [`zero_byte_mask_exact`] instead.
#[inline(always)]
fn zero_byte_mask(word: u64) -> u64 {
    word.wrapping_sub(LO) & !word & HI
}

/// Flag every byte of `word` which equals `needle`.
#[inline(always)]
fn eq_mask(word: u64, needle: u8) -> u64 {
    zero_byte_mask(word ^ (u64::from(needle) * LO))
}

/// Exact zero-byte mask for inverted scans, where a false match would hide a
/// byte which must be returned.
#[inline(always)]
fn zero_byte_mask_exact(word: u64) -> u64 {
    // Adding within the low seven bits cannot carry between bytes.
    const LOW7: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    let nonzero = ((word & LOW7).wrapping_add(LOW7) | word) & HI;
    !nonzero & HI
}

#[inline(always)]
fn eq_mask_exact(word: u64, needle: u8) -> u64 {
    zero_byte_mask_exact(word ^ (u64::from(needle) * LO))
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
/// Used by the parser's two-byte scans.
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
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let mask = eq_mask(word, a) | eq_mask(word, b) | eq_mask(word, c);
        if mask != 0 {
            return Some(i + first_flagged(mask));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&x| x == a || x == b || x == c)
        .map(|p| i + p)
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

/// The first index where `haystack` equals any of the seven set bytes
/// (duplicated entries are harmless).
#[inline]
pub fn find_any7(haystack: &[u8], set: [u8; 7]) -> Option<usize> {
    let [a, b, c, d, e, f, g] = set;
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let mask = eq_mask(word, a)
            | eq_mask(word, b)
            | eq_mask(word, c)
            | eq_mask(word, d)
            | eq_mask(word, e)
            | eq_mask(word, f)
            | eq_mask(word, g);
        if mask != 0 {
            return Some(i + first_flagged(mask));
        }
        i += 8;
    }
    haystack[i..]
        .iter()
        .position(|&x| x == a || x == b || x == c || x == d || x == e || x == f || x == g)
        .map(|p| i + p)
}

/// The first index where `haystack` is neither `a` nor `b`.
#[inline]
pub fn find_not_any2(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    let mut i = 0usize;
    while i + 8 <= haystack.len() {
        let word = word_at(haystack, i);
        let matching = eq_mask_exact(word, a) | eq_mask_exact(word, b);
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
        let matching = eq_mask_exact(word_at(haystack, i), needle);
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
    fn find_not_after_match() {
        for excluded in [0, 1, b' ', b'!', b'#', b':', 0x7f, 0x80, 0xff] {
            for next in 0..=u8::MAX {
                let buf = [
                    excluded, next, excluded, next, excluded, next, excluded, next,
                ];
                let expected1 = buf.iter().position(|&b| b != excluded);
                let expected2 = buf.iter().position(|&b| b != excluded && b != b'\t');
                assert_eq!(find_not_byte(&buf, excluded), expected1);
                assert_eq!(find_not_any2(&buf, excluded, b'\t'), expected2);
            }
        }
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
