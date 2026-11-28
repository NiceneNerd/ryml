//! Operation-level tree-mutation differential against the C++ oracle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use ryml::{Node, NodeId, NodeType, Origin, Tree, parse};

fn id(index: u32) -> NodeId {
    NodeId::new(index)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn view_mode(tree: &Tree, span: Option<ryml::Span>, mark_origin: bool) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    let bytes = hex(tree.resolve(span).unwrap_or(&[]));
    if mark_origin {
        let origin = match span.origin() {
            Origin::Source => 'S',
            Origin::Arena => 'A',
        };
        format!("{origin}{bytes}")
    } else {
        bytes
    }
}

fn link(id: Option<NodeId>) -> String {
    id.map_or_else(|| "-".to_string(), |id| id.get().to_string())
}

fn write_node_mode(out: &mut String, tree: &Tree, id: NodeId, mark_origin: bool) {
    let node = tree.node(id);
    let mut depth = 0;
    let mut parent = node.parent();
    while let Some(p) = parent {
        depth += 1;
        parent = tree.node(p).parent();
    }
    let ty = node.ty();
    let scalar = |present: bool, span| {
        if present {
            view_mode(tree, span, mark_origin)
        } else {
            "-".to_string()
        }
    };
    out.push_str(&format!(
        "n {} d={} p={} fc={} lc={} ns={} ps={} ty={:08x} k={} kt={} ka={} v={} vt={} va={}\n",
        id.get(),
        depth,
        link(node.parent()),
        link(node.first_child()),
        link(node.last_child()),
        link(node.next_sibling()),
        link(node.prev_sibling()),
        ty.bits(),
        scalar(ty.has_key(), node.key().get()),
        scalar(ty.has_key_tag(), node.key().tag()),
        scalar(ty.has_key_anchor(), node.key().anchor()),
        scalar(ty.has_val(), node.val().get()),
        scalar(ty.has_val_tag(), node.val().tag()),
        scalar(ty.has_val_anchor(), node.val().anchor()),
    ));
    for child in tree.children(id) {
        write_node_mode(out, tree, child, mark_origin);
    }
}

fn write_node(out: &mut String, tree: &Tree, id: NodeId) {
    write_node_mode(out, tree, id, true);
}

fn stage(out: &mut String, name: &str, tree: &Tree) {
    out.push_str(&format!(
        "=== {name}\nsize {}\nroot {}\n",
        tree.size(),
        tree.root().get()
    ));
    write_node(out, tree, tree.root());
}

fn stage_plain(out: &mut String, name: &str, tree: &Tree) {
    out.push_str(&format!(
        "=== {name}\nsize {}\nroot {}\n",
        tree.size(),
        tree.root().get()
    ));
    write_node_mode(out, tree, tree.root(), false);
}

fn storage(out: &mut String, tree: &Tree) {
    out.push_str(&format!(
        "arena {}\na {}\n",
        tree.arena().len(),
        hex(tree.arena())
    ));
    let src = tree.source().unwrap_or(&[]);
    out.push_str(&format!("src {}\ns {}\n", src.len(), hex(src)));
}

fn preorder(tree: &Tree, id: NodeId, out: &mut Vec<NodeId>) {
    out.push(id);
    for child in tree.children(id) {
        preorder(tree, child, out);
    }
}

fn check_hierarchy(tree: &Tree, parent: NodeId) -> u32 {
    let children: Vec<NodeId> = tree.children(parent).collect();
    assert_eq!(tree.node(parent).first_child(), children.first().copied());
    assert_eq!(tree.node(parent).last_child(), children.last().copied());
    let mut count = 1;
    for (pos, child) in children.iter().copied().enumerate() {
        assert_eq!(tree.node(child).parent(), Some(parent));
        assert_eq!(
            tree.node(child).prev_sibling(),
            pos.checked_sub(1).map(|i| children[i])
        );
        assert_eq!(
            tree.node(child).next_sibling(),
            children.get(pos + 1).copied()
        );
        count += check_hierarchy(tree, child);
    }
    count
}

