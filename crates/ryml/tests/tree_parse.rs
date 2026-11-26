//! Focused coverage for the root `TreeHandler` and owned-source parsing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::parse::{self, EventSink, ParserOptions, TreeHandler};
use ryml::{NodeId, NodeType, Span, Tree};

fn scalar(tree: &Tree, id: NodeId, key: bool) -> Option<Vec<u8>> {
    let node = tree.node(id);
    let side = if key { node.key() } else { node.val() };
    side.get().map(|span| tree.resolve(span).unwrap().to_vec())
}

fn children(tree: &Tree, parent: NodeId) -> Vec<NodeId> {
    let mut result = Vec::new();
    let mut child = tree.node(parent).first_child();
    while let Some(id) = child {
        result.push(id);
        child = tree.node(id).next_sibling();
    }
    result
}

#[test]
fn flow_tree_filters() {
    let tree = parse::parse_tree(b"[plain, 'single', \"a\\nb\", {key: val}, []]").unwrap();
    assert!(
        tree.node(tree.root())
            .ty()
            .has_all(NodeType::SEQ | NodeType::FLOW_SL)
    );
    let items = children(&tree, tree.root());
    assert_eq!(items.len(), 5);
    assert_eq!(
        scalar(&tree, items[0], false).as_deref(),
        Some(&b"plain"[..])
    );
    assert_eq!(
        scalar(&tree, items[1], false).as_deref(),
        Some(&b"single"[..])
    );
    assert_eq!(
        scalar(&tree, items[2], false).as_deref(),
        Some(&b"a\nb"[..])
    );
    assert!(
        tree.node(items[3])
            .ty()
            .has_all(NodeType::MAP | NodeType::FLOW_SL)
    );
    let member = children(&tree, items[3])[0];
    assert_eq!(scalar(&tree, member, true).as_deref(), Some(&b"key"[..]));
    assert_eq!(scalar(&tree, member, false).as_deref(), Some(&b"val"[..]));
    assert!(
        tree.node(items[4])
            .ty()
            .has_all(NodeType::SEQ | NodeType::FLOW_SL)
    );
    assert_eq!(children(&tree, items[4]), Vec::new());
}

#[test]
fn empty_containers_cleanup() {
    for src in [&b"[]"[..], &b"{}"[..], &b"[{}, []]"[..]] {
        let tree = parse::parse_tree(src).unwrap();
        fn assert_no_notype(tree: &Tree, id: NodeId) {
            assert!(!tree.node(id).ty().is_notype());
            for child in children(tree, id) {
                assert_no_notype(tree, child);
            }
        }
        assert_no_notype(&tree, tree.root());
    }
}

#[test]
fn null_scalar_views() {
    let tree = parse::parse_tree(b"{a:, : b}").unwrap();
    let members = children(&tree, tree.root());
    assert_eq!(members.len(), 2);
    assert!(
        tree.node(members[0])
            .ty()
            .has_all(NodeType::VAL | NodeType::VALNIL)
    );
    assert_eq!(tree.node(members[0]).val().get(), None);
    assert!(
        tree.node(members[1])
            .ty()
            .has_all(NodeType::KEY | NodeType::KEYNIL)
    );
    assert_eq!(tree.node(members[1]).key().get(), None);
}

#[test]
fn graft_scalar_as_key() {
    let mut handler = TreeHandler::new().unwrap();
    handler.begin_seq_val_flow().unwrap();
    handler.set_val_scalar_plain(Span::source(1, 1));
    handler.graft_map_key_flow().unwrap();
    handler.set_val_scalar_plain(Span::source(4, 1));
    handler.end_map_flow(false, NodeType::NOTYPE);
    handler.end_seq_flow(false, NodeType::NOTYPE);
    let mut tree = handler.into_tree();
    tree.set_source(b"[a: b]".to_vec());
    let seq_items = children(&tree, tree.root());
    assert_eq!(seq_items.len(), 1);
    let map = seq_items[0];
    assert!(
        tree.node(map)
            .ty()
            .has_all(NodeType::MAP | NodeType::FLOW_SL)
    );
    assert_eq!(tree.node(map).val().get().map(|s| s.len()), Some(0));
    let members = children(&tree, map);
    assert_eq!(members.len(), 1);
    assert!(
        tree.node(members[0])
            .ty()
            .has_all(NodeType::KEY | NodeType::KEY_PLAIN)
    );
    assert_eq!(scalar(&tree, members[0], true).as_deref(), Some(&b"a"[..]));
    assert_eq!(scalar(&tree, members[0], false).as_deref(), Some(&b"b"[..]));
}

#[test]
fn docs_promote_stream() {
    let tree = parse::parse_tree(b"---\na\n...\n---\nb\n").unwrap();
    assert!(tree.node(tree.root()).ty().is_stream());
    let docs = children(&tree, tree.root());
    assert_eq!(docs.len(), 2);
    for (doc, expected) in docs.into_iter().zip([b"a", b"b"]) {
        assert!(tree.node(doc).ty().has_all(NodeType::DOC | NodeType::VAL));
        assert_eq!(scalar(&tree, doc, false).as_deref(), Some(&expected[..]));
    }
}

#[test]
fn multiline_flow_style() {
    let tree = parse::parse_tree(b"[a,\n b]").unwrap();
    let ty = tree.node(tree.root()).ty();
    assert!(ty.has_any(NodeType::FLOW_ML1 | NodeType::FLOW_MLN));
    assert!(!ty.has_any(NodeType::FLOW_SL));
}

