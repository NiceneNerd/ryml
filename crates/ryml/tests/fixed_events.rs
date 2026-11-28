//! Fixed integer-event sizing and exact-retry differentials.

#![cfg(feature = "alloc")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use ryml::parse::{self, FixedParserScratch, ParserOptions, State, TagCacheEntry};

#[derive(Debug, PartialEq, Eq)]
struct FixedDump {
    evts: Vec<i32>,
    src: Vec<u8>,
    arena: Vec<u8>,
    required_events: usize,
    required_arena: usize,
    fits: bool,
}

fn parse_fixed(
    input: &[u8],
    opts: ParserOptions,
    event_cap: usize,
    arena_cap: usize,
    json: bool,
) -> Result<FixedDump, parse::ParseError> {
    let mut src = input.to_vec();
    let mut evts = vec![0; event_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); input.len() + 16];
    let mut tags = vec![TagCacheEntry::default(); input.len() + 16];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let handler = if json {
        parse::parse_fixedjson_events_with(&mut evts, &mut arena, &mut src, &mut scratch, opts)?
    } else {
        parse::parse_fixed_events_with(&mut evts, &mut arena, &mut src, &mut scratch, opts)?
    };
    Ok(FixedDump {
        evts: handler.evts().to_vec(),
        src,
        arena: handler.arena().to_vec(),
        required_events: handler.required_size_events(),
        required_arena: handler.required_size_arena(),
        fits: handler.fits_buffers(),
    })
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn oracle_required(json: bool, mode: Option<&str>, input: &[u8]) -> String {
    let oracle = std::env::var("RYML_ORACLE_BIN").unwrap();
    let mut command = Command::new(oracle);
    command.arg(if json {
        "json-required"
    } else {
        "events-required"
    });
    if let Some(mode) = mode {
        command.arg(mode);
    }
    let output = command.arg(hex(input)).output().unwrap();
    assert!(output.status.success(), "oracle failed: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn fixed_required_result(result: Result<FixedDump, parse::ParseError>) -> String {
    match result {
        Ok(dump) => format!(
            "ok\nrequired-events {}\nrequired-arena {}\n",
            dump.required_events, dump.required_arena
        ),
        Err(err) => format!("err {} {} {}\n", err.pos.offset, err.pos.line, err.pos.col),
    }
}

fn decode_hex(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks_exact(2) {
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

fn corpus(kind: &str) -> Vec<(String, Vec<u8>)> {
    let text = std::fs::read_to_string(fixtures().join(kind).join("manifest.txt")).unwrap();
    let focus = std::env::var("RYML_DIFF_FOCUS").ok();
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (name, subject) = line.split_once(' ').unwrap();
            (name.to_string(), decode_hex(subject))
        })
        .filter(|(name, _)| focus.as_ref().is_none_or(|focus| name.contains(focus)))
        .collect()
}

fn check_yaml_case(name: &str, input: &[u8], opts: ParserOptions) {
    let reference = match parse::parse_events_with(input, opts) {
        Ok(reference) => reference,
        Err(expected) => {
            let actual = parse_fixed(input, opts, 0, 0, false).unwrap_err();
            assert_eq!(actual.pos, expected.pos, "{name}");
            return;
        }
    };
    let required_events = reference.evts.len();
    let required_arena = reference.arena.len();
    let zero = parse_fixed(input, opts, 0, 0, false).unwrap();
    assert_eq!(zero.required_events, required_events, "{name}: zero events");
    assert_eq!(zero.required_arena, required_arena, "{name}: zero arena");
    assert!(!zero.fits, "{name}");

    for (events, arena, label) in [
        (required_events / 2, required_arena / 2, "half"),
        (0, required_arena, "arena only"),
        (required_events, 0, "events only"),
    ] {
        let sizing = parse_fixed(input, opts, events, arena, false).unwrap();
        assert_eq!(sizing.required_events, required_events, "{name}: {label}");
        assert_eq!(sizing.required_arena, required_arena, "{name}: {label}");
        assert_eq!(
            sizing.fits,
            events >= required_events && arena >= required_arena,
            "{name}: {label}"
        );
    }

    let exact = parse_fixed(input, opts, required_events, required_arena, false).unwrap();
    assert!(exact.fits, "{name}");
    assert_eq!(exact.evts, reference.evts, "{name}: events");
    assert_eq!(exact.src, reference.src, "{name}: source");
    assert_eq!(exact.arena, reference.arena, "{name}: arena");
}

#[test]
fn fixed_yaml_corpus() {
    let options = [
        ParserOptions::default(),
        ParserOptions::default().scalar_filtering(false),
        ParserOptions::default().resolve_tags(true),
        ParserOptions::default()
            .resolve_tags(true)
            .resolve_tags_all(true),
    ];
    for (name, input) in corpus("parse-cases") {
        for opts in options {
            check_yaml_case(&name, &input, opts);
        }
    }
}

#[test]
#[ignore = "phase-6 live no-resize oracle differential"]
fn fixed_yaml_oracle_sizes() {
    let options = [
        (None, ParserOptions::default()),
        (
            Some("unfiltered"),
            ParserOptions::default().scalar_filtering(false),
        ),
        (Some("resolve"), ParserOptions::default().resolve_tags(true)),
        (
            Some("resolve-all"),
            ParserOptions::default()
                .resolve_tags(true)
                .resolve_tags_all(true),
        ),
    ];
    for (name, input) in corpus("parse-cases") {
        for (mode, opts) in options {
            assert_eq!(
                fixed_required_result(parse_fixed(&input, opts, 0, 0, false)),
                oracle_required(false, mode, &input),
                "{name}: {mode:?}"
            );
        }
    }
}

#[test]
#[ignore = "phase-6 live no-resize oracle differential"]
fn fixed_json_oracle_sizes() {
    for (name, input) in corpus("json-cases") {
        assert_eq!(
            fixed_required_result(parse_fixed(&input, ParserOptions::default(), 0, 0, true)),
            oracle_required(true, None, &input),
            "{name}"
        );
    }
}

#[test]
fn fixed_json_corpus() {
    for (name, input) in corpus("json-cases") {
        let opts = ParserOptions::default();
        let reference = match parse::parse_json_events_with(&input, opts) {
            Ok(reference) => reference,
            Err(expected) => {
                let actual = parse_fixed(&input, opts, 0, 0, true).unwrap_err();
                assert_eq!(actual.pos, expected.pos, "{name}");
                continue;
            }
        };
        for (events, arena) in [
            (0, 0),
            (reference.evts.len() / 2, reference.arena.len() / 2),
            (reference.evts.len(), reference.arena.len()),
        ] {
            let actual = parse_fixed(&input, opts, events, arena, true).unwrap();
            assert_eq!(actual.required_events, reference.evts.len(), "{name}");
            assert_eq!(actual.required_arena, reference.arena.len(), "{name}");
            if events == reference.evts.len() && arena == reference.arena.len() {
                assert!(actual.fits, "{name}");
                assert_eq!(actual.evts, reference.evts, "{name}: events");
                assert_eq!(actual.src, reference.src, "{name}: source");
                assert_eq!(actual.arena, reference.arena, "{name}: arena");
            }
        }
    }
}