fn render(which: &str) -> String {
    let yaml: &[u8] = match which {
        "mutate" => b"[a, [b, c], d]\n",
        "duplicate" => b"src: [x, {b: y}]\ndst: []\n",
        _ => panic!("unknown case"),
    };
    let mut tree = parse::parse_tree(yaml).unwrap();
    let mut out = String::new();
    stage(&mut out, "initial", &tree);
    if which == "mutate" {
        let inserted = tree.insert_child(id(2), None).unwrap();
        out.push_str(&format!("ret insert {}\n", inserted.get()));
        stage(&mut out, "insert", &tree);
        tree.move_after(id(5), Some(id(1)));
        stage(&mut out, "move-after", &tree);
        tree.move_to(id(4), id(0), Some(id(5)));
        stage(&mut out, "move-to", &tree);
        tree.remove(id(2));
        stage(&mut out, "remove", &tree);
        let appended = tree.append_child(id(0)).unwrap();
        out.push_str(&format!("ret append {}\n", appended.get()));
        tree.reorder();
        stage(&mut out, "reorder", &tree);
        let reused = tree.append_child(id(0)).unwrap();
        out.push_str(&format!("ret reused {}\n", reused.get()));
        stage(&mut out, "reuse", &tree);
    } else {
        let children = tree.duplicate_children(id(1), id(5), None).unwrap();
        out.push_str(&format!("ret children {}\n", children.get()));
        stage(&mut out, "children", &tree);
        let copy = tree.duplicate(id(1), id(0), Some(id(5))).unwrap();
        out.push_str(&format!("ret duplicate {}\n", copy.get()));
        stage(&mut out, "duplicate", &tree);
        tree.remove(id(1));
        let inserted = tree.insert_child(id(0), None).unwrap();
        out.push_str(&format!("ret insert {}\n", inserted.get()));
        stage(&mut out, "remove-insert", &tree);
        tree.reorder();
        stage(&mut out, "reorder", &tree);
    }
    storage(&mut out, &tree);
    out
}

#[test]
fn reorder_corpus_properties() {
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/parse-cases/manifest.txt"),
    )
    .unwrap();
    let mut trees = 0;
    for line in manifest.lines().filter(|line| !line.is_empty()) {
        let (_, encoded) = line.split_once(' ').unwrap();
        let bytes = encoded.as_bytes();
        let nibble = |b: u8| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => panic!("invalid corpus hex"),
        };
        let yaml: Vec<u8> = bytes
            .chunks_exact(2)
            .map(|pair| (nibble(pair[0]) << 4) | nibble(pair[1]))
            .collect();
        let Ok(mut tree) = parse::parse_tree(&yaml) else {
            continue;
        };
        trees += 1;
        let parents: Vec<Option<NodeId>> = (0..tree.size())
            .map(|i| tree.node(id(i)).parent())
            .collect();
        let mut initial_ids = Vec::new();
        preorder(&tree, tree.root(), &mut initial_ids);
        let initial: Vec<(NodeId, Node)> = initial_ids
            .iter()
            .map(|&node| (node, *tree.node(node)))
            .collect();
        let alive = |node: NodeId, removed: &[NodeId]| {
            let mut current = Some(node);
            while let Some(n) = current {
                if removed.contains(&n) {
                    return false;
                }
                current = parents[n.index()];
            }
            true
        };
        let candidates: Vec<NodeId> = initial_ids.iter().skip(1).step_by(3).copied().collect();
        let mut removed = Vec::new();
        for candidate in candidates {
            if alive(candidate, &removed) {
                tree.remove(candidate);
                removed.push(candidate);
            }
        }
        let arena = tree.arena().to_vec();
        tree.reorder();
        assert_eq!(tree.arena(), arena);
        assert_eq!(check_hierarchy(&tree, tree.root()), tree.size());
        let mut actual = Vec::new();
        preorder(&tree, tree.root(), &mut actual);
        let expected: Vec<(NodeId, Node)> = initial
            .iter()
            .copied()
            .filter(|(node, _)| alive(*node, &removed))
            .collect();
        assert_eq!(actual.len(), expected.len());
        for (index, (actual, (old_id, old))) in actual.iter().zip(expected).enumerate() {
            assert_eq!(
                actual.get() as usize,
                index,
                "DFS compaction failed for {old_id:?}"
            );
            let new = tree.node(*actual);
            assert_eq!(new.ty(), old.ty());
            assert_eq!(new.key(), old.key());
            assert_eq!(new.val(), old.val());
        }
    }
    assert_eq!(trees, 530);
}

