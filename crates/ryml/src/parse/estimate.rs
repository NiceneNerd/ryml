//! Source-based node-capacity estimation (port of
//! `src/c4/yml/parse.cpp:146-400`).
//!
//! The estimator counts node-adding bytes (`\n`, `,`, `[`, `{`, and `- ` /
//! `-\n`) with word-at-a-time SWAR arithmetic. Sources larger than four
//! 16 KiB windows are sampled at the start, one third, two thirds and the end,
//! then the count is scaled to the source length. The result is only a hint:
//! it is used to reserve node slots before parsing, never to reject input.

use crate::parse::engine::ParserOptions;
use crate::{CapacityError, Tree};

/// Bytes in each sampled window.
const EST_WINDOW_SIZE: usize = 16 * 1024;
/// Number of sampled windows.
const EST_NUM_WINDOWS: usize = 4;
/// Total sampled bytes.
const EST_SAMPLE_SIZE: usize = EST_NUM_WINDOWS * EST_WINDOW_SIZE;

/// A word with `b` in each of its bytes.
#[inline(always)]
fn bcast(b: u8) -> u64 {
    (u64::MAX / 0xff) * b as u64
}

/// Mark the bytes of `w` that equal `c` with `0x80`; every other byte is 0.
///
/// `x = w ^ bcast(c)` has a zero byte where `w` has `c`. In each byte,
/// `(x & 0x7f) + 0x7f` sets the high bit if one of the low seven bits is set,
/// and cannot carry into the next byte. OR-ing `x` also sets the high bit when
/// the high bit of `x` is set, so the high bit is clear only for a zero byte
/// of `x`.
#[inline(always)]
fn mark_bytes_eq(w: u64, c: u8) -> u64 {
    const LO7: u64 = u64::MAX / 0xff * 0x7f;
    let x = w ^ bcast(c);
    !(((x & LO7).wrapping_add(LO7)) | x | LO7)
}

/// Add up the bytes of `w` as numbers from 0 to 255. The sum is at most
/// `8 * 255`, so it fits in the 16-bit lane that the multiply fills.
#[inline(always)]
fn sum_bytes(w: u64) -> u32 {
    const LO8: u64 = u64::MAX / 0xffff * 0xff;
    const LANES: u64 = u64::MAX / 0xffff;
    let pairs = (w & LO8).wrapping_add((w >> 8) & LO8);
    // The multiply adds all the 16-bit lanes into the top lane.
    (pairs.wrapping_mul(LANES) >> 48) as u32
}

/// Count the nodes that `src` is expected to produce, including the root
/// (C++ `estimate_tree_capacity`).
///
/// The count saturates at `u32::MAX`, the largest representable node id.
pub fn estimate_tree_capacity(src: &[u8]) -> u32 {
    let mut num_nodes: u64 = 1; // root
    let mut i = 0usize;
    // Each step loads two words: the word at `i`, and the word at `i + 1`, to
    // see the byte that follows each dash. Each byte adds at most 1 to its byte
    // of `acc`, so `acc` is summed every 255 words, before a byte can overflow.
    while i + 8 < src.len() {
        let words = (src.len() - i - 1) / 8;
        let e = i + 8 * words.min(255);
        let mut acc: u64 = 0;
        while i < e {
            let w = u64::from_ne_bytes(match src[i..i + 8].try_into() {
                Ok(bytes) => bytes,
                Err(_) => break,
            });
            let next = u64::from_ne_bytes(match src[i + 1..i + 9].try_into() {
                Ok(bytes) => bytes,
                Err(_) => break,
            });
            // '{' or '[': '[' | 0x20 == '{'
            let node = mark_bytes_eq(w, b'\n')
                | mark_bytes_eq(w, b',')
                | mark_bytes_eq(w | bcast(0x20), b'{');
            // "- " or a dash at the end of a line
            let entry =
                mark_bytes_eq(w, b'-') & (mark_bytes_eq(next, b' ') | mark_bytes_eq(next, b'\n'));
            acc = acc.wrapping_add((node | entry) >> 7);
            i += 8;
        }
        num_nodes = num_nodes.saturating_add(sum_bytes(acc) as u64);
    }
    while i < src.len() {
        let c = src[i];
        num_nodes =
            num_nodes.saturating_add((c == b'\n' || c == b',' || c == b'[' || c == b'{') as u64);
        num_nodes = num_nodes.saturating_add(
            (c == b'-' && i + 1 < src.len() && (src[i + 1] == b' ' || src[i + 1] == b'\n')) as u64,
        );
        i += 1;
    }
    num_nodes.min(u32::MAX as u64) as u32
}

/// Estimate the nodes from a sample of the source: count the nodes in each
/// window, then scale the count to the size of `src`
/// (C++ `estimate_tree_capacity_sampled_`).
fn estimate_tree_capacity_sampled(src: &[u8]) -> u64 {
    if src.len() <= EST_SAMPLE_SIZE {
        return estimate_tree_capacity(src) as u64;
    }
    let mut count = 0u64;
    for k in 0..EST_NUM_WINDOWS {
        let pos = k * ((src.len() - EST_WINDOW_SIZE) / (EST_NUM_WINDOWS - 1));
        // -1: each window counts a root
        count += estimate_tree_capacity(&src[pos..pos + EST_WINDOW_SIZE]) as u64 - 1;
    }
    // `count * src.len()` does not fit in 32 bits for a source of a few MB,
    // so scale in 64 bits.
    1 + (count * src.len() as u64) / EST_SAMPLE_SIZE as u64
}

