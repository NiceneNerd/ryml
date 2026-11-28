//! Parsing: YAML and JSON entry points, the event-sink interface, the
//! integer-event recorder, parser state and scratch.
//!
//! Parse `src` into a `Tree` with `parse_tree`, or into integer
//! events with `parse_events`. JSON has its own engine: `parse_json_tree`
//! and `parse_json_events`. Fixed (no-alloc) parsing borrows caller-owned
//! buffers: [`parse_fixed_tree`] and [`parse_fixed_events`].

pub mod engine;
#[cfg(feature = "alloc")]
pub mod estimate;
pub mod handler;
pub mod state;

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

pub use engine::{ParseError, Parser, ParserOptions, parse_in_place, parse_json_in_place};
#[cfg(feature = "alloc")]
pub use estimate::estimate_tree_capacity;
#[cfg(feature = "alloc")]
pub use handler::{EventDump, IntsHandler, TreeHandler};
pub use handler::{EventSink, FixedIntsHandler, StateStack, TagCacheEntry, TreeSink};
pub use state::{Flags, LineContents, Location, State, Sub};

/// Parse `src` into integer events.
#[cfg(feature = "alloc")]
pub fn parse_events(src: &[u8]) -> Result<EventDump, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let sink = IntsHandler::new();
    let sink = parse_in_place(sink, &mut buf, ParserOptions::default())?;
    Ok(sink.into_dump(buf))
}

/// Parse `src` into integer events with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_events_with(src: &[u8], opts: ParserOptions) -> Result<EventDump, ParseError> {
    check_source_size(src)?;
    let mut buf: Vec<u8> = src.to_vec();
    let sink = IntsHandler::new();
    let sink = parse_in_place(sink, &mut buf, opts)?;
    Ok(sink.into_dump(buf))
}

/// Parse `src` with the JSON engine into integer events.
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

fn fixed_alloc_error(err: crate::CapacityError) -> ParseError {
    ParseError {
        pos: Location::default(),
        msg: "could not allocate fixed parser storage",
        capacity: Some(err),
    }
}

#[cfg(feature = "alloc")]
fn tree_alloc_error(err: crate::CapacityError) -> ParseError {
    ParseError {
        pos: Location::default(),
        msg: "could not allocate tree",
        capacity: Some(err),
    }
}

#[cfg(feature = "alloc")]
fn source_alloc_error(required: usize) -> ParseError {
    ParseError {
        pos: Location::default(),
        msg: "could not allocate source buffer",
        capacity: Some(crate::CapacityError {
            resource: crate::Resource::Source,
            required: Some(required),
        }),
    }
}

/// The span representation stores source offsets and lengths as `u32`, so a
/// larger source cannot be represented. Reject it before copying.
fn check_source_size(src: &[u8]) -> Result<(), ParseError> {
    if src.len() > u32::MAX as usize {
        return Err(ParseError {
            pos: Location::default(),
            msg: "source is too large",
            capacity: None,
        });
    }
    Ok(())
}

/// Caller-provided parser state and resolved-tag cache for fixed-capacity
/// parsing. Neither buffer is retained after the parse call returns.
pub struct FixedParserScratch<'a> {
    states: &'a mut [State],
    tags: &'a mut [TagCacheEntry],
}

impl<'a> FixedParserScratch<'a> {
    /// Borrow parser states and tag-cache entries. The state buffer needs one
    /// entry per open nesting level; the tag cache needs one entry per distinct
    /// resolved tag in a document.
    pub fn new(states: &'a mut [State], tags: &'a mut [TagCacheEntry]) -> Self {
        FixedParserScratch { states, tags }
    }
}

/// Parse YAML into fixed integer-event and arena buffers with default options.
pub fn parse_fixed_events<'e, 'a, 's>(
    evts: &'e mut [i32],
    arena: &'a mut [u8],
    src: &mut [u8],
    scratch: &'s mut FixedParserScratch<'s>,
) -> Result<FixedIntsHandler<'e, 'a, 's>, ParseError> {
    parse_fixed_events_with(evts, arena, src, scratch, ParserOptions::default())
}

/// Parse YAML into fixed integer-event and arena buffers with explicit options.
pub fn parse_fixed_events_with<'e, 'a, 's>(
    evts: &'e mut [i32],
    arena: &'a mut [u8],
    src: &mut [u8],
    scratch: &'s mut FixedParserScratch<'s>,
    opts: ParserOptions,
) -> Result<FixedIntsHandler<'e, 'a, 's>, ParseError> {
    check_source_size(src)?;
    let sink = FixedIntsHandler::new(evts, arena, scratch.states, scratch.tags)
        .map_err(fixed_alloc_error)?;
    parse_in_place(sink, src, opts)
}

/// Parse JSON into fixed integer-event and arena buffers with default options.
pub fn parse_fixedjson_events<'e, 'a, 's>(
    evts: &'e mut [i32],
    arena: &'a mut [u8],
    src: &mut [u8],
    scratch: &'s mut FixedParserScratch<'s>,
) -> Result<FixedIntsHandler<'e, 'a, 's>, ParseError> {
    parse_fixedjson_events_with(evts, arena, src, scratch, ParserOptions::default())
}

