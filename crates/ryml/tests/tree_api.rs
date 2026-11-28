//! Phase 3 tree API: lookup, iteration and scalar accessors.
//!
//! The tree structure itself is pinned by the tree-dump differential
//! (`tests/tree_dump.rs`, 1952 cases against the C++ oracle). These tests pin
//! the accessor semantics on top of that structure: which nodes expose a key
//! or a val, how empty/null scalars resolve, how children iterate and how
//! `find_child` behaves with duplicate keys.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::parse;
use ryml::{NodeId, Tree};

fn children(tree: &Tree, parent: NodeId) -> Vec<NodeId> {
    tree.children(parent).collect()
}

#[test]
fn map_lookup_and_accessors() {
    let tree = parse::parse_tree(b"foo: bar\nbaz: 1\n").unwrap();
    let root = tree.root();
    assert!(tree.is_map(root));
    assert!(!tree.is_seq(root));
    assert!(tree.is_container(root));
    assert!(!tree.is_stream(root));
    assert!(!tree.has_key(root));
    assert!(!tree.has_val(root));
    assert_eq!(tree.key(root), None);
    assert_eq!(tree.val(root), None);
    assert_eq!(tree.num_children(root), 2);

    let foo = tree.find_child(root, b"foo").unwrap();
    let baz = tree.find_child(root, b"baz").unwrap();
    assert_eq!(children(&tree, root), vec![foo, baz]);
    assert_eq!(tree.child(root, 0), Some(foo));
    assert_eq!(tree.child(root, 1), Some(baz));
    assert_eq!(tree.child(root, 2), None);
    assert_eq!(tree.find_child(root, b"nope"), None);

    assert!(tree.has_key(foo));
    assert!(tree.has_val(foo));
    assert!(!tree.is_container(foo));
    assert_eq!(tree.key(foo), Some(&b"foo"[..]));
    assert_eq!(tree.val(foo), Some(&b"bar"[..]));
    assert_eq!(tree.key(baz), Some(&b"baz"[..]));
    assert_eq!(tree.val(baz), Some(&b"1"[..]));
    assert_eq!(tree.num_children(foo), 0);
    assert_eq!(children(&tree, foo), Vec::<NodeId>::new());
}

#[test]
fn seq_iteration_order() {
    let tree = parse::parse_tree(b"- a\n- b\n- c\n").unwrap();
    let root = tree.root();
    assert!(tree.is_seq(root));
    let items = children(&tree, root);
    assert_eq!(items.len(), 3);
    let vals: Vec<Option<&[u8]>> = items.iter().map(|&id| tree.val(id)).collect();
    assert_eq!(
        vals,
        vec![Some(&b"a"[..]), Some(&b"b"[..]), Some(&b"c"[..])]
    );
    // A seq child has no key.
    assert_eq!(tree.key(items[0]), None);
    assert!(!tree.has_key(items[0]));
}

#[test]
fn empty_and_null_scalars() {
    let tree = parse::parse_tree(b"a: ~\nb:\nc: ''\n").unwrap();
    let root = tree.root();
    let a = tree.find_child(root, b"a").unwrap();
    let b = tree.find_child(root, b"b").unwrap();
    let c = tree.find_child(root, b"c").unwrap();
    // ryml does not interpret scalars: `~` is stored literally.
    assert_eq!(tree.val(a), Some(&b"~"[..]));
    // `b:` has a null val view and `c: ''` an empty val view; both are set
    // (the VAL bit is on) and resolve to empty bytes, as in C++.
    assert!(tree.has_val(a));
    assert!(tree.has_val(b));
    assert!(tree.has_val(c));
    assert_eq!(tree.val(b), Some(&b""[..]));
    assert_eq!(tree.val(c), Some(&b""[..]));
    assert!(tree.val_is_null(a));
    assert!(tree.val_is_null(b));
    // Quoting suppresses YAML's plain-scalar null spellings and empty null.
    assert!(!tree.val_is_null(c));
}

#[test]
fn null_spellings_match_ryml() {
    let tree = parse::parse_tree(b"[~, null, Null, NULL, Nullx, NULLS, '', '~', \"null\", '',]\n")
        .unwrap();
    let items = children(&tree, tree.root());
    let nulls: Vec<bool> = items.iter().map(|&id| tree.val_is_null(id)).collect();
    assert_eq!(
        nulls,
        [
            true, true, true, true, false, false, false, false, false, false
        ]
    );
}

#[test]
fn refs_and_type_predicates() {
    let tree = parse::parse_tree(b"base: &a value\nref: *a\n").unwrap();
    let root = tree.root();
    let base = tree.find_child(root, b"base").unwrap();
    let alias = tree.find_child(root, b"ref").unwrap();
    assert!(tree.is_keyval(base));
    assert!(!tree.is_val(base));
    assert!(tree.has_anchor(base));
    assert!(tree.has_val_anchor(base));
    assert!(!tree.has_key_anchor(base));
    assert!(tree.is_ref(alias));
    assert!(tree.is_val_ref(alias));
    assert!(!tree.is_key_ref(alias));
    assert_eq!(tree.val_ref(alias), Some(&b"a"[..]));
    assert_eq!(tree.key_ref(alias), None);
    assert_eq!(tree.val_anchor(alias), None);
}

