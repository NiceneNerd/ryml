//! Fixed-capacity parser differential against the owning tree parser.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use ryml::parse::{self, FixedParserScratch, ParserOptions, State, TagCacheEntry};
use ryml::{FixedTree, Node, NodeId, Origin, Span, Tree};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/parse-cases")
}

fn decode_hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert_eq!(bytes.len() % 2, 0);
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let digit = |byte: u8| match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => panic!("invalid hex digit"),
        };
        out.push((digit(pair[0]) << 4) | digit(pair[1]));
    }
    out
}

fn cases() -> Vec<(String, Vec<u8>)> {
    std::fs::read_to_string(fixtures().join("manifest.txt"))
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (name, subject) = line.split_once(' ').unwrap();
            (name.to_string(), decode_hex(subject))
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn origin_marker(origin: Origin) -> char {
    match origin {
        Origin::Source => 'S',
        Origin::Arena => 'A',
    }
}

fn view_owned(tree: &Tree, span: Option<Span>) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    format!(
        "{}{}",
        origin_marker(span.origin()),
        hex(tree.resolve(span).unwrap_or(&[]))
    )
}

fn view_fixed(tree: &FixedTree<'_>, source: &[u8], span: Option<Span>) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    format!(
        "{}{}",
        origin_marker(span.origin()),
        hex(tree.resolve(span, source).unwrap_or(&[]))
    )
}

fn link(id: Option<NodeId>) -> String {
    id.map_or_else(|| "-".to_string(), |id| id.get().to_string())
}

fn owned_render(yaml: &[u8], opts: ParserOptions, json: bool) -> String {
    let parsed = if json {
        parse::parse_json_tree_with(yaml, opts)
    } else {
        parse::parse_tree_with(yaml, opts)
    };
    let tree = match parsed {
        Ok(tree) => tree,
        Err(err) => {
            return format!("err {} {} {}\n", err.pos.offset, err.pos.line, err.pos.col);
        }
    };
    let mut out = format!(
        "ok\nsize {}\nroot {}\ntags {}\n",
        tree.size(),
        tree.root().get(),
        tree.num_tag_directives()
    );
    for directive in tree.tag_directives() {
        out.push_str(&format!(
            "td {} {} {}\n",
            view_owned(&tree, Some(directive.handle)),
            view_owned(&tree, Some(directive.prefix)),
            link(directive.doc_id.into_option())
        ));
    }
    for idx in 0..tree.size() {
        let id = NodeId::new(idx);
        let node = tree.node(id);
        let mut depth = 0;
        let mut parent = node.parent();
        while let Some(id) = parent {
            depth += 1;
            parent = tree.node(id).parent();
        }
        let ty = node.ty();
        out.push_str(&format!(
            "n {} d={} p={} fc={} lc={} ns={} ps={} ty={:08x} k={} kt={} ka={} v={} vt={} va={}\n",
            idx,
            depth,
            link(node.parent()),
            link(node.first_child()),
            link(node.last_child()),
            link(node.next_sibling()),
            link(node.prev_sibling()),
            ty.bits(),
            if ty.has_key() {
                view_owned(&tree, node.key().get())
            } else {
                "-".to_string()
            },
            if ty.has_key_tag() {
                view_owned(&tree, node.key().tag())
            } else {
                "-".to_string()
            },
            if ty.has_key_anchor() {
                view_owned(&tree, node.key().anchor())
            } else {
                "-".to_string()
            },
            if ty.has_val() {
                view_owned(&tree, node.val().get())
            } else {
                "-".to_string()
            },
            if ty.has_val_tag() {
                view_owned(&tree, node.val().tag())
            } else {
                "-".to_string()
            },
            if ty.has_val_anchor() {
                view_owned(&tree, node.val().anchor())
            } else {
                "-".to_string()
            },
        ));
    }
    out.push_str(&format!(
        "arena {}\na {}\n",
        tree.arena().len(),
        hex(tree.arena())
    ));
    let source = tree.source().unwrap_or(&[]);
    out.push_str(&format!("src {}\ns {}\n", source.len(), hex(source)));
    out
}

