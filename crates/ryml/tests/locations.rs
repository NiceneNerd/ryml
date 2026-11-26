//! Phase 2 slice 8: source-location tracking on the tree API.
//!
//! Ports the observable expectations of `ext/rapidyaml/test/test_location.cpp`
//! to the owning-tree API. Locations are zero-based, matching ryml.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::parse::{self, ParserOptions};
use ryml::{NodeId, Tree};

fn parse_loc(src: &[u8]) -> Tree {
    parse::parse_tree_with(src, ParserOptions::new().locations(true)).unwrap()
}

fn child(tree: &Tree, parent: NodeId, index: usize) -> NodeId {
    let mut cur = tree.node(parent).first_child().expect("child");
    for _ in 0..index {
        cur = tree.node(cur).next_sibling().expect("sibling");
    }
    cur
}

fn keyed(tree: &Tree, parent: NodeId, key: &[u8]) -> NodeId {
    let mut cur = tree.node(parent).first_child().expect("child");
    loop {
        let k = tree.node(cur).key().get().expect("key");
        if tree.resolve(k) == Some(key) {
            return cur;
        }
        cur = tree.node(cur).next_sibling().expect("key not found");
    }
}

/// `_checkloc`: line/col are zero-based and `loc.offset` points at `text`.
///
/// Line starts are computed from the *original* subject: the newline table is
/// snapshotted before parsing, while in-place scalar filtering may shift
/// bytes in the tree's source copy. The text check runs against the mutated
/// source at `loc.offset`, like C++ checking the arena.
fn check_at(tree: &Tree, orig: &[u8], node: NodeId, line: usize, col: usize, text: &[u8]) {
    let loc = tree
        .location(node)
        .unwrap_or_else(|| panic!("no location for {node:?}"));
    assert_eq!((loc.line, loc.col), (line, col), "location of {node:?}");
    let line_start = if line == 0 {
        0
    } else {
        orig.iter()
            .enumerate()
            .filter(|&(_, b)| *b == b'\n')
            .nth(line - 1)
            .map(|(i, _)| i + 1)
            .unwrap()
    };
    assert_eq!(loc.offset, line_start + col, "offset of {node:?}");
    let src = tree.source().expect("owned source");
    assert!(
        src[loc.offset..].starts_with(text),
        "expected {:?} at offset {}; found {:?}",
        String::from_utf8_lossy(text),
        loc.offset,
        String::from_utf8_lossy(&src[loc.offset..src.len().min(loc.offset + 32)])
    );
}

fn check(tree: &Tree, node: NodeId, line: usize, col: usize, text: &[u8]) {
    let orig = tree.source().expect("owned source").to_vec();
    check_at(tree, &orig, node, line, col, text);
}

#[test]
fn locations_off_by_default() {
    let tree = parse::parse_tree(b"foo: bar").unwrap();
    assert!(tree.source().is_some());
    assert!(tree.location(NodeId::ROOT).is_none());
}

#[test]
fn docval() {
    let t = parse_loc(b"docval");
    check(&t, t.root(), 0, 0, b"docval");
    let t = parse_loc(b"\n docval");
    check(&t, t.root(), 1, 1, b"docval");
    let t = parse_loc(b"\n\n docval");
    check(&t, t.root(), 2, 1, b"docval");
}

#[test]
fn docval_null() {
    let t = parse_loc(b"~");
    check(&t, t.root(), 0, 0, b"~");
    let t = parse_loc(b"");
    check(&t, t.root(), 0, 0, b"");
    let t = parse_loc(b"#\n#\n#\n#\n#\n");
    check(&t, t.root(), 0, 0, b"");
}

#[test]
fn seq_block() {
    let yaml = br#"
- this
- is
- a
- seq
- - and
  - this
  - - as
    - well
  - - # this one works as well
      # even with a comment in between
      the scalar value is here
    -   and here's another value
    -
      - another val
      - yet another val
"#;
    let t = parse_loc(yaml);
    let seq = t.root();
    check(&t, seq, 1, 0, b"- ");
    check(&t, child(&t, seq, 0), 1, 2, b"this");
    check(&t, child(&t, seq, 1), 2, 2, b"is");
    check(&t, child(&t, seq, 2), 3, 2, b"a");
    check(&t, child(&t, seq, 3), 4, 2, b"seq");
    let s4 = child(&t, seq, 4);
    check(&t, s4, 5, 2, b"- ");
    check(&t, child(&t, s4, 0), 5, 4, b"and");
    check(&t, child(&t, s4, 1), 6, 4, b"this");
    let s42 = child(&t, s4, 2);
    check(&t, s42, 7, 4, b"- ");
    check(&t, child(&t, s42, 0), 7, 6, b"as");
    check(&t, child(&t, s42, 1), 8, 6, b"well");
    let s43 = child(&t, s4, 3);
    check(&t, s43, 9, 4, b"- # this one works as well");
    check(&t, child(&t, s43, 0), 11, 6, b"the scalar value is here");
    check(&t, child(&t, s43, 1), 12, 8, b"and here's another value");
    let s432 = child(&t, s43, 2);
    check(&t, s432, 14, 6, b"- ");
    check(&t, child(&t, s432, 0), 14, 8, b"another val");
    check(&t, child(&t, s432, 1), 15, 8, b"yet another val");
}

