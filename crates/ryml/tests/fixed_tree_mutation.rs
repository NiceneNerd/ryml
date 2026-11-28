//! Fixed-tree mutation coverage for the no-alloc library tier.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::{FixedTree, Node, NodeType, Resource, Span};

fn resolved<'t>(tree: &'t FixedTree<'_>, span: Option<Span>) -> &'t [u8] {
    span.and_then(|span| tree.resolve(span, b"")).unwrap_or(&[])
}

#[test]
fn fixed_anchor_ref_mutators() {
    let mut nodes = [Node::default(); 4];
    let mut arena = [0; 96];
    let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let root = tree.root();
    tree.to_map(root);
    let anchored = tree.append_child(root).unwrap();
    let aliased = tree.append_child(root).unwrap();

    tree.set_key(anchored, b"key").unwrap();
    tree.set_val(anchored, b"value").unwrap();
    tree.set_key_tag(anchored, b"!key-tag").unwrap();
    tree.set_val_tag(anchored, b"!val-tag").unwrap();
    tree.set_key_anchor(anchored, b"&key-anchor").unwrap();
    tree.set_val_anchor(anchored, b"&val-anchor").unwrap();
    let node = tree.node(anchored);
    assert!(node.ty().has_key_tag() && node.ty().has_val_tag());
    assert!(node.ty().has_key_anchor() && node.ty().has_val_anchor());
    assert_eq!(resolved(&tree, node.key().tag()), b"!key-tag");
    assert_eq!(resolved(&tree, node.val().tag()), b"!val-tag");
    assert_eq!(resolved(&tree, node.key().anchor()), b"key-anchor");
    assert_eq!(resolved(&tree, node.val().anchor()), b"val-anchor");

    tree.set_key(aliased, b"key-ref").unwrap();
    tree.set_val(aliased, b"value").unwrap();
    tree.set_key_ref(aliased, b"*key-ref", b"").unwrap();
    tree.set_val_ref(aliased, b"*val-ref", b"").unwrap();
    let node = tree.node(aliased);
    assert!(node.ty().is_key_ref() && node.ty().is_val_ref());
    assert_eq!(resolved(&tree, node.key().get()), b"key-ref");
    assert_eq!(resolved(&tree, node.val().get()), b"*val-ref");
    assert_eq!(resolved(&tree, node.key().anchor()), b"key-ref");
    assert_eq!(resolved(&tree, node.val().anchor()), b"val-ref");

    tree.rem_key_anchor(anchored);
    tree.rem_val_anchor(anchored);
    tree.rem_key_ref(aliased);
    tree.rem_val_ref(aliased);
    assert!(
        !tree
            .node(anchored)
            .ty()
            .has_any(NodeType::KEYANCH | NodeType::VALANCH)
    );
    assert!(
        !tree
            .node(aliased)
            .ty()
            .has_any(NodeType::KEYREF | NodeType::VALREF)
    );
}

#[test]
fn failed_keyval_retains_key() {
    let mut nodes = [Node::default(); 1];
    let mut arena = [0; 3];
    let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let root = tree.root();
    let before = tree.node(root).ty();

    let err = tree.to_keyval(root, b"ab", b"cd").unwrap_err();
    assert_eq!(err.resource, Resource::Arena);
    assert_eq!(err.required, Some(4));
    assert_eq!(tree.node(root).ty(), before);
    assert!(tree.node(root).key().get().is_none());
    assert!(tree.node(root).val().get().is_none());
    assert_eq!(tree.arena(), b"ab");
}
