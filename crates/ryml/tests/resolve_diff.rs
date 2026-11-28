//! Phase 5 reference-resolution differential against the pinned C++ oracle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use ryml::parse::{FixedParserScratch, State, TagCacheEntry};
use ryml::{
    Anchor, DuplicateFrame, FixedReferenceResolver, FixedResolverBuffers, FixedTree, GatherFrame,
    KnownEntry, Node, NodeId, Origin, ReferenceResolver, ResolveErrorKind, ResolveOptions, Span,
    Tree, Work, parse,
};

const CLEAR: u32 = 1 << 0;
const WHOLE: u32 = 1 << 1;
const IGNORE: u32 = 1 << 2;
const MULTIPLE: u32 = 1 << 3;
const LAST: u32 = 1 << 4;
const MERGED: u32 = 1 << 5;
const ORIGINAL: u32 = 1 << 6;
const KEEP: u32 = 1 << 7;
const ALWAYS: u32 = 1 << 8;
const ERR_ORIGINAL: u32 = 1 << 9;
const ERR_MERGED: u32 = 1 << 10;
const DEFAULT: u32 = CLEAR | ORIGINAL;

struct Case {
    name: &'static str,
    yaml: &'static str,
    flags: u32,
    multiplier: u32,
}

const CASES: &[Case] = &[
    Case {
        name: "empty",
        yaml: "",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "no_refs",
        yaml: "[a,b,c,d,e,f]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "scalar",
        yaml: "[&a hello, *a]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "map",
        yaml: "base: &b {x: 1, y: 2}\ncopy: *b",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "seq",
        yaml: "base: &b [x, y]\ncopy: *b",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "keyval_refs",
        yaml: "{&a a: &b b, *b : *a}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "keep_anchors",
        yaml: "[&a hello, *a]",
        flags: ORIGINAL,
        multiplier: 50,
    },
    Case {
        name: "missing",
        yaml: "[*missing]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "missing_ignored",
        yaml: "[*missing]",
        flags: DEFAULT | IGNORE,
        multiplier: 50,
    },
    Case {
        name: "forward",
        yaml: "[*a, &a value]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "forward_scope",
        yaml: "[*a, &a value]",
        flags: DEFAULT | WHOLE,
        multiplier: 50,
    },
    Case {
        name: "forward_ignored",
        yaml: "[*a, &a value]",
        flags: DEFAULT | IGNORE,
        multiplier: 50,
    },
    Case {
        name: "multiple",
        yaml: "[&a first, &a second, *a]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "multiple_accept",
        yaml: "[&a first, &a second, *a]",
        flags: DEFAULT | MULTIPLE,
        multiplier: 50,
    },
    Case {
        name: "multiple_scope",
        yaml: "[*a, &a first, &a second]",
        flags: DEFAULT | MULTIPLE | WHOLE,
        multiplier: 50,
    },
    Case {
        name: "cyclic",
        yaml: "&a [*a]",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "cyclic_nested",
        yaml: "- &a0\n  - - - - &a1\n        - *a0\n",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "merge",
        yaml: "base: &b {x: 1, y: 2}\nout:\n  <<: *b\n  y: 3\n  z: 4\n",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "merge_seq",
        yaml: "- &LEFT {x: 0,y: 2}\n- &BIG {r: 10}\n- &SMALL {r: 1}\n- m:\n    <<: [*BIG,*LEFT,*SMALL]\n    x: 1\n",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "merge_last",
        yaml: "- &LEFT {x: 0,y: 2}\n- &BIG {r: 10}\n- &SMALL {r: 1}\n- m:\n    <<: [*BIG,*LEFT,*SMALL]\n    x: 1\n",
        flags: DEFAULT | LAST,
        multiplier: 50,
    },
    Case {
        name: "merge_merged_priority",
        yaml: "- &LEFT {x: 0,y: 2}\n- &BIG {r: 10}\n- &SMALL {r: 1}\n- m:\n    <<: [*BIG,*LEFT,*SMALL]\n    x: 1\n",
        flags: CLEAR | MERGED,
        multiplier: 50,
    },
    Case {
        name: "merge_keep",
        yaml: "base: &b {x: 1, y: 2}\nout:\n  <<: *b\n  y: 3\n",
        flags: DEFAULT | KEEP,
        multiplier: 50,
    },
    Case {
        name: "merge_missing",
        yaml: "out: {<<: *missing, x: 1}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "merge_missing_ignored",
        yaml: "out: {<<: *missing, x: 1}",
        flags: DEFAULT | IGNORE,
        multiplier: 50,
    },
    Case {
        name: "merge_nonmap",
        yaml: "base: &b [x, y]\nout: {<<: *b}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "merge_malformed",
        yaml: "base: &b {x: 1}\nout: {<<: [*b, nope]}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "quoted_merge",
        yaml: "base: &b {x: 1}\nout: {'<<': *b}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "repeat_default",
        yaml: "{a: 1, b: 2, a: 3}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "repeat_always",
        yaml: "{a: 1, b: 2, a: 3}",
        flags: DEFAULT | ALWAYS,
        multiplier: 50,
    },
    Case {
        name: "repeat_last",
        yaml: "{a: 1, b: 2, a: 3}",
        flags: DEFAULT | ALWAYS | LAST,
        multiplier: 50,
    },
    Case {
        name: "repeat_keep",
        yaml: "{a: 1, b: 2, a: 3}",
        flags: DEFAULT | KEEP,
        multiplier: 50,
    },
    Case {
        name: "repeat_error",
        yaml: "{a: 1, b: 2, a: 3}",
        flags: DEFAULT | ERR_ORIGINAL,
        multiplier: 50,
    },
    Case {
        name: "merged_error",
        yaml: "a: &a {x: 1}\nb: &b {x: 2}\nout: {<<: [*a,*b]}",
        flags: DEFAULT | ERR_MERGED,
        multiplier: 50,
    },
    Case {
        name: "limit",
        yaml: "a: &a [x,y,z]\nb: *a\nc: *a\n",
        flags: DEFAULT,
        multiplier: 1,
    },
    Case {
        name: "limit_disabled",
        yaml: "a: &a [x,y,z]\nb: *a\nc: *a\n",
        flags: DEFAULT,
        multiplier: 0,
    },
    Case {
        name: "nested_maps",
        yaml: "a: &a {x: {p: 1}, y: 2}\nb: {<<: *a, x: {q: 3}}",
        flags: DEFAULT,
        multiplier: 50,
    },
    Case {
        name: "docs",
        yaml: "--- &a {x: 1}\n--- {<<: *a, y: 2}\n",
        flags: DEFAULT,
        multiplier: 50,
    },
];

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn options(case: &Case) -> ResolveOptions {
    ResolveOptions::default()
        .clear_anchors(case.flags & CLEAR != 0)
        .whole_scope(case.flags & WHOLE != 0)
        .ignore_missing_anchors(case.flags & IGNORE != 0)
        .accept_multiple_anchors(case.flags & MULTIPLE != 0)
        .pick_last(case.flags & LAST != 0)
        .priority_mergedin(case.flags & MERGED != 0)
        .priority_original(case.flags & ORIGINAL != 0)
        .keep_repeated_keys(case.flags & KEEP != 0)
        .merge_always(case.flags & ALWAYS != 0)
        .err_repeated_original(case.flags & ERR_ORIGINAL != 0)
        .err_repeated_mergedin(case.flags & ERR_MERGED != 0)
        .max_size_multiplier(case.multiplier)
}

