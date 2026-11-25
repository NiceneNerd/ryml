//! YAML test-suite conformance through the integer-event representation.
//!
//! The renderer is a port of `extra::ievt::events_ints_to_testsuite()`. The
//! comparison follows ryml's suite policy: document markers and tag spelling
//! are normalized, while structure, anchors, scalar bytes and scalar/container
//! styles remain significant. Both LF and CRLF inputs are checked for every
//! `in.yaml` and `in.json` part.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use ryml::evt::Evt;
use ryml::parse::{self, EventDump};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

struct Case {
    name: String,
    src: Vec<u8>,
    events: Vec<u8>,
    error: bool,
}

fn load_parts(dir: &Path, cases: &mut Vec<Case>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            load_parts(&path, cases);
        }
    }
    let event_path = dir.join("test.event");
    if !event_path.is_file() {
        return;
    }
    let events = std::fs::read(event_path).unwrap();
    let error = dir.join("error").is_file();
    for part in ["in.yaml", "in.json"] {
        let path = dir.join(part);
        if !path.is_file() {
            continue;
        }
        let unix = std::fs::read(&path).unwrap();
        for windows in [false, true] {
            let src = if windows {
                let mut converted = Vec::with_capacity(unix.len() + unix.len() / 8);
                let mut prev = 0;
                for (i, byte) in unix.iter().enumerate() {
                    if *byte == b'\n' {
                        converted.extend(unix[prev..i].iter().filter(|byte| **byte != b'\r'));
                        converted.extend_from_slice(b"\r\n");
                        prev = i + 1;
                    }
                }
                converted.extend(unix[prev..].iter().filter(|byte| **byte != b'\r'));
                converted
            } else {
                unix.clone()
            };
            let name = format!(
                "{}:{part}:{}",
                dir.strip_prefix(repo_root().join("fixtures/yaml-test-suite"))
                    .unwrap()
                    .display(),
                if windows { "crlf" } else { "lf" }
            );
            cases.push(Case {
                name,
                src,
                events: events.clone(),
                error,
            });
        }
    }
}

fn load_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    load_parts(&repo_root().join("fixtures/yaml-test-suite"), &mut cases);
    let focus = std::env::var("RYML_DIFF_FOCUS").ok();
    cases.retain(|case| {
        focus
            .as_ref()
            .is_none_or(|focus| case.name.contains(focus.as_str()))
    });
    assert!(!cases.is_empty(), "no YAML suite cases selected");
    cases
}

fn scalar<'a>(dump: &'a EventDump, evts: &[i32], i: usize) -> &'a [u8] {
    let evt = Evt(evts[i]);
    let off = usize::try_from(evts[i + 1]).unwrap();
    let len = usize::try_from(evts[i + 2]).unwrap();
    let src = if evt.has_any(Evt::AREN) {
        &dump.arena
    } else {
        &dump.src
    };
    &src[off..off + len]
}

fn push_str(out: &mut String, bytes: &[u8]) {
    out.push_str(std::str::from_utf8(bytes).unwrap());
}

fn push_escaped(out: &mut String, bytes: &[u8]) {
    let mut prev = 0;
    let mut i = 0;
    while i < bytes.len() {
        let (replacement, skip) = match bytes[i] {
            b'\n' => ("\\n", 1),
            b'\\' => ("\\\\", 1),
            b'\t' => ("\\t", 1),
            b'\r' => ("\\r", 1),
            0 => ("\\0", 1),
            0x0c => ("\\f", 1),
            0x08 => ("\\b", 1),
            0x07 => ("\\a", 1),
            0x0b => ("\\v", 1),
            0x1b => ("\\e", 1),
            0xc2 if bytes.get(i + 1) == Some(&0xa0) => ("\\_", 2),
            0xc2 if bytes.get(i + 1) == Some(&0x85) => ("\\N", 2),
            0xe2 if bytes.get(i..i + 3) == Some(&[0xe2, 0x80, 0xa8]) => ("\\L", 3),
            0xe2 if bytes.get(i..i + 3) == Some(&[0xe2, 0x80, 0xa9]) => ("\\P", 3),
            _ => {
                i += 1;
                continue;
            }
        };
        push_str(out, &bytes[prev..i]);
        out.push_str(replacement);
        i += skip;
        prev = i;
    }
    push_str(out, &bytes[prev..]);
}

