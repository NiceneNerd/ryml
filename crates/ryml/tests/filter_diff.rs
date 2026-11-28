//! Phase 1 filter differential (§8.5): every case in
//! `fixtures/filter-cases/manifest.txt` is run through `ryml::filter` in the
//! same modes as the C++ oracle (`tools/oracle-cpp filter`) and compared
//! line-for-line with the recorded oracle output in `baseline.txt`.
//!
//! When `RYML_ORACLE_BIN` points at a built oracle binary, the live oracle is
//! run per case and compared directly (the CI oracle job does this); the
//! committed baseline then double-checks the oracle build did not drift.
//! `RYML_FILTER_BASELINE` overrides the baseline path.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::filter::{self, Chomp};
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/filter-cases")
        .canonicalize()
        .unwrap()
}

fn hex_decode(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "odd hex length");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn hex_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len() * 2);
    for &byte in b {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((byte & 0xf) as u32, 16).unwrap());
    }
    out
}

#[derive(Clone, Copy)]
enum Style {
    Plain,
    Squoted,
    Dquoted,
    Literal,
    Folded,
}

struct Case {
    style: Style,
    indentation: usize,
    chomp: Chomp,
    subject: Vec<u8>,
    spec: String,
}

fn parse_chomp(s: &str) -> Chomp {
    match s {
        "strip" => Chomp::Strip,
        "keep" => Chomp::Keep,
        _ => Chomp::Clip,
    }
}

fn load_cases() -> Vec<Case> {
    let manifest = fixtures_dir().join("manifest.txt");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let mut cases = Vec::new();
    for line in text.lines() {
        // Keep the raw line (including a trailing space when the subject hex
        // is empty) so the case spec matches the baseline byte-for-byte.
        if line.trim_end().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(4, ' ');
        let style = match parts.next().unwrap() {
            "plain" => Style::Plain,
            "squoted" => Style::Squoted,
            "dquoted" => Style::Dquoted,
            "literal" => Style::Literal,
            "folded" => Style::Folded,
            other => panic!("unknown style {other}"),
        };
        let indentation: usize = parts.next().unwrap().parse().unwrap();
        let chomp = parse_chomp(parts.next().unwrap());
        let hex = parts.next().unwrap_or("");
        cases.push(Case {
            style,
            indentation,
            chomp,
            subject: hex_decode(hex),
            spec: line.to_string(),
        });
    }
    cases
}

/// One mode result, formatted exactly like the oracle line (without the
/// case prefix): `<mode> ok <len> <hex>` | `<mode> cap <req>` | `<mode> err`.
fn fmt_ok(mode: &str, bytes: &[u8]) -> String {
    format!("{mode} ok {} {}", bytes.len(), hex_encode(bytes))
}

fn fmt_cap(mode: &str, required: usize) -> String {
    format!("{mode} cap {required}")
}

fn fmt_err(mode: &str) -> String {
    format!("{mode} err")
}

fn srcdst(case: &Case, dst_cap: usize, mode: &str) -> String {
    let mut dst = vec![0u8; dst_cap];
    let r = match case.style {
        Style::Plain => filter::filter_plain(&case.subject, &mut dst, case.indentation),
        Style::Squoted => filter::filter_squoted(&case.subject, &mut dst),
        Style::Dquoted => filter::filter_dquoted(&case.subject, &mut dst),
        Style::Literal => {
            filter::filter_block_literal(&case.subject, &mut dst, case.indentation, case.chomp)
        }
        Style::Folded => {
            filter::filter_block_folded(&case.subject, &mut dst, case.indentation, case.chomp)
        }
    };
    match r {
        Ok(n) => fmt_ok(mode, &dst[..n]),
        Err(filter::FilterError::Capacity { required }) => fmt_cap(mode, required),
        Err(filter::FilterError::Syntax { .. } | filter::FilterError::InvalidRange { .. }) => {
            fmt_err(mode)
        }
    }
}

fn inplace(case: &Case, cap: usize, mode: &str) -> String {
    let len = case.subject.len();
    let mut buf = vec![0u8; len + 4096];
    buf[..len].copy_from_slice(&case.subject);
    let r = match case.style {
        Style::Plain => filter::filter_plain_inplace(&mut buf, len, cap, case.indentation),
        Style::Squoted => filter::filter_squoted_inplace(&mut buf, len, cap),
        Style::Dquoted => filter::filter_dquoted_inplace(&mut buf, len, cap),
        Style::Literal => {
            filter::filter_block_literal_inplace(&mut buf, len, cap, case.indentation, case.chomp)
        }
        Style::Folded => {
            filter::filter_block_folded_inplace(&mut buf, len, cap, case.indentation, case.chomp)
        }
    };
    match r {
        Ok(n) => fmt_ok(mode, &buf[..n]),
        Err(filter::FilterError::Capacity { required }) => fmt_cap(mode, required),
        Err(filter::FilterError::Syntax { .. } | filter::FilterError::InvalidRange { .. }) => {
            fmt_err(mode)
        }
    }
}