fn oracle(case: &Case) -> String {
    oracle_values(case.name, case.yaml.as_bytes(), case.flags, case.multiplier)
}

fn oracle_values(name: &str, yaml: &[u8], flags: u32, multiplier: u32) -> String {
    let bin = std::env::var("RYML_ORACLE_BIN").expect("RYML_ORACLE_BIN is required");
    let output = Command::new(bin)
        .args([
            "resolve-canon",
            &flags.to_string(),
            &multiplier.to_string(),
            &hex(yaml),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}: {}",
        name,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn view(tree: &Tree, span: Option<Span>) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    assert_eq!(span.origin(), Origin::Source);
    hex(tree.resolve(span).unwrap_or(&[]))
}

fn link(id: Option<NodeId>) -> String {
    id.map_or_else(|| "-".to_string(), |id| id.get().to_string())
}

fn node_line(tree: &Tree, id: NodeId) -> String {
    let node = tree.node(id);
    let mut depth = 0;
    let mut parent = node.parent();
    while let Some(p) = parent {
        depth += 1;
        parent = tree.node(p).parent();
    }
    let ty = node.ty();
    format!(
        "n {} d={} p={} fc={} lc={} ns={} ps={} ty={:08x} k={} kt={} ka={} v={} vt={} va={}\n",
        id.get(),
        depth,
        link(node.parent()),
        link(node.first_child()),
        link(node.last_child()),
        link(node.next_sibling()),
        link(node.prev_sibling()),
        ty.bits(),
        if ty.has_key() {
            view(tree, node.key().get())
        } else {
            "-".into()
        },
        if ty.has_key_tag() {
            view(tree, node.key().tag())
        } else {
            "-".into()
        },
        if ty.has_key_anchor() {
            view(tree, node.key().anchor())
        } else {
            "-".into()
        },
        if ty.has_val() {
            view(tree, node.val().get())
        } else {
            "-".into()
        },
        if ty.has_val_tag() {
            view(tree, node.val().tag())
        } else {
            "-".into()
        },
        if ty.has_val_anchor() {
            view(tree, node.val().anchor())
        } else {
            "-".into()
        },
    )
}

fn resolved(case: &Case) -> String {
    resolved_values(case.yaml.as_bytes(), case.flags, case.multiplier)
}

fn resolved_values(yaml: &[u8], flags: u32, multiplier: u32) -> String {
    let case = Case {
        name: "corpus",
        yaml: "",
        flags,
        multiplier,
    };
    let mut tree = match parse::parse_tree(yaml) {
        Ok(tree) => tree,
        Err(err) => {
            return format!(
                "parse-error {} {} {}\n",
                err.pos.offset, err.pos.line, err.pos.col
            );
        }
    };
    if let Err(err) = tree.resolve_refs(options(&case)) {
        let node = if err.kind == ResolveErrorKind::MultipleAnchors {
            "-".to_string()
        } else {
            err.node.get().to_string()
        };
        return format!("error {:?} {}\n", err.kind, node);
    }
    let mut out = format!(
        "ok\n=== resolved\nsize {}\nroot {}\n",
        tree.size(),
        tree.root().get()
    );
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        out.push_str(&node_line(&tree, id));
        let mut children: Vec<_> = tree.children(id).collect();
        stack.extend(children.drain(..).rev());
    }
    out
}