#[test]
fn cross_tree_deep_copy() {
    let source = parse::parse_tree(b"root: &anch !!seq [!!str 'x y', &map {k: v}]\n").unwrap();
    let mut dest = parse::parse_tree(b"dst: []\n").unwrap();
    let dst = dest.find_child(dest.root(), b"dst").unwrap();
    let copy = dest
        .duplicate_from(&source, id(1), dest.root(), Some(dst))
        .unwrap();
    assert_eq!(dest.key(copy), Some(&b"root"[..]));
    assert_eq!(dest.val_tag(copy), Some(&b"!!seq"[..]));
    assert_eq!(dest.val_anchor(copy), Some(&b"anch"[..]));
    let items: Vec<NodeId> = dest.children(copy).collect();
    assert_eq!(items.len(), 2);
    assert_eq!(dest.val(items[0]), Some(&b"x y"[..]));
    assert_eq!(dest.val_tag(items[0]), Some(&b"!!str"[..]));
    assert_eq!(dest.val_anchor(items[1]), Some(&b"map"[..]));
    let k = dest.find_child(items[1], b"k").unwrap();
    assert_eq!(dest.val(k), Some(&b"v"[..]));

    // Unlike C++'s shallow csubstr copies, the owning Rust tree cannot retain
    // views into another tree. Every present view is copied to dest's arena.
    for node in [copy, items[0], items[1], k] {
        for span in [
            dest.node(node).key().get(),
            dest.node(node).key().tag(),
            dest.node(node).key().anchor(),
            dest.node(node).val().get(),
            dest.node(node).val().tag(),
            dest.node(node).val().anchor(),
        ]
        .into_iter()
        .flatten()
        {
            assert_eq!(span.origin(), Origin::Arena);
        }
    }
    drop(source);
    assert_eq!(dest.val(items[0]), Some(&b"x y"[..]));
    assert_eq!(dest.val(k), Some(&b"v"[..]));
}

#[test]
fn merge_owns_source_scalars() {
    let src = parse::parse_tree(b"!!map {a: &x !!str new, seq: &s [!!str x]}\n").unwrap();
    let mut dst = parse::parse_tree(b"{a: old, seq: [old]}\n").unwrap();
    dst.merge_with(&src).unwrap();
    let a = dst.find_child(dst.root(), b"a").unwrap();
    assert_eq!(dst.val(a), Some(&b"new"[..]));
    assert_eq!(dst.val_tag(a), Some(&b"!!str"[..]));
    assert_eq!(dst.val_anchor(a), Some(&b"x"[..]));
    assert_eq!(
        dst.node(a).val().get().map(|s| s.origin()),
        Some(Origin::Arena)
    );
    assert_eq!(
        dst.node(a).val().tag().map(|s| s.origin()),
        Some(Origin::Arena)
    );
    assert_eq!(
        dst.node(a).val().anchor().map(|s| s.origin()),
        Some(Origin::Arena)
    );
    let seq = dst.find_child(dst.root(), b"seq").unwrap();
    let appended = dst.child(seq, 1).unwrap();
    assert_eq!(dst.val(appended), Some(&b"x"[..]));
    assert_eq!(dst.val_tag(appended), Some(&b"!!str"[..]));
    drop(src);
    assert_eq!(dst.val(a), Some(&b"new"[..]));
    assert_eq!(dst.val(appended), Some(&b"x"[..]));
}

