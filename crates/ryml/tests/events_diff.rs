//! Phase 2 parser differential: the Rust event stream against the recorded
//! C++ oracle baseline (`fixtures/parse-cases/baseline.txt`) and, when
//! `RYML_ORACLE_BIN` is set, against the live oracle binary.
//!
//! Each case is compared byte-for-byte in the oracle's `events` output
//! format, which includes the flat integer-event array (with `AREN`/`PEX2`
//! markers), the in-place-modified source, the used arena bytes and, for
//! malformed documents, the document-relative error position.
//!
//! `RYML_DIFF_FOCUS` limits the corpus to case names containing the value
//! (development aid; the phase gate always runs the full corpus).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use ryml::parse::{self, ParserOptions};

#[derive(Clone, Copy)]
enum EventOptions {
    Default,
    Unfiltered,
    Resolve,
    ResolveAll,
}

impl EventOptions {
    fn parser(self) -> ParserOptions {
        match self {
            EventOptions::Default => ParserOptions::default(),
            EventOptions::Unfiltered => ParserOptions::default().scalar_filtering(false),
            EventOptions::Resolve => ParserOptions::default().resolve_tags(true),
            EventOptions::ResolveAll => ParserOptions::default()
                .resolve_tags(true)
                .resolve_tags_all(true),
        }
    }

    fn oracle_arg(self) -> Option<&'static str> {
        match self {
            EventOptions::Default => None,
            EventOptions::Unfiltered => Some("unfiltered"),
            EventOptions::Resolve => Some("resolve"),
            EventOptions::ResolveAll => Some("resolve-all"),
        }
    }
}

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

/// Render a parse result in exactly the oracle's `events` output format.
fn render(yaml: &[u8], opts: EventOptions) -> String {
    match parse::parse_events_with(yaml, opts.parser()) {
        Ok(dump) => {
            let mut out = String::new();
            out.push_str("ok\n");
            out.push_str(&format!("evts {}\n", dump.evts.len()));
            for &e in &dump.evts {
                out.push_str(&format!("e {:08x}\n", e as u32));
            }
            out.push_str(&format!("src {}\n", dump.src.len()));
            out.push_str(&format!("s {}\n", hex(&dump.src)));
            out.push_str(&format!("arena {}\n", dump.arena.len()));
            out.push_str(&format!("a {}\n", hex(&dump.arena)));
            out
        }
        Err(e) => format!("err {} {} {}\n", e.pos.offset, e.pos.line, e.pos.col),
    }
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
    let text = std::fs::read_to_string(fixtures().join("baseline.txt")).unwrap();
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

fn oracle_events(bin: &str, yaml: &[u8], opts: EventOptions) -> String {
    let mut cmd = Command::new(bin);
    cmd.arg("events");
    if let Some(mode) = opts.oracle_arg() {
        cmd.arg(mode);
    }
    let out = cmd.arg(hex(yaml)).output().expect("run oracle");
    assert!(
        out.status.success(),
        "oracle failed for {}: {}",
        hex(yaml),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn render_isolated(yaml: &[u8], opts: EventOptions) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(yaml, opts))) {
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

fn check_against(reference: impl Fn(&Case) -> String, label: &str, opts: EventOptions) {
    let cases = load_manifest();
    let mut failures = Vec::new();
    for case in &cases {
        let expected = reference(case);
        let actual = render_isolated(&case.yaml, opts);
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
#[ignore = "Phase 2 differential; run through `gate phase-2`"]
fn parser_vs_baseline() {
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
        "parser vs recorded C++ baseline",
        EventOptions::Default,
    );
}

#[test]
#[ignore = "Phase 2 differential; run through `gate phase-2`"]
fn parser_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("parser_vs_live_oracle: RYML_ORACLE_BIN not set, skipping");
        return;
    };
    check_against(
        |case| oracle_events(&bin, &case.yaml, EventOptions::Default),
        "parser vs live C++ oracle",
        EventOptions::Default,
    );
}

fn check_live_options(opts: EventOptions, label: &str) {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("{label}: RYML_ORACLE_BIN not set, skipping");
        return;
    };
    check_against(|case| oracle_events(&bin, &case.yaml, opts), label, opts);
}

#[test]
#[ignore = "Phase 2 option differential; run through `gate phase-2`"]
fn unfiltered_live_oracle() {
    check_live_options(
        EventOptions::Unfiltered,
        "unfiltered parser vs live C++ oracle",
    );
}

#[test]
#[ignore = "Phase 2 option differential; run through `gate phase-2`"]
fn resolve_live_oracle() {
    check_live_options(
        EventOptions::Resolve,
        "custom-tag-resolving parser vs live C++ oracle",
    );
}

#[test]
#[ignore = "Phase 2 option differential; run through `gate phase-2`"]
fn resolve_all_live_oracle() {
    check_live_options(
        EventOptions::ResolveAll,
        "all-tag-resolving parser vs live C++ oracle",
    );
}