fn fixed_view(tree: &FixedTree<'_>, source: &[u8], span: Option<Span>) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    hex(tree.resolve(span, source).unwrap_or(&[]))
}

fn fixed_node_line(tree: &FixedTree<'_>, source: &[u8], id: NodeId) -> String {
    let node = tree.node(id);
    let mut depth = 0;
    let mut parent = node.parent();
    while let Some(p) = parent {
        depth += 1;
        parent = tree.node(p).parent();
    }
    let ty = node.ty();
    format!(
        "n {} d={} p={} fc={} lc={} ns={} ps={} ty={:08x} k={} kt={} ka={} v={} vt={} va={}\n",
        id.get(),
        depth,
        link(node.parent()),
        link(node.first_child()),
        link(node.last_child()),
        link(node.next_sibling()),
        link(node.prev_sibling()),
        ty.bits(),
        if ty.has_key() {
            fixed_view(tree, source, node.key().get())
        } else {
            "-".into()
        },
        if ty.has_key_tag() {
            fixed_view(tree, source, node.key().tag())
        } else {
            "-".into()
        },
        if ty.has_key_anchor() {
            fixed_view(tree, source, node.key().anchor())
        } else {
            "-".into()
        },
        if ty.has_val() {
            fixed_view(tree, source, node.val().get())
        } else {
            "-".into()
        },
        if ty.has_val_tag() {
            fixed_view(tree, source, node.val().tag())
        } else {
            "-".into()
        },
        if ty.has_val_anchor() {
            fixed_view(tree, source, node.val().anchor())
        } else {
            "-".into()
        },
    )
}