#[test]
fn map_block() {
    let yaml = br#"
this: ~
is: ~
a: ~
map: ~
and:
  this:
    as: ~
    well: ~
  aswell: # this one works as well
      # even with a comment in between
    val: here
    hah: here
"#;
    let t = parse_loc(yaml);
    let map = t.root();
    check(&t, map, 1, 0, b"this:");
    check(&t, keyed(&t, map, b"this"), 1, 0, b"this:");
    check(&t, keyed(&t, map, b"is"), 2, 0, b"is:");
    check(&t, keyed(&t, map, b"a"), 3, 0, b"a:");
    check(&t, keyed(&t, map, b"map"), 4, 0, b"map:");
    let and = keyed(&t, map, b"and");
    check(&t, and, 5, 0, b"and:");
    let this = keyed(&t, and, b"this");
    check(&t, this, 6, 2, b"this:");
    check(&t, keyed(&t, this, b"as"), 7, 4, b"as:");
    check(&t, keyed(&t, this, b"well"), 8, 4, b"well:");
    let aswell = keyed(&t, and, b"aswell");
    check(&t, aswell, 9, 2, b"aswell:");
    check(&t, keyed(&t, aswell, b"val"), 11, 4, b"val:");
    check(&t, keyed(&t, aswell, b"hah"), 12, 4, b"hah:");
}

#[test]
fn empty_seq_and_map() {
    let yaml = br#"---
- []
- {}
---
key0: []
key1: {}
"#;
    let t = parse_loc(yaml);
    let stream = t.root();
    check(&t, stream, 0, 0, b"---");
    let doc0 = child(&t, stream, 0);
    check(&t, doc0, 1, 0, b"- ");
    check(&t, child(&t, doc0, 0), 1, 2, b"[]");
    check(&t, child(&t, doc0, 1), 2, 2, b"{}");
    let doc1 = child(&t, stream, 1);
    check(&t, doc1, 4, 0, b"key0");
    check(&t, keyed(&t, doc1, b"key0"), 4, 0, b"key0");
    check(&t, keyed(&t, doc1, b"key1"), 5, 0, b"key1");
}

#[test]
fn seq_flow() {
    let t = parse_loc(b"[one,two,three,four,items]");
    let seq = t.root();
    check(&t, seq, 0, 0, b"[");
    check(&t, child(&t, seq, 0), 0, 1, b"one");
    check(&t, child(&t, seq, 1), 0, 5, b"two");
    check(&t, child(&t, seq, 2), 0, 9, b"three");
    check(&t, child(&t, seq, 3), 0, 15, b"four");
    check(&t, child(&t, seq, 4), 0, 20, b"items");
}

#[test]
fn map_flow() {
    let t = parse_loc(b"{one: item,two: items,three: items,four: items}");
    let map = t.root();
    check(&t, map, 0, 0, b"{");
    check(&t, child(&t, map, 0), 0, 1, b"one:");
    check(&t, child(&t, map, 1), 0, 11, b"two:");
    check(&t, child(&t, map, 2), 0, 22, b"three:");
    check(&t, child(&t, map, 3), 0, 35, b"four:");
}

#[test]
fn seq_flow_nested() {
    let yaml = br#"[
  one,
  two,
  [woops,     there,    [  goes,     master]],
  five,
  {wait: is,   this:   {   really: a map? },   nope: [  a seq!, { had: you there,  eehh: no. } ]},
  yep,
  it,
  was
]"#;
    let t = parse_loc(yaml);
    let seq = t.root();
    check(&t, seq, 0, 0, b"[");
    check(&t, child(&t, seq, 0), 1, 2, b"one");
    check(&t, child(&t, seq, 1), 2, 2, b"two");
    let s2 = child(&t, seq, 2);
    check(&t, s2, 3, 2, b"[");
    check(&t, child(&t, s2, 0), 3, 3, b"woops");
    check(&t, child(&t, s2, 1), 3, 14, b"there");
    let s22 = child(&t, s2, 2);
    check(&t, s22, 3, 24, b"[");
    check(&t, child(&t, s22, 0), 3, 27, b"goes");
    check(&t, child(&t, s22, 1), 3, 37, b"master");
    check(&t, child(&t, seq, 3), 4, 2, b"five");
    let m4 = child(&t, seq, 4);
    check(&t, m4, 5, 2, b"{");
    check(&t, keyed(&t, m4, b"wait"), 5, 3, b"wait");
    let this = keyed(&t, m4, b"this");
    check(&t, this, 5, 15, b"this");
    check(&t, keyed(&t, this, b"really"), 5, 27, b"really");
    let nope = keyed(&t, m4, b"nope");
    check(&t, nope, 5, 47, b"nope");
    check(&t, child(&t, nope, 0), 5, 56, b"a seq!");
    let nope1 = child(&t, nope, 1);
    check(&t, nope1, 5, 64, b"{");
    check(&t, keyed(&t, nope1, b"had"), 5, 66, b"had");
    check(&t, keyed(&t, nope1, b"eehh"), 5, 83, b"eehh");
    check(&t, child(&t, seq, 5), 6, 2, b"yep");
    check(&t, child(&t, seq, 6), 7, 2, b"it");
    check(&t, child(&t, seq, 7), 8, 2, b"was");
}