#[test]
fn cross_children_move() {
    let mut source = parse::parse_tree(b"[a, [b, c], d]\n").unwrap();
    let mut dest = parse::parse_tree(b"[]\n").unwrap();
    let last = dest
        .duplicate_children_from(&source, source.root(), dest.root(), None)
        .unwrap();
    assert_eq!(last, id(5));
    assert_eq!(dest.size(), 6);
    let copied: Vec<Option<&[u8]>> = dest.children(dest.root()).map(|n| dest.val(n)).collect();
    assert_eq!(copied[0], Some(&b"a"[..]));
    assert_eq!(copied[2], Some(&b"d"[..]));

    let mut moved_to = parse::parse_tree(b"[]\n").unwrap();
    let moved = moved_to
        .move_from(&mut source, id(2), moved_to.root(), None)
        .unwrap();
    let vals: Vec<Option<&[u8]>> = moved_to.children(moved).map(|n| moved_to.val(n)).collect();
    assert_eq!(vals, vec![Some(&b"b"[..]), Some(&b"c"[..])]);
    let remaining: Vec<Option<&[u8]>> = source
        .children(source.root())
        .map(|n| source.val(n))
        .collect();
    assert_eq!(remaining, vec![Some(&b"a"[..]), Some(&b"d"[..])]);
}

fn render_merge(which: &str) -> String {
    let (dst_yaml, src_yaml): (&[u8], &[u8]) = match which {
        "map" => (
            b"{a: 1, b: {x: 0}, keep: old}\n",
            b"{a: 2, b: {y: 3}, new: [4, 5]}\n",
        ),
        "seq" => (b"[0, {a: 1}]\n", b"[2, 3]\n"),
        "style" => (b"a: b\n", b"'a': 'c'\n"),
        "convert" => (b"{a: {k: v}, b: 1}\n", b"{a: [1, 2]}\n"),
        "tags" => (
            b"{a: old, seq: [old]}\n",
            b"!!map {a: &x !!str new, seq: &s [!!str x]}\n",
        ),
        _ => panic!("unknown merge case"),
    };
    let mut dst = parse::parse_tree(dst_yaml).unwrap();
    let src = parse::parse_tree(src_yaml).unwrap();
    dst.merge_with(&src).unwrap();
    let mut out = String::new();
    stage_plain(&mut out, "merged", &dst);
    out
}

#[test]
#[ignore = "Phase 3 merge differential; run through `gate phase-3`"]
fn merge_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("RYML_ORACLE_BIN not set, skipping");
        return;
    };
    for which in ["map", "seq", "style", "convert", "tags"] {
        let output = Command::new(&bin)
            .args(["tree-merge", which])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = String::from_utf8(output.stdout).unwrap();
        assert_eq!(render_merge(which), expected, "merge case: {which}");
    }
}

#[test]
#[ignore = "Phase 3 mutation differential; run through `gate phase-3`"]
fn mutations_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("RYML_ORACLE_BIN not set, skipping");
        return;
    };
    for which in ["mutate", "duplicate"] {
        let output = Command::new(&bin)
            .args(["tree-mutate", which])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = String::from_utf8(output.stdout).unwrap();
        let actual = render(which);
        assert_eq!(actual, expected, "mutation case: {which}");
    }
}