fn fixed_resolved_values(yaml: &[u8], flags: u32, multiplier: u32) -> String {
    let case = Case {
        name: "fixed",
        yaml: "",
        flags,
        multiplier,
    };
    let opts = options(&case);
    let probe = parse::parse_tree(yaml);
    let (node_cap, arena_cap) = match probe {
        Ok(mut tree) => {
            let _ = tree.resolve_refs(opts);
            (tree.node_capacity(), tree.arena().len())
        }
        Err(_) => (128, yaml.len() * 4 + 256),
    };
    let mut source = yaml.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); yaml.len() + 4];
    let mut tags = vec![TagCacheEntry::default(); yaml.len() + 4];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = FixedTree::new(&mut nodes, &mut arena).unwrap();
    let mut tree = match parse::parse_fixed_tree(tree, &mut source, &mut parser_scratch) {
        Ok(tree) => tree,
        Err(err) => {
            return format!(
                "parse-error {} {} {}\n",
                err.pos.offset, err.pos.line, err.pos.col
            );
        }
    };

    let scratch_len = yaml.len() * 4 + node_cap + 64;
    let mut anchors = vec![Anchor::default(); scratch_len];
    let mut branch = vec![0; node_cap];
    let mut key_entries = vec![KnownEntry::default(); scratch_len];
    let mut key_order = vec![None; scratch_len];
    let mut key_unique = vec![None; scratch_len];
    let mut gather = vec![GatherFrame::default(); scratch_len];
    let mut work = vec![Work::default(); scratch_len];
    let mut clear = vec![NodeId::default(); scratch_len];
    let mut duplicate = vec![DuplicateFrame::default(); scratch_len];
    let mut resolver = FixedReferenceResolver::fixed(FixedResolverBuffers {
        anchors: &mut anchors,
        branch: &mut branch,
        key_entries: &mut key_entries,
        key_order: &mut key_order,
        key_unique: &mut key_unique,
        gather: &mut gather,
        work: &mut work,
        clear: &mut clear,
        duplicate: &mut duplicate,
    });
    if let Err(err) = resolver.resolve_fixed(&mut tree, &source, opts) {
        assert!(!matches!(err.kind, ResolveErrorKind::Capacity(_)), "{err}");
        let node = if err.kind == ResolveErrorKind::MultipleAnchors {
            "-".to_string()
        } else {
            err.node.get().to_string()
        };
        return format!("error {:?} {}\n", err.kind, node);
    }
    let mut out = format!(
        "ok\n=== resolved\nsize {}\nroot {}\n",
        tree.size(),
        tree.root().get()
    );
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        out.push_str(&fixed_node_line(&tree, &source, id));
        let mut children = Vec::new();
        let mut child = tree.node(id).first_child();
        while let Some(id) = child {
            children.push(id);
            child = tree.node(id).next_sibling();
        }
        stack.extend(children.into_iter().rev());
    }
    out
}

#[test]
fn fixed_resolver_matches_owning() {
    for case in CASES {
        assert_eq!(
            fixed_resolved_values(case.yaml.as_bytes(), case.flags, case.multiplier),
            resolved(case),
            "case {}",
            case.name
        );
    }
}

#[test]
fn fixed_resolver_corpus() {
    for case in corpus() {
        assert_eq!(
            fixed_resolved_values(&case.yaml, DEFAULT, 50),
            resolved_values(&case.yaml, DEFAULT, 50),
            "case {}",
            case.name
        );
    }
}

#[test]
#[ignore = "phase-5 live oracle differential"]
fn resolver_vs_live_oracle() {
    for case in CASES {
        let expected = oracle(case);
        let actual = resolved(case);
        assert_eq!(actual, expected, "case {}", case.name);
    }
}

struct CorpusCase {
    name: String,
    subject: String,
    yaml: Vec<u8>,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/parse-cases")
}

fn decode_hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert_eq!(bytes.len() % 2, 0);
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let digit = |b: u8| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => panic!("invalid hex digit"),
        };
        out.push((digit(pair[0]) << 4) | digit(pair[1]));
    }
    out
}

fn corpus() -> Vec<CorpusCase> {
    let text = std::fs::read_to_string(fixtures().join("manifest.txt")).unwrap();
    let focus = std::env::var("RYML_DIFF_FOCUS").ok();
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (name, subject) = line.split_once(' ').unwrap();
            CorpusCase {
                name: name.to_string(),
                subject: subject.to_string(),
                yaml: decode_hex(subject),
            }
        })
        .filter(|case| focus.as_ref().is_none_or(|focus| case.name.contains(focus)))
        .collect()
}

fn baseline() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(fixtures().join("resolve-baseline.txt")).unwrap();
    let mut entries = Vec::new();
    let mut name = None;
    let mut output = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("case ") {
            if let Some(previous) = name.take() {
                entries.push((previous, core::mem::take(&mut output)));
            }
            let (next, subject) = rest.split_once(' ').unwrap();
            name = Some(format!("{next} {subject}"));
        } else {
            output.push_str(line);
            output.push('\n');
        }
    }
    if let Some(previous) = name {
        entries.push((previous, output));
    }
    entries
}

