use ryml::parse::{self, EventDump, FixedParserScratch, ParserOptions, State, TagCacheEntry};

use crate::document;

#[derive(Debug, PartialEq, Eq)]
struct FixedEventAttempt {
    evts: Vec<i32>,
    source: Vec<u8>,
    arena: Vec<u8>,
    required_events: usize,
    required_arena: usize,
    fits: bool,
}

fn options(src: &[u8]) -> ParserOptions {
    let flags = src.first().copied().unwrap_or(0);
    ParserOptions::default()
        .scalar_filtering(flags & 1 == 0)
        .resolve_tags(flags & 2 != 0)
        .resolve_tags_all(flags & 4 != 0)
        .detect_flow_ml(flags & 8 != 0)
}

fn owning(src: &[u8], json: bool) -> Result<EventDump, parse::ParseError> {
    let opts = options(src);
    if json {
        parse::parse_json_events_with(src, opts)
    } else {
        parse::parse_events_with(src, opts)
    }
}

fn fixed(
    src: &[u8],
    json: bool,
    event_cap: usize,
    arena_cap: usize,
) -> Result<FixedEventAttempt, parse::ParseError> {
    // A fresh source and fresh scratch are mandatory after the sizing pass:
    // fixed parsing deliberately mutates its source even when output overflows.
    let mut source = src.to_vec();
    let mut evts = vec![0; event_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); src.len() + 16];
    let mut tags = vec![TagCacheEntry::default(); src.len() + 16];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let opts = options(src);
    let handler = if json {
        parse::parse_fixedjson_events_with(&mut evts, &mut arena, &mut source, &mut scratch, opts)?
    } else {
        parse::parse_fixed_events_with(&mut evts, &mut arena, &mut source, &mut scratch, opts)?
    };
    Ok(FixedEventAttempt {
        evts: handler.evts().to_vec(),
        source,
        arena: handler.arena().to_vec(),
        required_events: handler.required_size_events(),
        required_arena: handler.required_size_arena(),
        fits: handler.fits_buffers(),
    })
}

pub fn yaml_ints_resize(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let _ = std::hint::black_box(owning(src, false));
}

pub fn json_ints_resize(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let _ = std::hint::black_box(owning(src, true));
}

fn no_resize(data: &[u8], json: bool) {
    let Some(src) = document(data) else {
        return;
    };
    let event_cap = src.len() / 3;
    let arena_cap = src.len() / 4;
    match owning(src, json) {
        Err(expected) => match fixed(src, json, event_cap, arena_cap) {
            Err(actual) => assert_eq!(actual.pos, expected.pos),
            Ok(_) => panic!("fixed parser accepted input rejected by growable parser"),
        },
        Ok(expected) => {
            let probe = match fixed(src, json, event_cap, arena_cap) {
                Ok(probe) => probe,
                Err(err) => panic!("fixed sizing parse failed: {err}"),
            };
            assert_eq!(probe.required_events, expected.evts.len());
            assert_eq!(probe.required_arena, expected.arena.len());
            assert_eq!(
                probe.fits,
                event_cap >= expected.evts.len() && arena_cap >= expected.arena.len()
            );

            // Retry from pristine input at exactly the reported requirements.
            let exact = match fixed(src, json, probe.required_events, probe.required_arena) {
                Ok(exact) => exact,
                Err(err) => panic!("exact fixed retry failed: {err}"),
            };
            assert!(exact.fits);
            assert_eq!(exact.required_events, expected.evts.len());
            assert_eq!(exact.required_arena, expected.arena.len());
            assert_eq!(exact.evts, expected.evts);
            assert_eq!(exact.source, expected.src);
            assert_eq!(exact.arena, expected.arena);
        }
    }
}

pub fn yaml_ints_noresize(data: &[u8]) {
    no_resize(data, false);
}

pub fn json_ints_noresize(data: &[u8]) {
    no_resize(data, true);
}