/// All mode results for one case, joined like the oracle baseline line.
fn run_case(case: &Case) -> String {
    let len = case.subject.len();
    let big = len + 4096;
    let modes: Vec<String> = match case.style {
        Style::Plain | Style::Squoted | Style::Literal | Style::Folded => vec![
            srcdst(case, big, "srcdst"),
            srcdst(case, 0, "srcdst0"),
            inplace(case, big, "inplace"),
            inplace(case, len, "inplace0"),
        ],
        Style::Dquoted => vec![
            srcdst(case, big, "srcdst"),
            srcdst(case, 0, "srcdst0"),
            inplace(case, big, "mid"),
            inplace(case, len, "mid0"),
        ],
    };
    let joined = modes.join(";");
    format!("{} => {}", case.spec, joined)
}

#[test]
fn filter_matches_oracle_baseline() {
    let cases = load_cases();
    assert!(cases.len() > 1000, "corpus shrank: {}", cases.len());

    let baseline_path = std::env::var("RYML_FILTER_BASELINE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| fixtures_dir().join("baseline.txt"));
    let baseline = std::fs::read_to_string(&baseline_path).unwrap();
    let expected: Vec<&str> = baseline
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    assert_eq!(
        expected.len(),
        cases.len(),
        "baseline/case count mismatch ({baseline_path:?})"
    );

    let mut mismatches = 0;
    for (i, case) in cases.iter().enumerate() {
        let got = run_case(case);
        if got != expected[i] {
            mismatches += 1;
            if mismatches <= 10 {
                eprintln!(
                    "case {i} {}\n  want: {}\n  got:  {}",
                    case.spec, expected[i], got
                );
            }
        }
    }
    assert_eq!(
        mismatches, 0,
        "{mismatches} filter mismatches vs {baseline_path:?}"
    );
}

#[test]
fn filter_vs_live_oracle() {
    let Ok(bin) = std::env::var("RYML_ORACLE_BIN") else {
        eprintln!("RYML_ORACLE_BIN not set; skipping live oracle comparison");
        return;
    };
    let cases = load_cases();
    let mut checked = 0;
    for case in &cases {
        let hex = hex_encode(&case.subject);
        let (style, ind, chomp) = match case.style {
            Style::Plain => ("plain", case.indentation, "clip"),
            Style::Squoted => ("squoted", 0, "clip"),
            Style::Dquoted => ("dquoted", 0, "clip"),
            Style::Literal => ("literal", case.indentation, chomp_str(case.chomp)),
            Style::Folded => ("folded", case.indentation, chomp_str(case.chomp)),
        };
        let out = Command::new(&bin)
            .args(["filter", style, &ind.to_string(), chomp, &hex])
            .output()
            .unwrap();
        assert!(out.status.success(), "oracle failed on {}", case.spec);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let oracle_lines: Vec<&str> = stdout.lines().map(str::trim_end).collect();
        let got = run_case(case);
        let rust_modes: Vec<&str> = got.split(" => ").nth(1).unwrap().split(';').collect();
        assert_eq!(
            oracle_lines.len(),
            rust_modes.len(),
            "mode count mismatch on {}",
            case.spec
        );
        for (o, r) in oracle_lines.iter().zip(rust_modes.iter()) {
            assert_eq!(
                o.trim_end(),
                r.trim_end(),
                "live oracle mismatch on {}",
                case.spec
            );
        }
        checked += 1;
    }
    assert!(checked > 1000);
}

#[test]
fn inplace_filter_range_errors() {
    let mut buf = [b'a'; 4];
    let expected = filter::FilterError::InvalidRange {
        len: 5,
        cap: 5,
        buf_len: 4,
    };
    assert_eq!(
        filter::filter_plain_inplace(&mut buf, 5, 5, 0),
        Err(expected)
    );
    assert_eq!(
        filter::filter_squoted_inplace(&mut buf, 5, 5),
        Err(expected)
    );
    assert_eq!(
        filter::filter_dquoted_inplace(&mut buf, 5, 5),
        Err(expected)
    );
    assert_eq!(
        filter::filter_block_literal_inplace(&mut buf, 5, 5, 0, Chomp::Clip),
        Err(expected)
    );
    assert_eq!(
        filter::filter_block_folded_inplace(&mut buf, 5, 5, 0, Chomp::Clip),
        Err(expected)
    );
    assert_eq!(
        filter::filter_plain_inplace(&mut buf, 3, 2, 0),
        Err(filter::FilterError::InvalidRange {
            len: 3,
            cap: 2,
            buf_len: 4,
        })
    );
}

fn chomp_str(c: Chomp) -> &'static str {
    match c {
        Chomp::Clip => "clip",
        Chomp::Strip => "strip",
        Chomp::Keep => "keep",
    }
}