fn check_corpus(live: bool) {
    let cases = corpus();
    let recorded = baseline();
    let mut failures = Vec::new();
    for (idx, case) in cases.iter().enumerate() {
        let identity = format!("{} {}", case.name, case.subject);
        let expected = if live {
            oracle_values(&case.name, &case.yaml, DEFAULT, 50)
        } else {
            let (recorded_identity, output) = &recorded[idx];
            assert_eq!(*recorded_identity, identity, "baseline identity at {idx}");
            output.clone()
        };
        let actual = resolved_values(&case.yaml, DEFAULT, 50);
        if actual != expected {
            failures.push(format!(
                "=== {}\nexpected:\n{}actual:\n{}",
                case.name, expected, actual
            ));
        }
    }
    if !live {
        assert_eq!(recorded.len(), 1952, "complete baseline is required");
        assert_eq!(cases.len(), 1952, "complete manifest is required");
    }
    assert!(
        failures.is_empty(),
        "{} resolution mismatches:\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
#[ignore = "phase-5 recorded resolver differential"]
fn resolver_vs_baseline() {
    check_corpus(false);
}

#[test]
#[ignore = "phase-5 whole-corpus live resolver differential"]
fn corpus_vs_live_oracle() {
    check_corpus(true);
}

#[test]
fn deep_iterative_resolution() {
    const DEPTH: usize = 2048;
    let mut yaml = String::from("[&a ");
    yaml.push_str(&"[".repeat(DEPTH));
    yaml.push('x');
    yaml.push_str(&"]".repeat(DEPTH));
    yaml.push_str(", *a]");
    let mut tree = parse::parse_tree(yaml.as_bytes()).unwrap();
    let initial = tree.size();
    tree.resolve_refs(ResolveOptions::default()).unwrap();
    assert_eq!(tree.size(), 2 * initial - 3);
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        assert!(!tree.is_ref(id));
        assert!(!tree.has_anchor(id));
        stack.extend(tree.children(id));
    }
    while let Some(child) = tree.node(tree.root()).first_child() {
        tree.remove(child);
    }
    assert_eq!(tree.size(), 1);
}

fn expansion_input(fanout: usize) -> Vec<u8> {
    let mut yaml = String::new();
    yaml.push_str("a: &a [");
    for idx in 0..fanout {
        if idx != 0 {
            yaml.push(',');
        }
        yaml.push('x');
    }
    yaml.push_str("]\nb: &b [");
    for idx in 0..fanout {
        if idx != 0 {
            yaml.push(',');
        }
        yaml.push_str("*a");
    }
    yaml.push_str("]\nc: &c [");
    for idx in 0..fanout {
        if idx != 0 {
            yaml.push(',');
        }
        yaml.push_str("*b");
    }
    yaml.push_str("]\nout: *c\n");
    yaml.into_bytes()
}

#[test]
fn expansion_limit_control() {
    let yaml = expansion_input(5);
    let original = parse::parse_tree(&yaml).unwrap();
    let initial = original.size();
    let mut limited = original;
    let err = limited
        .resolve_refs(ResolveOptions::default().max_size_multiplier(1))
        .unwrap_err();
    assert_eq!(err.kind, ResolveErrorKind::SizeLimitExceeded);
    assert!(limited.size() <= initial);

    let mut unlimited = parse::parse_tree(&yaml).unwrap();
    unlimited
        .resolve_refs(ResolveOptions::default().max_size_multiplier(0))
        .unwrap();
    assert!(unlimited.size() > initial);
    let mut stack = vec![unlimited.root()];
    while let Some(id) = stack.pop() {
        assert!(!unlimited.is_ref(id));
        stack.extend(unlimited.children(id));
    }
}

#[test]
fn resolver_reuse_after_error() {
    let mut resolver = ReferenceResolver::new();
    let mut first = parse::parse_tree(b"[&a value, *a]").unwrap();
    resolver
        .resolve(&mut first, ResolveOptions::default())
        .unwrap();
    let mut missing = parse::parse_tree(b"[*missing]").unwrap();
    let err = resolver
        .resolve(&mut missing, ResolveOptions::default())
        .unwrap_err();
    assert_eq!(err.kind, ResolveErrorKind::MissingAnchor);
    let mut third = parse::parse_tree(b"base: &b {x: 1}\nout: {<<: *b, y: 2}").unwrap();
    resolver
        .resolve(&mut third, ResolveOptions::default())
        .unwrap();
    assert!(!third.is_ref(third.root()));
}
