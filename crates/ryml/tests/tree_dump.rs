//! Phase 3 tree differential: the Rust tree against the C++ oracle's
//! canonical tree dump.
//!
//! The oracle's `tree-dump <hex-yaml>` mode parses the subject into a tree
//! and prints one line per node, in node-id order, with the node's links
//! (parent, first/last child, next/prev sibling), its type bits and the six
//! scalar views (key/value scalar, tag and anchor). Each scalar view is `-`
//! when unset, else an origin marker (`S` for the source buffer, `A` for the
//! tree arena) followed by the hex bytes. The dump ends with the used arena
//! bytes and the in-place-modified source.
//!
//! The comparison is byte-for-byte against the live oracle (when
//! `RYML_ORACLE_BIN` is set) and against the recorded baseline in
//! `fixtures/parse-cases/tree-baseline.txt`.
//!
//! `RYML_DIFF_FOCUS` limits the corpus to case names containing the value
//! (development aid; the phase gate always runs the full corpus).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use ryml::Origin;
use ryml::parse;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn fixtures() -> PathBuf {
    repo_root().join("fixtures/parse-cases")
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn decode_hex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        let nib = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("bad hex"),
        };
        out.push((nib(b[i]) << 4) | nib(b[i + 1]));
        i += 2;
    }
    out
}

/// The origin marker of a scalar view: `A` for the arena, `S` for the
/// source. `None` when the view is unset.
fn origin_marker(origin: Origin) -> char {
    match origin {
        Origin::Source => 'S',
        Origin::Arena => 'A',
    }
}

/// Render one scalar view: `-` when unset, else the origin marker and the
/// hex bytes of the resolved scalar.
///
/// Like C++ (`tree.key()` etc. are only meaningful when the corresponding
/// type bit is set), the caller decides whether the view is present from the
/// node's type bits: stream promotion leaves stale spans in the root's
/// storage, but the type bits no longer expose them.
fn view(tree: &ryml::Tree, span: Option<ryml::Span>) -> String {
    let Some(span) = span else {
        return "-".to_string();
    };
    let bytes = tree.resolve(span).unwrap_or(&[]);
    let mut out = String::new();
    out.push(origin_marker(span.origin()));
    out.push_str(&hex(bytes));
    out
}

fn link(id: Option<ryml::NodeId>) -> String {
    match id {
        Some(id) => format!("{}", id.get()),
        None => "-".to_string(),
    }
}

/// Render a parse result in exactly the oracle's `tree-dump` output format.
fn render(yaml: &[u8]) -> String {
    let tree = match parse::parse_tree(yaml) {
        Ok(tree) => tree,
        Err(e) => return format!("err {} {} {}\n", e.pos.offset, e.pos.line, e.pos.col),
    };
    let mut out = String::new();
    out.push_str("ok\n");
    out.push_str(&format!("size {}\n", tree.size()));
    out.push_str(&format!("root {}\n", tree.root().get()));
    out.push_str(&format!("tags {}\n", tree.num_tag_directives()));
    for directive in tree.tag_directives() {
        out.push_str(&format!(
            "td {} {} {}\n",
            view(&tree, Some(directive.handle)),
            view(&tree, Some(directive.prefix)),
            link(directive.doc_id.into_option()),
        ));
    }
    for id in 0..tree.size() {
        let id = ryml::NodeId::new(id);
        let node = tree.node(id);
        let mut depth = 0usize;
        let mut parent = node.parent();
        while let Some(p) = parent {
            depth += 1;
            parent = tree.node(p).parent();
        }
        let ty = node.ty();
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
            if ty.has_key() {
                view(&tree, node.key().get())
            } else {
                "-".to_string()
            },
            if ty.has_key_tag() {
                view(&tree, node.key().tag())
            } else {
                "-".to_string()
            },
            if ty.has_key_anchor() {
                view(&tree, node.key().anchor())
            } else {
                "-".to_string()
            },
            if ty.has_val() {
                view(&tree, node.val().get())
            } else {
                "-".to_string()
            },
            if ty.has_val_tag() {
                view(&tree, node.val().tag())
            } else {
                "-".to_string()
            },
            if ty.has_val_anchor() {
                view(&tree, node.val().anchor())
            } else {
                "-".to_string()
            },
        ));
    }
    let arena = tree.arena();
    out.push_str(&format!("arena {}\n", arena.len()));
    out.push_str(&format!("a {}\n", hex(arena)));
    let src = tree.source().unwrap_or(&[]);
    out.push_str(&format!("src {}\n", src.len()));
    out.push_str(&format!("s {}\n", hex(src)));
    out
}

struct Case {
    name: String,
    yaml: Vec<u8>,
}

fn load_all_cases() -> Vec<Case> {
    let text = std::fs::read_to_string(fixtures().join("manifest.txt")).unwrap();
    let mut cases = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (name, hexym) = line.split_once(' ').unwrap_or((line, ""));
        cases.push(Case {
            name: name.to_string(),
            yaml: decode_hex(hexym),
        });
    }
    cases
}