/// Parse JSON into fixed integer-event and arena buffers with explicit options.
pub fn parse_fixedjson_events_with<'e, 'a, 's>(
    evts: &'e mut [i32],
    arena: &'a mut [u8],
    src: &mut [u8],
    scratch: &'s mut FixedParserScratch<'s>,
    opts: ParserOptions,
) -> Result<FixedIntsHandler<'e, 'a, 's>, ParseError> {
    check_source_size(src)?;
    let sink = FixedIntsHandler::new(evts, arena, scratch.states, scratch.tags)
        .map_err(fixed_alloc_error)?;
    parse_json_in_place(sink, src, opts)
}

/// Parse YAML in place into a fixed tree with default options.
pub fn parse_fixed_tree<'a>(
    tree: crate::FixedTree<'a>,
    src: &mut [u8],
    scratch: &mut FixedParserScratch<'_>,
) -> Result<crate::FixedTree<'a>, ParseError> {
    parse_fixed_tree_with(tree, src, scratch, ParserOptions::default())
}

/// Parse YAML in place into a fixed tree with explicit options.
pub fn parse_fixed_tree_with<'a>(
    tree: crate::FixedTree<'a>,
    src: &mut [u8],
    scratch: &mut FixedParserScratch<'_>,
    opts: ParserOptions,
) -> Result<crate::FixedTree<'a>, ParseError> {
    check_source_size(src)?;
    let sink =
        TreeSink::from_fixed(tree, scratch.states, scratch.tags).map_err(fixed_alloc_error)?;
    let sink = parse_in_place(sink, src, opts)?;
    Ok(sink.into_tree())
}

/// Parse JSON in place into a fixed tree with default options.
pub fn parse_fixedjson_tree<'a>(
    tree: crate::FixedTree<'a>,
    src: &mut [u8],
    scratch: &mut FixedParserScratch<'_>,
) -> Result<crate::FixedTree<'a>, ParseError> {
    parse_fixedjson_tree_with(tree, src, scratch, ParserOptions::default())
}

/// Parse JSON in place into a fixed tree with explicit options.
pub fn parse_fixedjson_tree_with<'a>(
    tree: crate::FixedTree<'a>,
    src: &mut [u8],
    scratch: &mut FixedParserScratch<'_>,
    opts: ParserOptions,
) -> Result<crate::FixedTree<'a>, ParseError> {
    check_source_size(src)?;
    let sink =
        TreeSink::from_fixed(tree, scratch.states, scratch.tags).map_err(fixed_alloc_error)?;
    let sink = parse_json_in_place(sink, src, opts)?;
    Ok(sink.into_tree())
}

/// Parse `src` into an owning tree.
#[cfg(feature = "alloc")]
pub fn parse_tree(src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_tree_with(src, ParserOptions::default())
}

/// Parse `src` into an owning tree with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_tree_with(src: &[u8], opts: ParserOptions) -> Result<crate::Tree, ParseError> {
    let tree = crate::Tree::new().map_err(tree_alloc_error)?;
    parse_reusing_with(tree, src, opts)
}

/// Reuse an owning tree for a parse, replacing its previous contents.
#[cfg(feature = "alloc")]
pub fn parse_reusing(tree: crate::Tree, src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_reusing_with(tree, src, ParserOptions::default())
}

/// Reuse an owning tree for a parse with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_reusing_with(
    tree: crate::Tree,
    src: &[u8],
    opts: ParserOptions,
) -> Result<crate::Tree, ParseError> {
    check_source_size(src)?;
    let mut sink = TreeHandler::from_tree(tree).map_err(tree_alloc_error)?;
    let mut buf = sink.take_source().unwrap_or_default();
    buf.clear();
    buf.try_reserve(src.len())
        .map_err(|_| source_alloc_error(src.len()))?;
    buf.extend_from_slice(src);
    sink.reserve_from_source(&buf, opts)
        .map_err(tree_alloc_error)?;
    let sink = parse_in_place(sink, &mut buf, opts)?;
    let mut tree = sink.into_tree();
    tree.set_source(buf);
    Ok(tree)
}

/// Parse `src` into an owning tree using JSON rules.
#[cfg(feature = "alloc")]
pub fn parse_json_tree(src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_json_tree_with(src, ParserOptions::default())
}

/// Parse `src` into an owning tree using JSON rules with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_json_tree_with(src: &[u8], opts: ParserOptions) -> Result<crate::Tree, ParseError> {
    let tree = crate::Tree::new().map_err(tree_alloc_error)?;
    parse_json_reusing_with(tree, src, opts)
}

/// Reuse an owning tree for a JSON parse, replacing its previous contents.
#[cfg(feature = "alloc")]
pub fn parse_json_reusing(tree: crate::Tree, src: &[u8]) -> Result<crate::Tree, ParseError> {
    parse_json_reusing_with(tree, src, ParserOptions::default())
}

/// Reuse an owning tree for a JSON parse with explicit options.
#[cfg(feature = "alloc")]
pub fn parse_json_reusing_with(
    tree: crate::Tree,
    src: &[u8],
    opts: ParserOptions,
) -> Result<crate::Tree, ParseError> {
    check_source_size(src)?;
    let mut sink = TreeHandler::from_tree(tree).map_err(tree_alloc_error)?;
    let mut buf = sink.take_source().unwrap_or_default();
    buf.clear();
    buf.try_reserve(src.len())
        .map_err(|_| source_alloc_error(src.len()))?;
    buf.extend_from_slice(src);
    sink.reserve_from_source(&buf, opts)
        .map_err(tree_alloc_error)?;
    let sink = parse_json_in_place(sink, &mut buf, opts)?;
    let mut tree = sink.into_tree();
    tree.set_source(buf);
    Ok(tree)
}