fn fixed_render(yaml: &[u8], opts: ParserOptions, json: bool) -> String {
    let probe = if json {
        parse::parse_json_tree_with(yaml, opts)
    } else {
        parse::parse_tree_with(yaml, opts)
    };
    let (node_cap, arena_cap) = probe.as_ref().map_or((128, yaml.len() * 4 + 256), |tree| {
        (
            tree.node_capacity().max(tree.size() as usize + 16),
            tree.arena().len(),
        )
    });
    let mut source = yaml.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); yaml.len() + 2];
    let mut tags = vec![TagCacheEntry::default(); yaml.len() + 2];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let parsed = if json {
        parse::parse_fixedjson_tree_with(tree, &mut source, &mut scratch, opts)
    } else {
        parse::parse_fixed_tree_with(tree, &mut source, &mut scratch, opts)
    };
    let tree = match parsed {
        Ok(tree) => tree,
        Err(err) => {
            return format!("err {} {} {}\n", err.pos.offset, err.pos.line, err.pos.col);
        }
    };
    let mut out = format!(
        "ok\nsize {}\nroot {}\ntags {}\n",
        tree.size(),
        tree.root().get(),
        tree.num_tag_directives()
    );
    for directive in tree.tag_directives() {
        out.push_str(&format!(
            "td {} {} {}\n",
            view_fixed(&tree, &source, Some(directive.handle)),
            view_fixed(&tree, &source, Some(directive.prefix)),
            link(directive.doc_id.into_option())
        ));
    }
    for idx in 0..tree.size() {
        let id = NodeId::new(idx);
        let node = tree.node(id);
        let mut depth = 0;
        let mut parent = node.parent();
        while let Some(id) = parent {
            depth += 1;
            parent = tree.node(id).parent();
        }
        let ty = node.ty();
        out.push_str(&format!(
            "n {} d={} p={} fc={} lc={} ns={} ps={} ty={:08x} k={} kt={} ka={} v={} vt={} va={}\n",
            idx,
            depth,
            link(node.parent()),
            link(node.first_child()),
            link(node.last_child()),
            link(node.next_sibling()),
            link(node.prev_sibling()),
            ty.bits(),
            if ty.has_key() {
                view_fixed(&tree, &source, node.key().get())
            } else {
                "-".to_string()
            },
            if ty.has_key_tag() {
                view_fixed(&tree, &source, node.key().tag())
            } else {
                "-".to_string()
            },
            if ty.has_key_anchor() {
                view_fixed(&tree, &source, node.key().anchor())
            } else {
                "-".to_string()
            },
            if ty.has_val() {
                view_fixed(&tree, &source, node.val().get())
            } else {
                "-".to_string()
            },
            if ty.has_val_tag() {
                view_fixed(&tree, &source, node.val().tag())
            } else {
                "-".to_string()
            },
            if ty.has_val_anchor() {
                view_fixed(&tree, &source, node.val().anchor())
            } else {
                "-".to_string()
            },
        ));
    }
    out.push_str(&format!(
        "arena {}\na {}\n",
        tree.arena().len(),
        hex(tree.arena())
    ));
    out.push_str(&format!("src {}\ns {}\n", source.len(), hex(&source)));
    out
}

#[test]
fn fixed_tree_corpus() {
    let mut failures = Vec::new();
    for (name, yaml) in cases() {
        for (opts, label) in [
            (ParserOptions::default(), "default"),
            (
                ParserOptions::default()
                    .resolve_tags(true)
                    .resolve_tags_all(true),
                "tags",
            ),
            (
                ParserOptions::default().scalar_filtering(false),
                "unfiltered",
            ),
        ] {
            let expected = owned_render(&yaml, opts, false);
            let actual = fixed_render(&yaml, opts, false);
            if actual != expected {
                failures.push(format!(
                    "{name} {label}\nexpected:\n{expected}actual:\n{actual}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} fixed parser mismatches:\n{}",
        failures.len(),
        failures
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn fixed_tree_locations() {
    let opts = ParserOptions::default().locations(true);
    for yaml in [
        &b""[..],
        &b"a: one\nb: [two, {three: 3}]\nc: \"four\\nfive\"\n"[..],
        &b"---\na: 1\n---\n- 2\n- 3\n"[..],
    ] {
        let owned = parse::parse_tree_with(yaml, opts).unwrap();
        let mut source = yaml.to_vec();
        let mut nodes = vec![Node::default(); owned.node_capacity()];
        let mut arena = vec![0; owned.arena().len()];
        let mut locations = vec![0; yaml.len().max(16) + 1];
        let mut states = vec![State::default(); yaml.len() + 4];
        let mut tags = vec![TagCacheEntry::default(); yaml.len() + 4];
        let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
        let tree = FixedTree::with_locations(&mut nodes, &mut arena, &mut locations).unwrap();
        let fixed = parse::parse_fixed_tree_with(tree, &mut source, &mut scratch, opts).unwrap();
        assert_eq!(fixed.has_locations(), owned.has_locations());
        for offset in 0..=yaml.len() + 1 {
            assert_eq!(
                fixed.val_location(offset),
                owned.val_location(offset),
                "offset={offset}"
            );
        }
        for id in 0..owned.size() {
            let id = NodeId::new(id);
            assert_eq!(fixed.location(id), owned.location(id), "node={id:?}");
        }
    }
}

#[test]
fn fixed_json_parse() {
    for yaml in [
        &b"{\"a\":[1,true,null],\"b\":{\"c\":\"x\"}}"[..],
        &b"[1,2,3,4]"[..],
        &b"{\"a\":\"escaped\\ntext\"}"[..],
    ] {
        assert_eq!(
            fixed_render(yaml, ParserOptions::default(), true),
            owned_render(yaml, ParserOptions::default(), true)
        );
    }
}
