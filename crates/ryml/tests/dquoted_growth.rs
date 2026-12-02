//! Double-quoted scalars whose filtered form outgrows the source.
//!
//! `\L` and `\P` turn two source bytes into three, so the in-place filter can
//! run out of room partway through a scalar. The filter has already rewritten
//! the prefix it managed to filter by then, and only the unconsumed tail is
//! still the original subject; finishing the scalar has to use that tail.

#![cfg(feature = "alloc")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::filter::{self, DquotedRest, DquotedSplit, FilterError};
use ryml::parse::{self, FixedParserScratch, State, TagCacheEntry};
use ryml::{FixedTree, Node, Tree};

fn value_at(tree: &Tree) -> String {
    let root = tree.root();
    let id = tree.node(root).first_child().unwrap_or(root);
    let span = tree.node(id).val().get().unwrap();
    String::from_utf8(tree.resolve(span).unwrap().to_vec()).unwrap()
}

fn value(doc: &str) -> String {
    let tree = parse::parse_tree(doc.as_bytes())
        .unwrap_or_else(|err| panic!("{doc:?} failed to parse: {err}"));
    value_at(&tree)
}

#[test]
fn backslash_then_growth() {
    // The in-place filter decodes `\\` and the first `\P`, then runs out of
    // room at the last one. Re-filtering the rewritten prefix would decode
    // the escaped backslash a second time and need more room than reported.
    assert_eq!(
        value("k: \"v\\\\PPv\\P v\\P\"\n"),
        "v\\PPv\u{2029} v\u{2029}"
    );
}

#[test]
fn growth_at_start() {
    // No slack at all: the in-place filter stops before writing anything.
    assert_eq!(value("k: \"\\P\\P\"\n"), "\u{2029}\u{2029}");
    assert_eq!(value("k: \"\\P\"\n"), "\u{2029}");
    assert_eq!(value("k: \"\\L\"\n"), "\u{2028}");
}

#[test]
fn growth_before_shrinkage() {
    // The filtered scalar fits the subject, but the in-place filter still
    // runs out of room at the `\L` because there is no slack yet.
    assert_eq!(value("k: \"\\L\\n\\n\\n\\n\"\n"), "\u{2028}\n\n\n\n");
}

#[test]
fn growth_after_shorthand() {
    assert_eq!(value("k: \"\\v\\P\\P\"\n"), "\u{b}\u{2029}\u{2029}");
    assert_eq!(value("k: \"\\n\\L\\L\"\n"), "\n\u{2028}\u{2028}");
}

#[test]
fn keys_and_flow() {
    let tree = parse::parse_tree(b"{\"v\\\\PPv\\P v\\P\": \"\\L\\P\"}\n").unwrap();
    let member = tree.node(tree.root()).first_child().unwrap();
    let node = tree.node(member);
    assert_eq!(
        tree.resolve(node.key().get().unwrap()).unwrap(),
        b"v\\PPv\xe2\x80\xa9 v\xe2\x80\xa9"
    );
    assert_eq!(
        tree.resolve(node.val().get().unwrap()).unwrap(),
        b"\xe2\x80\xa8\xe2\x80\xa9"
    );

    let tree = parse::parse_tree(b"[\"v\\\\PPv\\P v\\P\"]\n").unwrap();
    assert_eq!(value_at(&tree), "v\\PPv\u{2029} v\u{2029}");
}

#[test]
fn growth_after_folded_line() {
    assert_eq!(value("k: \"a\n  \\P b\"\n"), "a \u{2029} b");
    assert_eq!(value("k: \"a\n  \\P\\P b\"\n"), "a \u{2029}\u{2029} b");
}

#[test]
fn growing_scalars_survive_reemission() {
    for doc in [
        "k: \"v\\\\PPv\\P v\\P\"\n",
        "k: \"\\L\\n\\n\\n\\n\"\n",
        "k: \"\\v\\P\\P\"\n",
    ] {
        let tree = parse::parse_tree(doc.as_bytes()).unwrap();
        let text = ryml::emit::emit_yaml_vec(&tree, tree.root(), Default::default()).unwrap();
        let reparsed = parse::parse_tree(&text)
            .unwrap_or_else(|err| panic!("re-emitted {doc:?} failed: {err}"));
        assert_eq!(value_at(&reparsed), value_at(&tree), "{doc:?}");
    }
}

/// Filter a subject into a separate destination, or `None` when malformed.
fn reference(subject: &[u8]) -> Option<Vec<u8>> {
    let mut dst = vec![0u8; 4 * subject.len() + 8];
    match filter::filter_dquoted(subject, &mut dst) {
        Ok(w) => {
            dst.truncate(w);
            Some(dst)
        }
        Err(_) => None,
    }
}

/// Finish a scalar the in-place filter could not hold, the way the parser
/// does: the filtered prefix, then the untouched tail.
fn finish_split(buf: &[u8], rest: DquotedRest) -> Option<Vec<u8>> {
    let tail = &buf[rest.tail..rest.end];
    let needed = match filter::filter_dquoted(tail, &mut []) {
        Ok(w) => w,
        Err(FilterError::Capacity { required }) => required,
        Err(_) => return None,
    };
    let mut dst = vec![0u8; needed];
    let w = filter::filter_dquoted(tail, &mut dst).ok()?;
    let mut out = buf[..rest.prefix].to_vec();
    out.extend_from_slice(&dst[..w]);
    Some(out)
}

#[test]
fn split_matches_srcdst() {
    const ALPHABET: &[u8] = b"a\\LPnvx0 \n\"\t";
    for extra_cap in [0usize, 3] {
        for len in 1..=4usize {
            let total = ALPHABET.len().pow(len as u32);
            for index in 0..total {
                let mut code = index;
                let mut subject = Vec::with_capacity(len);
                for _ in 0..len {
                    subject.push(ALPHABET[code % ALPHABET.len()]);
                    code /= ALPHABET.len();
                }
                let expected = reference(&subject);
                let mut buf = vec![0u8; len + extra_cap];
                buf[..len].copy_from_slice(&subject);
                match filter::filter_dquoted_split(&mut buf, len, len + extra_cap) {
                    Ok(w) => {
                        let expected = expected.unwrap_or_else(|| {
                            panic!("{subject:?}: in place succeeded, srcdst failed")
                        });
                        assert_eq!(&buf[..w], expected.as_slice(), "{subject:?}");
                    }
                    Err(DquotedSplit::Capacity(rest)) => {
                        assert_eq!(
                            finish_split(&buf, rest),
                            expected,
                            "{subject:?} split {rest:?}"
                        );
                    }
                    Err(DquotedSplit::Error(_)) => {
                        assert!(expected.is_none(), "{subject:?} parsed by srcdst");
                    }
                }
            }
        }
    }
}

#[test]
fn growth_in_fixed_storage() {
    let doc = b"k: \"v\\\\PPv\\P v\\P\"\n";
    let probe = parse::parse_tree(doc).unwrap();
    let mut source = doc.to_vec();
    let mut nodes = vec![Node::default(); 8];
    let mut arena = vec![0; probe.arena().len()];
    let mut states = vec![State::default(); 8];
    let mut tags = vec![TagCacheEntry::default(); 4];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let tree = parse::parse_fixed_tree(tree, &mut source, &mut scratch).unwrap();
    let id = tree.node(tree.root()).first_child().unwrap();
    let span = tree.node(id).val().get().unwrap();
    assert_eq!(
        tree.resolve(span, &source).unwrap(),
        b"v\\PPv\xe2\x80\xa9 v\xe2\x80\xa9"
    );
}