#[test]
fn stream_root_and_documents() {
    let tree = parse::parse_tree(b"---\nfoo: bar\n---\n- 1\n").unwrap();
    let root = tree.root();
    assert!(tree.is_stream(root));
    assert!(!tree.is_map(root));
    assert!(!tree.has_val(root));
    assert_eq!(tree.val(root), None);
    let docs = children(&tree, root);
    assert_eq!(docs.len(), 2);
    assert!(tree.is_map(docs[0]));
    assert!(tree.is_seq(docs[1]));
    assert_eq!(
        tree.val(tree.find_child(docs[0], b"foo").unwrap()),
        Some(&b"bar"[..])
    );
}

#[test]
fn duplicate_keys_first_wins() {
    let tree = parse::parse_tree(b"k: first\nk: second\n").unwrap();
    let root = tree.root();
    let found = tree.find_child(root, b"k").unwrap();
    assert_eq!(tree.val(found), Some(&b"first"[..]));
    // Both entries are still children.
    assert_eq!(tree.num_children(root), 2);
    let vals: Vec<Option<&[u8]>> = tree.children(root).map(|id| tree.val(id)).collect();
    assert_eq!(vals, vec![Some(&b"first"[..]), Some(&b"second"[..])]);
}

#[test]
fn nested_containers_and_flow() {
    let tree = parse::parse_tree(b"a:\n  - x\n  - y\nb: {c: 1}\n").unwrap();
    let root = tree.root();
    let a = tree.find_child(root, b"a").unwrap();
    assert!(tree.is_seq(a));
    assert_eq!(tree.num_children(a), 2);
    assert_eq!(tree.val(tree.child(a, 0).unwrap()), Some(&b"x"[..]));
    assert_eq!(tree.val(tree.child(a, 1).unwrap()), Some(&b"y"[..]));
    let b = tree.find_child(root, b"b").unwrap();
    assert!(tree.is_map(b));
    assert_eq!(tree.val(tree.find_child(b, b"c").unwrap()), Some(&b"1"[..]));
    assert_eq!(tree.find_child(b, b"d"), None);
}

#[test]
fn tag_and_anchor_accessors() {
    let tree = parse::parse_tree(b"a: &anch !!str value\n").unwrap();
    let root = tree.root();
    let a = tree.find_child(root, b"a").unwrap();
    assert_eq!(tree.val_anchor(a), Some(&b"anch"[..]));
    assert_eq!(tree.val_tag(a), Some(&b"!!str"[..]));
    assert_eq!(tree.val(a), Some(&b"value"[..]));
    assert_eq!(tree.key_anchor(a), None);
    assert_eq!(tree.key_tag(a), None);
    // Tags/anchors are absent on nodes that do not carry them.
    assert_eq!(tree.val_anchor(root), None);
    assert_eq!(tree.val_tag(root), None);
}

/// For every parsed tree in the corpus, the three child-access paths must
/// agree: `children()`, `num_children()` and `child(i)`.
#[test]
fn child_access_consistent_corpus() {
    let root_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest =
        std::fs::read_to_string(root_dir.join("fixtures/parse-cases/manifest.txt")).unwrap();
    let mut trees = 0usize;
    for line in manifest.lines() {
        if line.is_empty() {
            continue;
        }
        let (_name, hexym) = line.split_once(' ').unwrap();
        let mut yaml = Vec::new();
        let b = hexym.as_bytes();
        let nib = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => 0,
        };
        let mut i = 0;
        while i + 1 < b.len() {
            yaml.push((nib(b[i]) << 4) | nib(b[i + 1]));
            i += 2;
        }
        let Ok(tree) = parse::parse_tree(&yaml) else {
            continue;
        };
        trees += 1;
        for id in 0..tree.size() {
            let id = NodeId::new(id);
            let kids: Vec<NodeId> = tree.children(id).collect();
            assert_eq!(tree.num_children(id) as usize, kids.len());
            for (i, &k) in kids.iter().enumerate() {
                assert_eq!(tree.child(id, i as u32), Some(k));
            }
            assert_eq!(tree.child(id, kids.len() as u32), None);
            // Every child points back at its parent.
            for k in kids {
                assert_eq!(tree.node(k).parent(), Some(id));
            }
        }
    }
    // 530 of the 1952 corpus cases parse into a tree; the rest are parse
    // errors or tree-handler rejections (e.g. container keys), as pinned by
    // the tree-dump differential.
    assert_eq!(trees, 530, "corpus produced {trees} trees");
}
