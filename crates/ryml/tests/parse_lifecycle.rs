//! Event-sink lifecycle coverage for direct and convenience parse entry points.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::rc::Rc;

use ryml::parse::{
    EventSink, IntsHandler, Location, ParseError, Parser, ParserOptions, State, parse_in_place,
    parse_json_in_place,
};
use ryml::{CapacityError, NodeType, Span};

#[derive(Clone, Default)]
struct Lifecycle(Rc<Cell<[usize; 3]>>);

impl Lifecycle {
    fn add(&self, index: usize) {
        let mut counts = self.0.get();
        counts[index] += 1;
        self.0.set(counts);
    }
}

struct TrackingSink<T> {
    inner: T,
    lifecycle: Lifecycle,
}

impl<T> TrackingSink<T> {
    fn new(inner: T, lifecycle: Lifecycle) -> Self {
        Self { inner, lifecycle }
    }
}

macro_rules! delegate {
    ($(fn $name:ident($($arg:ident : $ty:ty),*) $(-> $ret:ty)?;)+) => {
        $(
            fn $name(&mut self, $($arg: $ty),*) $(-> $ret)? {
                self.inner.$name($($arg),*)
            }
        )+
    };
}

impl<T: EventSink> EventSink for TrackingSink<T> {
    type Stack = T::Stack;

    fn stack(&self) -> &[State] {
        self.inner.stack()
    }

    fn stack_mut(&mut self) -> &mut Self::Stack {
        self.inner.stack_mut()
    }

    fn arena(&self) -> &[u8] {
        self.inner.arena()
    }

    fn start_parse(&mut self) {
        self.lifecycle.add(0);
        self.inner.start_parse();
    }

    fn finish_parse(&mut self) {
        self.lifecycle.add(1);
        self.inner.finish_parse();
    }

    fn cancel_parse(&mut self) {
        self.lifecycle.add(2);
        self.inner.cancel_parse();
    }

    delegate! {
        fn alloc_arena(len: usize) -> Result<Span, CapacityError>;
        fn arena_mut() -> &mut [u8];
        fn push_state() -> Result<(), ParseError>;
        fn pop_state();
        fn begin_stream();
        fn end_stream();
        fn begin_doc() -> Result<(), ParseError>;
        fn end_doc();
        fn begin_doc_expl() -> Result<(), ParseError>;
        fn end_doc_expl();
        fn begin_map_key_flow() -> Result<(), ParseError>;
        fn begin_map_key_block() -> Result<(), ParseError>;
        fn begin_map_val_flow() -> Result<(), ParseError>;
        fn begin_map_val_block() -> Result<(), ParseError>;
        fn end_map_block();
        fn end_map_flow(multiline: bool, multiline_style: NodeType);
        fn begin_seq_key_flow() -> Result<(), ParseError>;
        fn begin_seq_key_block() -> Result<(), ParseError>;
        fn begin_seq_val_flow() -> Result<(), ParseError>;
        fn begin_seq_val_block() -> Result<(), ParseError>;
        fn end_seq_block();
        fn end_seq_flow(multiline: bool, multiline_style: NodeType);
        fn add_sibling() -> Result<(), ParseError>;
        fn graft_map_key_flow() -> Result<(), ParseError>;
        fn graft_map_key_block() -> Result<(), ParseError>;
        fn set_key_empty();
        fn set_val_empty();
        fn set_key_scalar_plain(s: Span);
        fn set_val_scalar_plain(s: Span);
        fn set_key_scalar_dquoted(s: Span);
        fn set_val_scalar_dquoted(s: Span);
        fn set_key_scalar_squoted(s: Span);
        fn set_val_scalar_squoted(s: Span);
        fn set_key_scalar_literal(s: Span);
        fn set_val_scalar_literal(s: Span);
        fn set_key_scalar_folded(s: Span);
        fn set_val_scalar_folded(s: Span);
        fn mark_key_scalar_unfiltered();
        fn mark_val_scalar_unfiltered();
        fn set_key_anchor(s: Span);
        fn set_val_anchor(s: Span);
        fn set_key_ref(s: Span);
        fn set_val_ref(s: Span);
        fn set_key_tag(s: Span);
        fn set_val_tag(s: Span);
        fn add_directive_yaml(version: Span);
        fn add_directive_tag(handle: Span, prefix: Span) -> bool;
        fn resolve_tag(tag: Span, src: &[u8], pos: Location) -> Result<Span, ParseError>;
        fn prepare_locations(src: &[u8], enabled: bool) -> Result<(), ParseError>;
    }
}

fn check_direct(json: bool, input: &[u8], expected: [usize; 3]) {
    let lifecycle = Lifecycle::default();
    let sink = TrackingSink::new(IntsHandler::new(), lifecycle.clone());
    let mut source = input.to_vec();
    let mut parser = Parser::new(sink, &mut source, ParserOptions::default());
    let result = if json {
        parser.parse_json()
    } else {
        parser.parse()
    };
    assert_eq!(result.is_ok(), expected[2] == 0);
    assert_eq!(lifecycle.0.get(), expected);
}

fn check_wrapper(json: bool, input: &[u8], expected: [usize; 3]) {
    let lifecycle = Lifecycle::default();
    let sink = TrackingSink::new(IntsHandler::new(), lifecycle.clone());
    let mut source = input.to_vec();
    let result = if json {
        parse_json_in_place(sink, &mut source, ParserOptions::default())
    } else {
        parse_in_place(sink, &mut source, ParserOptions::default())
    };
    assert_eq!(result.is_ok(), expected[2] == 0);
    assert_eq!(lifecycle.0.get(), expected);
}

#[test]
fn sink_lifecycle_is_balanced() {
    for json in [false, true] {
        let valid: &[u8] = if json { b"[\"a\"]" } else { b"[a]\n" };
        check_direct(json, valid, [1, 1, 0]);
        check_wrapper(json, valid, [1, 1, 0]);
        check_direct(json, b"[", [1, 0, 1]);
        check_wrapper(json, b"[", [1, 0, 1]);
    }
}