/// D21 content-mutator scenario, mirroring `oracle-cpp tree-build` exactly:
/// `build` constructs a tree from scratch (roead-style to_map/append/
/// set_key/set_val/tags/anchors/refs/change_type/set_type_flags/to_*),
/// `retag` reworks a parsed tree.
fn render_build(which: &str) -> String {
    let mut out = String::new();
    if which == "build" {
        let mut tree = Tree::new().unwrap();
        stage(&mut out, "initial", &tree);
        tree.to_map(tree.root());
        stage(&mut out, "to-map", &tree);
        let a = tree.append_child(tree.root()).unwrap();
        tree.set_key(a, b"a").unwrap();
        tree.set_val(a, b"1").unwrap();
        stage(&mut out, "kv", &tree);
        let b = tree.append_child(tree.root()).unwrap();
        tree.set_key(b, b"b").unwrap();
        let ch = tree.change_type(b, NodeType::SEQ | NodeType::FLOW_SL);
        out.push_str(&format!("ret change {}\n", ch as u32));
        let c = tree.append_child(b).unwrap();
        tree.set_val(c, b"x").unwrap();
        tree.set_val_tag(c, b"!str").unwrap();
        tree.set_type_flags(c, NodeType::VAL_DQUO);
        let d = tree.append_child(b).unwrap();
        tree.set_val(d, b"y").unwrap();
        stage(&mut out, "seq", &tree);
        let ch2 = tree.change_type(b, NodeType::MAP);
        out.push_str(&format!("ret change2 {}\n", ch2 as u32));
        stage(&mut out, "unseq", &tree);
        let g = tree.append_child(tree.root()).unwrap();
        tree.set_key(g, b"g").unwrap();
        let ch3 = tree.change_type(g, NodeType::SEQ | NodeType::FLOW_SL);
        out.push_str(&format!("ret change3 {}\n", ch3 as u32));
        let h = tree.append_child(g).unwrap();
        tree.to_val(h, b"v").unwrap();
        let j = tree.append_child(g).unwrap();
        tree.to_seq(j);
        let k = tree.append_child(j).unwrap();
        tree.set_val(k, b"w").unwrap();
        let i = tree.append_child(tree.root()).unwrap();
        tree.to_keyval(i, b"k", b"v2").unwrap();
        tree.set_key_tag(i, b"!kt").unwrap();
        tree.set_key_style(i, NodeType::KEY_SQUO);
        tree.set_val_style(i, NodeType::VAL_SQUO);
        tree.set_container_style(g, NodeType::BLOCK);
        let an = tree.append_child(tree.root()).unwrap();
        tree.set_key(an, b"an").unwrap();
        tree.set_val_anchor(an, b"&anch").unwrap();
        let rf = tree.append_child(tree.root()).unwrap();
        tree.set_key(rf, b"rf").unwrap();
        tree.set_val_ref(rf, b"*anch").unwrap();
        stage(&mut out, "built", &tree);
        tree.rem_val_anchor(an);
        tree.rem_val_ref(rf);
        stage(&mut out, "rem", &tree);
        storage(&mut out, &tree);
    } else {
        let yaml = b"a: &x !!str old\nb: *x\nc: [1, 2]\n";
        let mut tree = parse::parse_tree(yaml).unwrap();
        stage(&mut out, "initial", &tree);
        let root = tree.root();
        let ra = tree.find_child(root, b"a").unwrap();
        tree.set_val(ra, b"new").unwrap();
        tree.set_val_tag(ra, b"!t").unwrap();
        tree.set_key_tag(ra, b"!kt").unwrap();
        tree.set_type_flags(ra, NodeType::KEY_DQUO);
        stage(&mut out, "a", &tree);
        let rb = tree.find_child(root, b"b").unwrap();
        tree.set_val_ref(rb, b"*x").unwrap();
        stage(&mut out, "b-ref-same", &tree);
        tree.set_val_ref(rb, b"*zz").unwrap();
        stage(&mut out, "b-ref-new", &tree);
        let rc = tree.find_child(root, b"c").unwrap();
        let ch = tree.change_type(rc, NodeType::MAP | NodeType::FLOW_SL);
        out.push_str(&format!("ret change {}\n", ch as u32));
        stage(&mut out, "c", &tree);
        let ch = tree.change_type(rc, NodeType::VAL);
        out.push_str(&format!("ret change-val {}\n", ch as u32));
        tree.set_val(rc, b"v").unwrap();
        stage(&mut out, "c-toval", &tree);
        storage(&mut out, &tree);
    }
    out
}

