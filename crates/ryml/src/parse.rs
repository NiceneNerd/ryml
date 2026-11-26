//! Parsing: the event-sink interface, the integer-event recorder, the parser
//! state stack and the engine.
//!
//! Phase 2 port of `ext/rapidyaml/src/c4/yml/parse_engine*` plus
//! `src_extra/c4/yml/extra/event_handler_ints.hpp`.

pub mod engine;
pub mod estimate;
pub mod handler;
pub mod state;

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

pub use engine::{ParseError, Parser, ParserOptions, parse_in_place, parse_json_in_place};
pub use estimate::estimate_tree_capacity;
pub use handler::{EventDump, EventSink, IntsHandler, TreeHandler};
pub use state::{Flags, LineContents, Location, State, Sub};

/// Parse `src` into the integer-event encoding (the differential entry
/// point). The source is copied and parsed in place, exactly like the C++
/// `parse_in_place_ev` call made by the oracle.
#[cfg(feature = "alloc")]
pub fn parse_events(src: &[u8]) -> Result<EventDump, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let sink = IntsHandler::new();
    let sink = parse_in_place(sink, &mut buf, ParserOptions::default())?;
    Ok(sink.into_dump(buf))
}

/// Parse `src` into the integer-event encoding with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_events_with(src: &[u8], opts: ParserOptions) -> Result<EventDump, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let sink = IntsHandler::new();
    let sink = parse_in_place(sink, &mut buf, opts)?;
    Ok(sink.into_dump(buf))
}

/// Parse `src` with the JSON engine into the integer-event encoding.
#[cfg(feature = "alloc")]
pub fn parse_json_events(src: &[u8]) -> Result<EventDump, ParseError> {
    parse_json_events_with(src, ParserOptions::default())
}

/// Parse `src` with the JSON engine and explicit options.
#[cfg(feature = "alloc")]
pub fn parse_json_events_with(src: &[u8], opts: ParserOptions) -> Result<EventDump, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let sink = IntsHandler::new();
    let sink = parse_json_in_place(sink, &mut buf, opts)?;
    Ok(sink.into_dump(buf))
}

fn tree_alloc_error() -> ParseError {
    ParseError {
        pos: Location {
            offset: 0,
            line: 1,
            col: 1,
        },
        msg: "could not allocate tree",
    }
}

/// The span representation stores source offsets and lengths as `u32`, so a
/// larger source cannot be represented. Reject it before copying.
fn check_source_size(src: &[u8]) -> Result<(), ParseError> {
    if src.len() > u32::MAX as usize {
        return Err(ParseError {
            pos: Location {
                offset: 0,
                line: 1,
                col: 1,
            },
            msg: "source is too large",
        });
    }
    Ok(())
}

/// Parse `src` into an owning tree. The modified in-place source is retained
/// by the tree so every source span remains resolvable after this returns.
#[cfg(feature = "alloc")]
pub fn parse_tree(src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_tree_with(src, ParserOptions::default())
}

/// Parse `src` into an owning tree with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_tree_with(src: &[u8], opts: ParserOptions) -> Result<crate::Tree, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let mut sink = TreeHandler::new().map_err(|_| tree_alloc_error())?;
    sink.reserve_from_source(&buf, opts)
        .map_err(|_| tree_alloc_error())?;
    let sink = parse_in_place(sink, &mut buf, opts)?;
    let mut tree = sink.into_tree();
    tree.set_source(buf);
    Ok(tree)
}

/// Parse `src` with the JSON engine into an owning tree.
#[cfg(feature = "alloc")]
pub fn parse_json_tree(src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_json_tree_with(src, ParserOptions::default())
}

/// Parse `src` with the JSON engine and explicit options into an owning tree.
#[cfg(feature = "alloc")]
pub fn parse_json_tree_with(src: &[u8], opts: ParserOptions) -> Result<crate::Tree, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let mut sink = TreeHandler::new().map_err(|_| tree_alloc_error())?;
    sink.reserve_from_source(&buf, opts)
        .map_err(|_| tree_alloc_error())?;
    let sink = parse_json_in_place(sink, &mut buf, opts)?;
    let mut tree = sink.into_tree();
    tree.set_source(buf);
    Ok(tree)
}