fn load_manifest() -> Vec<Case> {
    let focus = std::env::var("RYML_DIFF_FOCUS").ok();
    let cases: Vec<Case> = load_all_cases()
        .into_iter()
        .filter(|case| {
            focus
                .as_ref()
                .is_none_or(|f| case.name.contains(f.as_str()))
        })
        .collect();
    if cases.is_empty() {
        panic!("RYML_DIFF_FOCUS selected no cases: {focus:?}");
    }
    cases
}

struct BaselineEntry {
    subject: String,
    output: String,
}

/// Baseline blocks: `case <name> <hex>` followed by the oracle output lines.
fn load_baseline() -> std::collections::HashMap<String, BaselineEntry> {
    let text = std::fs::read_to_string(fixtures().join("tree-baseline.txt")).unwrap();
    let mut map = std::collections::HashMap::new();
    let mut cur_name: Option<String> = None;
    let mut cur_subject = String::new();
    let mut cur = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("case ") {
            if let Some(name) = cur_name.take() {
                let previous = map.insert(
                    name.clone(),
                    BaselineEntry {
                        subject: core::mem::take(&mut cur_subject),
                        output: core::mem::take(&mut cur),
                    },
                );
                assert!(previous.is_none(), "duplicate baseline case: {name}");
            }
            let (name, subject) = rest.split_once(' ').unwrap_or((rest, ""));
            cur_name = Some(name.to_string());
            cur_subject = subject.to_string();
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if let Some(name) = cur_name {
        let previous = map.insert(
            name.clone(),
            BaselineEntry {
                subject: cur_subject,
                output: cur,
            },
        );
        assert!(previous.is_none(), "duplicate baseline case: {name}");
    }
    map
}

/// The baseline must describe exactly the manifest corpus, with the same
/// subjects in the same names. A focused run still validates the whole set.
fn validate_baseline_identity() {
    let baseline = load_baseline();
    let cases = load_all_cases();
    let mut names = std::collections::HashSet::new();
    for case in &cases {
        assert!(
            names.insert(case.name.as_str()),
            "duplicate manifest case: {}",
            case.name
        );
        let entry = baseline
            .get(&case.name)
            .unwrap_or_else(|| panic!("manifest case missing from baseline: {}", case.name));
        assert_eq!(
            entry.subject,
            hex(&case.yaml),
            "baseline subject differs from manifest for {}",
            case.name
        );
    }
    assert_eq!(
        baseline.len(),
        cases.len(),
        "baseline has entries not present in the manifest"
    );
}

fn oracle_dump(bin: &str, yaml: &[u8]) -> String {
    let mut cmd = Command::new(bin);
    cmd.arg("tree-dump");
    let out = cmd.arg(hex(yaml)).output().expect("run oracle");
    assert!(
        out.status.success(),
        "oracle failed for {}: {}",
        hex(yaml),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn render_isolated(yaml: &[u8]) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(yaml))) {
        Ok(output) => output,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_string());
            format!("panic: {message}\n")
        }
    }
}

fn check_against(reference: impl Fn(&Case) -> String, label: &str) {
    let cases = load_manifest();
    let mut failures = Vec::new();
    for case in &cases {
        let expected = reference(case);
        let actual = render_isolated(&case.yaml);
        if actual != expected {
            failures.push(format!(
                "=== {}\n--- yaml: {:?}\n--- expected:\n{}\n--- actual:\n{}",
                case.name,
                String::from_utf8_lossy(&case.yaml),
                expected,
                actual
            ));
        }
    }
    if !failures.is_empty() {
        if std::env::var("RYML_DIFF_LIST").is_ok() {
            for failure in &failures {
                let name = failure
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("=== "))
                    .unwrap_or("");
                eprintln!("DIFF {name}");
            }
        }
        let shown = failures
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        panic!(
            "{}: {} of {} cases differ from {}:\n{}",
            label,
            failures.len(),
            cases.len(),
            label,
            shown
        );
    }
    eprintln!("{label}: {} cases match", cases.len());
}

#[test]
#[ignore = "Phase 3 tree differential; run through `gate phase-3`"]
fn tree_vs_baseline() {
    validate_baseline_identity();
    let baseline = load_baseline();
    check_against(
        |case| {
            baseline
                .get(&case.name)
                .unwrap_or_else(|| panic!("case missing from baseline: {}", case.name))
                .output
                .clone()
        },
        "tree vs recorded C++ baseline",
    );
}

#[test]
#[ignore = "Phase 3 tree differential; run through `gate phase-3`"]
fn tree_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("tree_vs_live_oracle: RYML_ORACLE_BIN not set, skipping");
        return;
    };
    check_against(
        |case| oracle_dump(&bin, &case.yaml),
        "tree vs live C++ oracle",
    );
}
