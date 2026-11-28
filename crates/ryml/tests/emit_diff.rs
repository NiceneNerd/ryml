//! Phase 4 emission differential against the pinned C++ oracle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "std")]
use ryml::IoWriter;
use ryml::{
    EmitError, EmitOptions, FmtWriter, NodeId, Tree, append_yaml, emit_json, emit_json_vec,
    emit_yaml, emit_yaml_to, emit_yaml_vec, parse,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn oracle_bin() -> String {
    std::env::var("RYML_ORACLE_BIN").unwrap_or_else(|_| {
        repo_root()
            .join("build-oracle/oracle-cpp")
            .to_string_lossy()
            .into_owned()
    })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn decode_hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let nib = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("bad hex"),
        };
        out.push((nib(bytes[i]) << 4) | nib(bytes[i + 1]));
        i += 2;
    }
    out
}

struct Case {
    name: String,
    yaml: Vec<u8>,
}

fn load_cases() -> Vec<Case> {
    let path = repo_root().join("fixtures/parse-cases/manifest.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let focus = std::env::var("RYML_DIFF_FOCUS").ok();
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (name, subject) = line.split_once(' ').unwrap_or((line, ""));
            Case {
                name: name.to_string(),
                yaml: decode_hex(subject),
            }
        })
        .filter(|case| focus.as_ref().is_none_or(|f| case.name.contains(f)))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Expected {
    required: usize,
    bytes: Vec<u8>,
}

#[allow(clippy::too_many_arguments)]
fn oracle(
    yaml: &[u8],
    input_json: bool,
    output_json: bool,
    node: &str,
    flags: u32,
    cols: u32,
    depth: u32,
) -> Option<Expected> {
    let output = Command::new(oracle_bin())
        .arg("emit-canon")
        .arg(if input_json { "json" } else { "yaml" })
        .arg(if output_json { "json" } else { "yaml" })
        .arg(node)
        .arg(flags.to_string())
        .arg(cols.to_string())
        .arg(depth.to_string())
        .arg(hex(yaml))
        .output()
        .expect("run emission oracle");
    assert!(
        output.status.success(),
        "oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    if text.starts_with("parse-error") {
        return None;
    }
    let line = text.trim_end();
    let rest = line.strip_prefix("ok ").expect("oracle emission error");
    let (required, output_hex) = rest.split_once(' ').unwrap_or((rest, ""));
    Some(Expected {
        required: required.parse().unwrap(),
        bytes: decode_hex(output_hex),
    })
}

fn actual(tree: &Tree, id: NodeId, json: bool, opts: EmitOptions) -> Expected {
    let bytes = if json {
        emit_json_vec(tree, id, opts)
    } else {
        emit_yaml_vec(tree, id, opts)
    }
    .expect("Rust emission failed");
    let required = {
        let mut empty = [];
        let result = if json {
            emit_json(tree, id, opts, &mut empty)
        } else {
            emit_yaml(tree, id, opts, &mut empty)
        }
        .expect("Rust sizing pass failed");
        assert!(result.bytes.is_empty());
        result.required
    };
    Expected { required, bytes }
}

fn options(flags: u32, cols: u32) -> EmitOptions {
    EmitOptions::default()
        .indent_flow_ml(flags & 1 != 0)
        .force_flow_spc(flags & 2 != 0)
        .emit_nonroot_key(flags & 4 != 0)
        .emit_nonroot_dash(flags & 8 != 0)
        .json_err_on_stream(flags & 16 != 0)
        .json_err_on_tag(flags & 32 != 0)
        .json_err_on_anchor(flags & 64 != 0)
        .max_cols(cols)
}

fn difference(
    failures: &mut Vec<String>,
    label: String,
    input: &[u8],
    expected: Expected,
    actual: Expected,
) {
    if expected != actual {
        failures.push(format!(
            "=== {label}\n--- input: {:?}\n--- expected: {:?}\n--- actual: {:?}",
            String::from_utf8_lossy(input),
            String::from_utf8_lossy(&expected.bytes),
            String::from_utf8_lossy(&actual.bytes)
        ));
    }
}