#[test]
fn container_keys_rejected() {
    for src in [&b"{[a]: b}"[..], &b"{{a: b}: c}"[..], &b"[[a]: b]"[..]] {
        let err = parse::parse_tree(src).err().unwrap();
        assert_eq!(err.msg, "ryml trees cannot handle containers as keys");
    }
}

#[test]
fn tag_directive_capacity() {
    let mut src =
        b"%TAG !a! tag:a\n%TAG !b! tag:b\n%TAG !c! tag:c\n%TAG !d! tag:d\n---\nx\n".to_vec();
    assert!(parse::parse_tree(&src).is_ok());
    src =
        b"%TAG !a! tag:a\n%TAG !b! tag:b\n%TAG !c! tag:c\n%TAG !d! tag:d\n%TAG !e! tag:e\n---\nx\n"
            .to_vec();
    assert!(parse::parse_tree(&src).is_err());
}

#[test]
fn borrowed_source_ok() {
    let mut src = b"[value]".to_vec();
    let tree = parse::parse_tree_with(&src, ParserOptions::default()).unwrap();
    src.fill(b'x');
    let item = children(&tree, tree.root())[0];
    assert_eq!(scalar(&tree, item, false).as_deref(), Some(&b"value"[..]));
}

#[test]
fn unfiltered_scalars_raw() {
    let src = br#"["a\nb", 'it''s', plain]"#;
    let tree = parse::parse_tree_with(src, ParserOptions::new().scalar_filtering(false)).unwrap();
    let items = children(&tree, tree.root());
    assert_eq!(items.len(), 3);
    // Only scalars that needed filtering are marked UNFLT (C++ marks in
    // `_maybe_filter_*` only under `sc.needs_filter`).
    for &item in &items[..2] {
        assert!(
            tree.node(item)
                .ty()
                .has_all(NodeType::VAL | NodeType::VAL_UNFILT)
        );
    }
    assert!(
        tree.node(items[2])
            .ty()
            .has_all(NodeType::VAL | NodeType::VAL_PLAIN)
    );
    assert!(!tree.node(items[2]).ty().is_val_unfiltered());
    // Unfiltered scalars keep their raw source bytes, escapes intact (the
    // span excludes the quotes, as in the filtered case).
    assert_eq!(
        scalar(&tree, items[0], false).as_deref(),
        Some(&br#"a\nb"#[..])
    );
    assert_eq!(
        scalar(&tree, items[1], false).as_deref(),
        Some(&b"it''s"[..])
    );
    assert_eq!(
        scalar(&tree, items[2], false).as_deref(),
        Some(&b"plain"[..])
    );

    // Filtering on (the default) produces the decoded bytes instead.
    let tree = parse::parse_tree(src).unwrap();
    let items = children(&tree, tree.root());
    assert_eq!(
        scalar(&tree, items[0], false).as_deref(),
        Some(&b"a\nb"[..])
    );
    assert_eq!(
        scalar(&tree, items[1], false).as_deref(),
        Some(&b"it's"[..])
    );
}

/// A source of repeated `- name: foo\n  x: 1\n` entries: 3 nodes per entry.
fn many_entries(min_size: usize) -> Vec<u8> {
    let mut src = Vec::new();
    while src.len() < min_size {
        src.extend_from_slice(b"- name: foo\n  x: 1\n");
    }
    src
}

#[test]
fn capacity_estimate_reserves() {
    let src = many_entries(200 * 1024);
    assert!(src.len() >= 128 * 1024);
    let full = parse::estimate_tree_capacity(&src) as usize;
    // Each 19-byte entry adds exactly 3 nodes.
    assert_eq!(full, 1 + 3 * (src.len() / 19));

    let tree = parse::parse_tree(&src).unwrap();
    assert_eq!(tree.size() as usize, full);
    // The sampled estimate reserved room up front: no growth past the
    // estimate plus its 25% margin.
    assert!(tree.node_capacity() >= full, "cap {}", tree.node_capacity());
    assert!(
        tree.node_capacity() <= full + full / 4 + 16,
        "cap {}",
        tree.node_capacity()
    );

    // With estimation off, the node array grows by doubling instead.
    let tree = parse::parse_tree_with(&src, ParserOptions::new().estimate_capacity(false)).unwrap();
    assert_eq!(tree.size() as usize, full);
    let cap = tree.node_capacity();
    assert!(cap >= full && cap < 2 * full, "cap {cap}");
    assert_eq!(cap & (cap - 1), 0, "doubling growth keeps a power of two");
}

#[test]
fn estimate_ignores_small() {
    let src = many_entries(1000);
    let tree = parse::parse_tree(&src).unwrap();
    let size = tree.size() as usize;
    assert_eq!(size, 1 + 3 * (src.len() / 19));
    // Below the 128 KiB threshold the source is not sampled: the capacity is
    // the doubling-growth high-water mark (16 -> ... -> 256).
    assert_eq!(tree.node_capacity(), 256);

    // A custom threshold forces reservation even for a small source.
    let mut opts = ParserOptions::new();
    opts = opts.with_estimate_min_size(0);
    let tree = parse::parse_tree_with(&src, opts).unwrap();
    let est = parse::estimate_tree_capacity(&src) as usize;
    assert_eq!(tree.node_capacity(), est + (est - 1) / 4);
}