#[test]
#[ignore = "D21 mutator differential; run through `gate phase-7`"]
fn build_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("RYML_ORACLE_BIN not set, skipping");
        return;
    };
    for which in ["build", "retag"] {
        let output = Command::new(&bin)
            .args(["tree-build", which])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = String::from_utf8(output.stdout).unwrap();
        let actual = render_build(which);
        assert_eq!(actual, expected, "build case: {which}");
    }
}

#[test]
fn setters_copy_into_arena() {
    let mut tree = Tree::new().unwrap();
    tree.to_map(tree.root());
    let a = tree.append_child(tree.root()).unwrap();
    tree.set_key(a, b"key").unwrap();
    tree.set_val(a, b"value").unwrap();
    tree.set_val_tag(a, b"!tag").unwrap();
    tree.set_val_anchor(a, b"&anch").unwrap();
    // Every setter view is arena-owned, so the tree outlives the inputs.
    for span in [
        tree.node(a).key().get(),
        tree.node(a).val().get(),
        tree.node(a).val().tag(),
        tree.node(a).val().anchor(),
    ]
    .into_iter()
    .flatten()
    {
        assert_eq!(span.origin(), Origin::Arena);
    }
    assert_eq!(tree.key(a), Some(&b"key"[..]));
    assert_eq!(tree.val(a), Some(&b"value"[..]));
    assert_eq!(tree.val_tag(a), Some(&b"!tag"[..]));
    // The anchor view drops the leading '&', the arena keeps it.
    assert_eq!(tree.val_anchor(a), Some(&b"anch"[..]));
    assert_eq!(tree.arena(), b"keyvalue!tag&anch");
    assert_eq!(tree.arena_len(), 17);
    assert_eq!(tree.len(), 2);
    assert!(!tree.is_empty());

    // An empty val is present-but-empty, not unset (null vs empty view).
    let e = tree.append_child(tree.root()).unwrap();
    tree.set_key(e, b"").unwrap();
    tree.set_val(e, b"").unwrap();
    assert_eq!(tree.key(e), Some(&b""[..]));
    assert_eq!(tree.val(e), Some(&b""[..]));
    assert!(tree.has_key(e) && tree.has_val(e));
}

#[test]
fn change_type_and_styles() {
    let mut tree = parse::parse_tree(b"[a, {b: c}]\n").unwrap();
    let root = tree.root();
    let seq_child = tree.child(root, 1).unwrap();
    // Same kind: no-op returning false, children kept.
    assert!(!tree.change_type(root, NodeType::SEQ | NodeType::FLOW_SL));
    assert_eq!(tree.num_children(root), 2);
    // Map -> flow seq: children removed, style bit applied.
    assert!(tree.change_type(seq_child, NodeType::SEQ | NodeType::FLOW_SL));
    assert!(tree.is_seq(seq_child));
    assert_eq!(tree.num_children(seq_child), 0);
    let ty = tree.node(seq_child).ty();
    assert!(ty.has_any(NodeType::FLOW_SL));
    assert!(ty.has_none(NodeType::MAP | NodeType::VAL));
    // Raw flag OR / remove.
    tree.set_type_flags(seq_child, NodeType::VAL_DQUO);
    assert!(tree.node(seq_child).ty().has_any(NodeType::VAL_DQUO));
    tree.rem_type_flags(seq_child, NodeType::VAL_DQUO);
    assert!(tree.node(seq_child).ty().has_none(NodeType::VAL_DQUO));
    // Style setters replace only their style mask.
    tree.set_val_style(seq_child, NodeType::VAL_SQUO);
    assert_eq!(tree.node(seq_child).ty().val_style(), NodeType::VAL_SQUO);
    tree.set_key_style(seq_child, NodeType::KEY_DQUO);
    assert_eq!(tree.node(seq_child).ty().key_style(), NodeType::KEY_DQUO);
    tree.set_container_style(seq_child, NodeType::BLOCK);
    let ty = tree.node(seq_child).ty();
    assert!(ty.has_all(NodeType::BLOCK));
    assert!(ty.has_none(NodeType::FLOW_SL));
    // to_keyval replaces type and both scalars.
    let v = tree.append_child(root).unwrap();
    tree.to_keyval(v, b"k", b"v").unwrap();
    assert!(tree.node(v).ty().is_keyval());
    assert_eq!(tree.key(v), Some(&b"k"[..]));
    assert_eq!(tree.val(v), Some(&b"v"[..]));
}