fn check_failures(failures: Vec<String>, comparisons: usize) {
    if !failures.is_empty() {
        panic!(
            "{} emission differences in {comparisons} comparisons:\n{}",
            failures.len(),
            failures
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    eprintln!("emission differential: {comparisons} outputs match");
}

#[test]
fn basic_outputs_counting() {
    let tree = parse::parse_tree(b"a: 1\nb: [x,y]\n").unwrap();
    let yaml = emit_yaml_vec(&tree, tree.root(), EmitOptions::default()).unwrap();
    let json = emit_json_vec(&tree, tree.root(), EmitOptions::default()).unwrap();
    assert_eq!(yaml, b"a: 1\nb: [x,y]\n");
    assert_eq!(json, b"{\n  \"a\": 1,\n  \"b\": [\"x\",\"y\"]\n}\n");

    let mut short = [0xa5; 3];
    let outcome = emit_yaml(&tree, tree.root(), EmitOptions::default(), &mut short).unwrap();
    assert!(!outcome.is_complete());
    assert!(outcome.bytes.is_empty());
    assert_eq!(outcome.required, yaml.len());
    assert_eq!(&short, b"a: ");

    let mut full = [0; 64];
    let outcome = emit_json(&tree, tree.root(), EmitOptions::default(), &mut full).unwrap();
    assert!(outcome.is_complete());
    assert_eq!(outcome.bytes, json);
    assert_eq!(outcome.required, json.len());
}

#[test]
fn writers_and_append() {
    let tree = parse::parse_tree(b"a: 1\nb: [x,y]\n").unwrap();
    let expected = emit_yaml_vec(&tree, tree.root(), EmitOptions::default()).unwrap();

    let mut fmt = FmtWriter::new(String::new());
    emit_yaml_to(&tree, tree.root(), EmitOptions::default(), &mut fmt).unwrap();
    assert_eq!(fmt.into_inner().as_bytes(), expected);

    #[cfg(feature = "std")]
    {
        let mut io = IoWriter::new(Vec::new());
        emit_yaml_to(&tree, tree.root(), EmitOptions::default(), &mut io).unwrap();
        assert_eq!(io.into_inner(), expected);
    }

    let mut appended = b"prefix\n".to_vec();
    let written = append_yaml(&tree, tree.root(), EmitOptions::default(), &mut appended).unwrap();
    assert_eq!(written, expected.len());
    assert_eq!(&appended[..7], b"prefix\n");
    assert_eq!(&appended[7..], expected);
}

#[test]
fn emission_errors() {
    let stream = parse::parse_tree(b"---\na\n---\nb\n").unwrap();
    let error = emit_json_vec(
        &stream,
        stream.root(),
        EmitOptions::default().json_err_on_stream(true),
    )
    .unwrap_err();
    assert!(matches!(error, EmitError::JsonStream { node } if node == stream.root()));

    let tagged = parse::parse_tree(b"a: !kind value\n").unwrap();
    let error = emit_json_vec(
        &tagged,
        tagged.root(),
        EmitOptions::default().json_err_on_tag(true),
    )
    .unwrap_err();
    assert!(matches!(error, EmitError::JsonTag { .. }));

    let anchored = parse::parse_tree(b"a: &anchor value\n").unwrap();
    let error = emit_json_vec(
        &anchored,
        anchored.root(),
        EmitOptions::default().json_err_on_anchor(true),
    )
    .unwrap_err();
    assert!(matches!(error, EmitError::JsonAnchor { .. }));

    let nested = parse::parse_tree(b"[x]\n").unwrap();
    let error =
        emit_json_vec(&nested, nested.root(), EmitOptions::default().max_depth(0)).unwrap_err();
    assert!(matches!(error, EmitError::MaxDepth { .. }));
    emit_json_vec(&nested, nested.root(), EmitOptions::default().max_depth(1)).unwrap();
}

fn baseline_expected(line: &str) -> Option<Expected> {
    let line = line
        .strip_prefix("yaml ")
        .or_else(|| line.strip_prefix("json "))?;
    if line.starts_with("parse-error") {
        return None;
    }
    let rest = line.strip_prefix("ok ").unwrap();
    let (required, output_hex) = rest.split_once(' ').unwrap_or((rest, ""));
    Some(Expected {
        required: required.parse().unwrap(),
        bytes: decode_hex(output_hex),
    })
}

#[test]
#[ignore = "Phase 4 recorded emission differential; run through gate phase-4"]
fn emit_vs_baseline() {
    let path = repo_root().join("fixtures/parse-cases/emit-baseline.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let mut comparisons = 0;
    for block in text.split("case ").skip(1) {
        let mut lines = block.lines();
        let (name, subject) = lines.next().unwrap().split_once(' ').unwrap();
        let input = decode_hex(subject);
        let yaml = baseline_expected(lines.next().unwrap());
        let json = baseline_expected(lines.next().unwrap());
        assert_eq!(yaml.is_some(), json.is_some(), "{name}");
        let parsed = parse::parse_tree(&input);
        assert_eq!(parsed.is_ok(), yaml.is_some(), "{name}");
        let Ok(tree) = parsed else {
            continue;
        };
        for (json, expected) in [(false, yaml.unwrap()), (true, json.unwrap())] {
            let actual = actual(&tree, tree.root(), json, EmitOptions::default());
            assert_eq!(actual, expected, "{name} json={json}");
            comparisons += 1;
        }
    }
    eprintln!("emission baseline: {comparisons} outputs match");
}

#[test]
#[ignore = "Phase 4 live emission differential; run through gate phase-4"]
fn emit_vs_live_oracle() {
    let mut failures = Vec::new();
    let mut comparisons = 0;
    for case in load_cases() {
        let Ok(tree) = parse::parse_tree(&case.yaml) else {
            continue;
        };
        for json in [false, true] {
            let Some(expected) = oracle(&case.yaml, false, json, "root", 5, 80, 64) else {
                continue;
            };
            let actual = actual(&tree, tree.root(), json, EmitOptions::default());
            comparisons += 1;
            difference(
                &mut failures,
                format!("{} {}", case.name, if json { "JSON" } else { "YAML" }),
                &case.yaml,
                expected,
                actual,
            );
        }
    }
    check_failures(failures, comparisons);
}

#[test]
#[ignore = "Phase 4 option differential; run through gate phase-4"]
fn options_vs_live_oracle() {
    let mut failures = Vec::new();
    let mut comparisons = 0;
    for case in load_cases() {
        let Ok(tree) = parse::parse_tree(&case.yaml) else {
            continue;
        };
        for json in [false, true] {
            for flags in [0, 1, 2, 3, 7] {
                for cols in [9, 80] {
                    let Some(expected) = oracle(&case.yaml, false, json, "root", flags, cols, 64)
                    else {
                        continue;
                    };
                    let actual = actual(&tree, tree.root(), json, options(flags, cols));
                    comparisons += 1;
                    difference(
                        &mut failures,
                        format!(
                            "{case_name} {json} flags={flags} cols={cols}",
                            case_name = case.name
                        ),
                        &case.yaml,
                        expected,
                        actual,
                    );
                }
            }
        }
    }
    check_failures(failures, comparisons);
}

#[test]
#[ignore = "Phase 4 selected-node differential; run through gate phase-4"]
fn nodes_vs_live_oracle() {
    let inputs: &[&[u8]] = &[
        b"a: 1\nb: [x, {y: z}]\nc:\n - &anc foo\n - *anc\n",
        b"---\na: {b: [1, 2], c: text}\n---\n- x\n- y: z\n",
        b"%TAG !m! !my-\n--- !m!doc\na: !m!kind &v value\nb: *v\n",
        b"? |\n  multi\n  line\n: >\n  folded\n  value\n",
        b"[a, {b: c}, [d, e], &x f, *x]\n",
        b"{a: 1, b: [2, 3], c: {d: 4}}\n",
    ];
    let mut failures = Vec::new();
    let mut comparisons = 0;
    for input in inputs {
        let tree = parse::parse_tree(input).unwrap();
        for raw in 0..tree.size() {
            let id = NodeId::new(raw);
            for json in [false, true] {
                for flags in [0, 4, 5, 8, 12, 13] {
                    let Some(expected) =
                        oracle(input, false, json, &raw.to_string(), flags, 80, 64)
                    else {
                        continue;
                    };
                    let actual = actual(&tree, id, json, options(flags, 80));
                    comparisons += 1;
                    difference(
                        &mut failures,
                        format!("node={raw} {json} flags={flags}"),
                        input,
                        expected,
                        actual,
                    );
                }
            }
        }
    }
    check_failures(failures, comparisons);
}

#[test]
#[ignore = "Phase 4 JSON-input differential; run through gate phase-4"]
fn json_input_vs_oracle() {
    let inputs: &[&[u8]] = &[
        b"null",
        b"[]",
        b"{}",
        b"[1,true,false,null,\"x\",-0.5,1e2]",
        b"{\"a\":[1,2],\"b\":{\"c\":\"d\"}}",
    ];
    let mut failures = Vec::new();
    let mut comparisons = 0;
    for input in inputs {
        let tree = parse::parse_json_tree(input).unwrap();
        for json in [false, true] {
            let expected = oracle(input, true, json, "root", 5, 80, 64).unwrap();
            let actual = actual(&tree, tree.root(), json, EmitOptions::default());
            comparisons += 1;
            difference(
                &mut failures,
                format!("JSON input, json={json}"),
                input,
                expected,
                actual,
            );
        }
    }
    check_failures(failures, comparisons);
}

fn scalar(tree: &Tree, span: Option<ryml::Span>) -> String {
    span.map(|span| hex(tree.resolve(span).unwrap_or(&[])))
        .unwrap_or_else(|| "-".to_string())
}

fn normalized(tree: &Tree) -> String {
    let mut out = String::new();
    for directive in tree.tag_directives() {
        out.push_str(&format!(
            "td {} {} {}\n",
            scalar(tree, Some(directive.handle)),
            scalar(tree, Some(directive.prefix)),
            directive.doc_id.get()
        ));
    }
    for raw in 0..tree.size() {
        let id = NodeId::new(raw);
        let node = tree.node(id);
        out.push_str(&format!(
            "n {} {:08x} {} {} {} {} {} {} {} {}\n",
            raw,
            node.ty().bits(),
            scalar(tree, node.key().get()),
            scalar(tree, node.key().tag()),
            scalar(tree, node.key().anchor()),
            scalar(tree, node.val().get()),
            scalar(tree, node.val().tag()),
            scalar(tree, node.val().anchor()),
            node.parent().map_or(u32::MAX, |id| id.get()),
            node.first_child().map_or(u32::MAX, |id| id.get()),
        ));
    }
    out
}

fn roundtrip(name: &str, input: &[u8], failures: &mut Vec<String>) {
    let Ok(tree0) = parse::parse_tree(input) else {
        return;
    };
    let opts = EmitOptions::default();
    let yaml1 = emit_yaml_vec(&tree0, tree0.root(), opts).unwrap();
    let tree1 = parse::parse_tree(&yaml1).unwrap();
    let yaml2 = emit_yaml_vec(&tree1, tree1.root(), opts).unwrap();
    let tree2 = parse::parse_tree(&yaml2).unwrap();
    let yaml3 = emit_yaml_vec(&tree2, tree2.root(), opts).unwrap();
    let tree3 = parse::parse_tree(&yaml3).unwrap();
    let yaml4 = emit_yaml_vec(&tree3, tree3.root(), opts).unwrap();
    if yaml2 != yaml3 || yaml3 != yaml4 {
        failures.push(format!("{name}: emitted YAML did not stabilize"));
    }
    let norm1 = normalized(&tree1);
    let norm2 = normalized(&tree2);
    let norm3 = normalized(&tree3);
    if norm1 != norm2 || norm2 != norm3 {
        failures.push(format!(
            "{name}: normalized trees differ across four levels"
        ));
    }
}

fn suite_inputs(dir: &Path, inputs: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            suite_inputs(&path, inputs);
        } else if path
            .file_name()
            .is_some_and(|name| name == "in.yaml" || name == "in.json")
        {
            inputs.push((
                path.to_string_lossy().into_owned(),
                std::fs::read(&path).unwrap(),
            ));
        }
    }
}

#[test]
fn four_level_roundtrip() {
    let mut failures = Vec::new();
    for case in load_cases() {
        roundtrip(&case.name, &case.yaml, &mut failures);
    }
    let mut inputs = Vec::new();
    suite_inputs(&repo_root().join("fixtures/yaml-test-suite"), &mut inputs);
    for (name, input) in inputs {
        roundtrip(&name, &input, &mut failures);
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn invalid_node_error() {
    let tree = parse::parse_tree(b"a: b\n").unwrap();
    let mut out = [0; 8];
    assert!(emit_yaml(&tree, NodeId::NONE, EmitOptions::default(), &mut out).is_err());
}