#[test]
fn small_array() {
    let yaml = br#"---
foo: yes
bar:
  - 1
  - 2
baz:
    - 1_
    - 2_
    -     3_
"#;
    let t = parse_loc(yaml);
    let stream = t.root();
    let map = child(&t, stream, 0);
    check(&t, stream, 0, 0, b"---");
    check(&t, map, 1, 0, b"foo");
    check(&t, keyed(&t, map, b"foo"), 1, 0, b"foo");
    check(&t, keyed(&t, map, b"bar"), 2, 0, b"bar");
    let bar = keyed(&t, map, b"bar");
    check(&t, child(&t, bar, 0), 3, 4, b"1");
    check(&t, child(&t, bar, 1), 4, 4, b"2");
    check(&t, keyed(&t, map, b"baz"), 5, 0, b"baz");
    let baz = keyed(&t, map, b"baz");
    check(&t, child(&t, baz, 0), 6, 6, b"1_");
    check(&t, child(&t, baz, 1), 7, 6, b"2_");
    check(&t, child(&t, baz, 2), 8, 10, b"3_");
}

#[test]
fn issue260_0() {
    let yaml = br#"Body:
  - Id: 1
    Name: Apple
    Script: |
      Line One
      Line Two
  - Id: 2
    Name: Cat
    Script: |
      Line One
      Line Two
  - Id: 3
    Name: Dog
    Script: |
      Line One
      Line Two"#;
    let t = parse_loc(yaml);
    let body = keyed(&t, t.root(), b"Body");
    let item = child(&t, body, 2);
    let name = keyed(&t, item, b"Name");
    check_at(&t, yaml, name, 12, 4, b"Name");
}

#[test]
fn issue260_1() {
    let yaml = br#"Body:  # 0
  - Id: 1           # line 1
    Name: Apple
  - Id: 2           # line 3
    Name: Cat
    Script: |
      Line One
      Line Two
  - Id: 3           # line 8
    Name: Cat2
    Script: >
      Line One
      Line Two
  - Id: 4           # line 13
    Name: Cat3
    Script: "
      Line One
      Line Two"
  - Id: 5           # line 18
    Name: Cat4
    Script: '
      Line One
      Line Two'
  - Id: 5           # line 23
    Name: Cat5
    Script:
      Line One
      Line Two
  - Id: 6           # line 28
    Name: Dog
    Script: |
      Line One
      Line Two"#;
    let t = parse_loc(yaml);
    let body = keyed(&t, t.root(), b"Body");
    let expected_lines = [1usize, 3, 8, 13, 18, 23, 28];
    for (i, &line) in expected_lines.iter().enumerate() {
        let item = child(&t, body, i);
        assert_eq!(t.location(item).unwrap().line, line);
        assert_eq!(t.location(keyed(&t, item, b"Id")).unwrap().line, line);
        assert_eq!(t.location(keyed(&t, item, b"Name")).unwrap().line, line + 1);
    }
}

#[test]
fn locations_clear_when_disabled() {
    let mut buf = b"a: b".to_vec();
    let sink = parse::TreeHandler::new().unwrap();
    let sink = parse::parse_in_place(sink, &mut buf, ParserOptions::new().locations(true)).unwrap();
    let tree = sink.into_tree();
    assert!(tree.has_locations());

    // Reuse a handler for a parse with locations disabled: the old table must
    // not leak into the new tree.
    let mut buf = b"c: d".to_vec();
    let sink = parse::TreeHandler::new().unwrap();
    let sink =
        parse::parse_in_place(sink, &mut buf, ParserOptions::new().locations(false)).unwrap();
    let tree2 = sink.into_tree();
    assert!(!tree2.has_locations());
    assert!(tree2.location(NodeId::ROOT).is_none());
}