/// Port of `events_ints_to_testsuite()` (including its pending anchor/tag
/// handling and scalar escaping).
fn events_to_suite(dump: &EventDump) -> String {
    let mut out = String::new();
    let mut tag: Option<&[u8]> = None;
    let mut anchor: Option<&[u8]> = None;
    let mut i = 0;
    while i < dump.evts.len() {
        let evt = Evt(dump.evts[i]);
        let getstr = || scalar(dump, &dump.evts, i);
        let mut props = |out: &mut String| {
            if let Some(anchor) = anchor.take() {
                out.push_str(" &");
                push_str(out, anchor);
            }
            if let Some(tag) = tag.take() {
                if tag.starts_with(b"<") {
                    out.push(' ');
                    push_str(out, tag);
                } else {
                    assert!(tag.starts_with(b"!"));
                    out.push_str(" <");
                    push_str(out, tag);
                    out.push('>');
                }
            }
        };
        if evt.has_any(Evt::SCLR) {
            out.push_str("=VAL");
            props(&mut out);
            let style = if evt.has_any(Evt::SQUO) {
                '\''
            } else if evt.has_any(Evt::DQUO) {
                '"'
            } else if evt.has_any(Evt::LITL) {
                '|'
            } else if evt.has_any(Evt::FOLD) {
                '>'
            } else {
                ':'
            };
            out.push(' ');
            out.push(style);
            push_escaped(&mut out, getstr());
            out.push('\n');
        } else if evt.has_all(Evt::BSEQ) {
            out.push_str(if evt.has_any(Evt::FLOW) {
                "+SEQ []"
            } else {
                "+SEQ"
            });
            props(&mut out);
            out.push('\n');
        } else if evt.has_all(Evt::ESEQ) {
            out.push_str("-SEQ\n");
        } else if evt.has_all(Evt::BMAP) {
            out.push_str(if evt.has_any(Evt::FLOW) {
                "+MAP {}"
            } else {
                "+MAP"
            });
            props(&mut out);
            out.push('\n');
        } else if evt.has_all(Evt::EMAP) {
            out.push_str("-MAP\n");
        } else if evt.has_any(Evt::ALIA) {
            out.push_str("=ALI *");
            push_str(&mut out, getstr());
            out.push('\n');
        } else if evt.has_any(Evt::TAG) {
            tag = Some(getstr());
        } else if evt.has_any(Evt::ANCH) {
            anchor = Some(getstr());
        } else if evt.has_all(Evt::BDOC) {
            out.push_str(if evt.has_any(Evt::EXPL) {
                "+DOC ---\n"
            } else {
                "+DOC\n"
            });
        } else if evt.has_all(Evt::EDOC) {
            out.push_str(if evt.has_any(Evt::EXPL) {
                "-DOC ...\n"
            } else {
                "-DOC\n"
            });
        } else if evt.has_all(Evt::BSTR) {
            out.push_str("+STR\n");
        } else if evt.has_all(Evt::ESTR) {
            out.push_str("-STR\n");
        }
        i += if evt.has_any(Evt::WSTR) { 3 } else { 1 };
    }
    out
}

/// Apply the source-level suite comparison policy. Tag normalization is
/// ignored, but tag presence is not; document explicitness is ignored.
fn canonical_events(events: &str) -> Vec<String> {
    events
        .lines()
        .map(|line| {
            if line.starts_with("+DOC") {
                if let Some(line) = line.strip_suffix(" ---") {
                    return line.to_string();
                }
            }
            if line.starts_with("-DOC") {
                if let Some(line) = line.strip_suffix(" ...") {
                    return line.to_string();
                }
            }
            if !(line.starts_with("=VAL") || line.starts_with("+MAP") || line.starts_with("+SEQ")) {
                return line.to_string();
            }
            let Some(open) = line.find('<') else {
                return line.to_string();
            };
            let Some(close) = line[open..].find('>').map(|pos| open + pos) else {
                return line.to_string();
            };
            // Only a leading property is a tag. A '<' in the scalar payload
            // must remain untouched.
            let before = &line[..open];
            let trimmed = before.trim_end();
            let property = matches!(trimmed, "=VAL" | "+MAP" | "+SEQ" | "+MAP {}" | "+SEQ []")
                || trimmed
                    .rsplit(' ')
                    .next()
                    .is_some_and(|token| token.starts_with('&'));
            if !property {
                return line.to_string();
            }
            format!("{}<tag>{}", before, &line[close + 1..])
        })
        .collect()
}

fn check_case(case: &Case) -> Result<(), String> {
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        parse::parse_events(&case.src)
    }));
    match parsed {
        Err(_) => Err("parser panicked".to_string()),
        Ok(Err(_)) if case.error => Ok(()),
        Ok(Err(err)) => Err(format!("unexpected parse error: {err:?}")),
        Ok(Ok(_)) if case.error => Err("expected a parse error".to_string()),
        Ok(Ok(dump)) => {
            let actual = events_to_suite(&dump);
            let expected = String::from_utf8(case.events.clone()).unwrap();
            let actual_lines = canonical_events(&actual);
            let expected_lines = canonical_events(&expected);
            if actual_lines == expected_lines {
                Ok(())
            } else {
                Err(format!("expected:\n{expected}\nactual:\n{actual}"))
            }
        }
    }
}

#[test]
#[ignore = "Phase 2 differential; run through `gate phase-2`"]
fn yaml_suite_events() {
    let cases = load_cases();
    let mut failures = Vec::new();
    for case in &cases {
        if let Err(error) = check_case(case) {
            failures.push(format!("=== {}\n{error}", case.name));
        }
    }
    if !failures.is_empty() {
        if std::env::var("RYML_DIFF_LIST").is_ok() {
            for failure in &failures {
                let mut lines = failure.lines();
                let name = lines.next().unwrap_or("");
                let reason = lines.next().unwrap_or("");
                eprintln!("DIFF\t{name}\t{reason}");
            }
        }
        panic!(
            "YAML suite: {} of {} cases differ:\n{}",
            failures.len(),
            cases.len(),
            failures
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    eprintln!("YAML suite: {} cases match", cases.len());
}