#[test]
fn ref_scalar_replacement() {
    let mut tree = parse::parse_tree(b"b: *x\n").unwrap();
    let root = tree.root();
    let rb = tree.find_child(root, b"b").unwrap();
    // The parsed scalar is "*x": it ends with the anchor name "x", so the
    // scalar view is kept and only the anchor view moves to the arena.
    tree.set_val_ref(rb, b"*x").unwrap();
    let node = tree.node(rb);
    assert!(node.ty().has_any(NodeType::VALREF));
    assert_eq!(node.val().get().map(|s| s.origin()), Some(Origin::Source));
    assert_eq!(node.val().anchor().map(|s| s.origin()), Some(Origin::Arena));
    assert_eq!(tree.val(rb), Some(&b"*x"[..]));
    // A different anchor name replaces the scalar too.
    tree.set_val_ref(rb, b"*zz").unwrap();
    assert_eq!(tree.val(rb), Some(&b"*zz"[..]));
    assert_eq!(
        tree.node(rb).val().get().map(|s| s.origin()),
        Some(Origin::Arena)
    );
    // rem_val_ref clears the anchor view and the flag, keeping the scalar.
    tree.rem_val_ref(rb);
    assert!(tree.node(rb).ty().has_none(NodeType::VALREF));
    assert_eq!(tree.node(rb).val().anchor(), None);
    assert_eq!(tree.val(rb), Some(&b"*zz"[..]));
}

#[test]
fn fixed_tree_mutators_capacity() {
    use ryml::FixedTree;
    let mut nodes = vec![Node::default(); 8];
    let mut arena = vec![0u8; 8];
    let mut tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let root = tree.root();
    tree.to_map(root);
    assert!(tree.node(root).ty().is_map());
    let a = tree.append_child(root).unwrap();
    tree.set_key(a, b"ab").unwrap();
    tree.set_val(a, b"cd").unwrap();
    fn view<'t>(tree: &'t FixedTree<'_>, span: Option<ryml::Span>) -> &'t [u8] {
        span.and_then(|s| tree.resolve(s, b"")).unwrap_or(&[])
    }
    assert_eq!(view(&tree, tree.node(a).key().get()), b"ab");
    assert_eq!(view(&tree, tree.node(a).val().get()), b"cd");
    assert_eq!(tree.arena(), b"abcd");
    // A ref resolves its current scalar against the caller's source.
    let src = b"*old";
    tree.set_val_ref(a, b"*old", src).unwrap();
    assert_eq!(view(&tree, tree.node(a).val().get()), b"*old");
    // The 8-byte arena is now full: further copies fail with the requirement.
    let err = tree.set_val(a, b"xyz").unwrap_err();
    assert_eq!(err.resource, ryml::Resource::Arena);
    assert_eq!(err.required, Some(11));
    // Type mutators work without arena space.
    tree.set_type_flags(a, NodeType::VAL_DQUO);
    assert!(tree.node(a).ty().has_any(NodeType::VAL_DQUO));
    assert!(tree.change_type(a, NodeType::SEQ));
    assert!(tree.node(a).ty().is_seq());
    assert_eq!(tree.len(), 2);
    assert_eq!(tree.arena_len(), 8);
}