/// Reserve node slots from the source when the options ask for it
/// (C++ `reserve_from_source_`).
///
/// This is called before parsing starts. Growth is skipped when the tree
/// already has room for the estimate, so a caller-reserved tree keeps its
/// capacity.
pub(crate) fn reserve_from_source(
    tree: &mut Tree,
    src: &[u8],
    opts: ParserOptions,
) -> Result<(), CapacityError> {
    if !opts.estimate_capacity_enabled() || src.len() < opts.estimate_capacity_min_size() {
        return Ok(());
    }
    // -1: the root of the source is the destination node, which is already in
    // the tree.
    let num_new = estimate_tree_capacity_sampled(src).saturating_sub(1);
    let size = tree.size() as u64;
    let cap = tree.node_capacity() as u64;
    if size + num_new > cap {
        // Add 25%: too many nodes costs only address space (the tree does not
        // touch nodes it does not use), while too few makes the tree grow while
        // parsing. At least double, as the tree does when it grows by itself.
        let mut next = size + num_new + num_new / 4;
        next = next.max(2 * cap);
        let max_ids = u32::MAX as u64 - 2; // NONE, VALID
        let max_nodes = (usize::MAX / core::mem::size_of::<crate::Node>()) as u64;
        next = next.min(max_ids).min(max_nodes);
        // `next <= max_ids <= u32::MAX`, so it fits in `usize` on every target.
        tree.reserve(next as usize)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::estimate_tree_capacity;

    #[test]
    fn matches_cpp_expected_counts() {
        // Values from ext/rapidyaml/test/test_parser.cpp:611-650.
        assert_eq!(estimate_tree_capacity(b"[]"), 2);
        assert_eq!(estimate_tree_capacity(b"[a]"), 2);
        assert_eq!(estimate_tree_capacity(b"[a, b]"), 3);
        assert_eq!(estimate_tree_capacity(b"[a, b, c]"), 4);
        assert_eq!(estimate_tree_capacity(b"[a, b, c, d]"), 5);
        assert_eq!(estimate_tree_capacity(b"{}"), 2);
        assert_eq!(estimate_tree_capacity(b"{a: 0}"), 2);
        assert_eq!(estimate_tree_capacity(b"{a: 0, b: 1}"), 3);
        assert_eq!(estimate_tree_capacity(b"{a: 0, b: 1, c: 2}"), 4);
        assert_eq!(estimate_tree_capacity(b"{a: 0, b: 1, c: 2, d: 3}"), 5);
        assert_eq!(
            estimate_tree_capacity(b"- {a: 0, b: 1, c: 2, d: 3}\n- a\n- b\n- c\n"),
            13
        );
        assert_eq!(
            estimate_tree_capacity(b"- name: foo\n  x: 1\n- name: bar\n"),
            6
        );
        assert_eq!(estimate_tree_capacity(b"abcdef- x"), 2);
        assert_eq!(estimate_tree_capacity(b"abcdefg- x"), 2);
        assert_eq!(estimate_tree_capacity(b"abcdefg-\n"), 3);
        assert_eq!(estimate_tree_capacity(b"abcdefg-x"), 1);
        assert_eq!(estimate_tree_capacity(b"abcdefg- 2345678"), 2);
        assert_eq!(estimate_tree_capacity(b"abcdefg-"), 1);
        let mut dashes = std::vec::Vec::new();
        for _ in 0..2000 {
            dashes.extend_from_slice(b"-\n");
        }
        assert_eq!(estimate_tree_capacity(&dashes), 4001);
    }

    /// The word path and the byte-wise tail must agree with the reference
    /// byte loop on arbitrary input, including every word alignment.
    #[test]
    fn matches_bytewise_reference() {
        fn bytewise(src: &[u8]) -> u32 {
            let mut n = 1u64;
            for (i, &c) in src.iter().enumerate() {
                n += (c == b'\n' || c == b',' || c == b'[' || c == b'{') as u64;
                n += (c == b'-' && i + 1 < src.len() && (src[i + 1] == b' ' || src[i + 1] == b'\n'))
                    as u64;
            }
            n as u32
        }
        const CHARS: &[u8] = b"- \n,[{a};";
        let mut rng = 12345u32;
        let mut next = || {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rng >> 16
        };
        for iter in 0..20_000usize {
            let len = if iter % 100 == 0 {
                1000 + (next() % 2100) as usize
            } else {
                (next() % 41) as usize
            };
            let mut buf = std::vec::Vec::with_capacity(len);
            for _ in 0..len {
                buf.push(CHARS[(next() as usize) % CHARS.len()]);
            }
            assert_eq!(
                estimate_tree_capacity(&buf),
                bytewise(&buf),
                "mismatch for {:?}",
                core::str::from_utf8(&buf)
            );
        }
    }

    #[test]
    fn sampled_estimate_near_full() {
        let mut src = std::vec::Vec::new();
        while src.len() < 200 * 1024 {
            src.extend_from_slice(b"- name: foo\n  x: 1\n");
        }
        let full = estimate_tree_capacity(&src) as u64;
        let sampled = super::estimate_tree_capacity_sampled(&src);
        assert!(sampled >= full * 9 / 10, "sampled={sampled} full={full}");
        assert!(sampled <= full * 11 / 10, "sampled={sampled} full={full}");
    }
}
