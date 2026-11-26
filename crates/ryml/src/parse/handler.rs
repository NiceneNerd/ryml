//! Event sinks: the Rust analog of ryml's event handlers
//! (`event_handler_stack.hpp`, `event_handler_ints.hpp`).
//!
//! The engine drives a sink through [`EventSink`]; the sink owns the parser
//! state stack, the arena and the destination-specific bookkeeping. Scalars
//! are passed as [`Span`] (`origin` + offset + length), which subsumes the
//! C++ `csubstr` + pointer-containment checks: `Origin::Source` means the
//! string lives in the source buffer, `Origin::Arena` means it was copied to
//! the arena (the [`Evt::AREN`] flag in the integer-event encoding).
//!
//! Release-mode parity: C++ asserts are compiled out in the oracle build and
//! are documented here as comments.
//!
//! Each [`EventSink`] method maps 1:1 to the same-named C++ event-handler
//! method (`event_handler_tree.hpp`, `event_handler_ints.hpp`); the C++ source
//! is the authoritative reference for per-method semantics, and the
//! module-level prose above explains the encoding.
#![allow(missing_docs)]

use crate::evt::{Evt, prevstep};
use crate::parse::engine::{ParseError, ParserOptions};
use crate::parse::state::{Flags, NPOS, State};
use crate::{CapacityError, NodeId, NodeType, Origin, Span, Tree};
use alloc::vec;
use alloc::vec::Vec;

#[cfg(feature = "alloc")]
#[derive(Clone, Copy)]
struct TagDirective {
    handle: Span,
    prefix: Span,
    doc: u32,
}

#[cfg(feature = "alloc")]
impl Default for TagDirective {
    fn default() -> Self {
        TagDirective {
            handle: Span::source(0, 0),
            prefix: Span::source(0, 0),
            doc: 0,
        }
    }
}

#[cfg(feature = "alloc")]
#[derive(Clone, Copy)]
struct TagCacheEntry {
    tag: Span,
    resolved: Span,
    doc: u32,
}

/// Per-parse tag directives and resolved-tag cache (`TagDirectives` and
/// `TagCache` in C++). Directive storage is global and capped at four entries;
/// the document id on each entry provides the per-document lookup scope.
#[cfg(feature = "alloc")]
#[derive(Default)]
struct TagState {
    directives: [TagDirective; 4],
    num_directives: usize,
    cache: Vec<TagCacheEntry>,
    curr_doc: u32,
}

#[cfg(feature = "alloc")]
enum TagResolution {
    Existing(Span),
    Source(Span),
    Owned(Vec<u8>),
}

#[cfg(feature = "alloc")]
impl TagState {
    fn add_directive(&mut self, handle: Span, prefix: Span) -> bool {
        if self.num_directives == self.directives.len() {
            return false;
        }
        self.directives[self.num_directives] = TagDirective {
            handle,
            prefix,
            doc: self.curr_doc,
        };
        self.num_directives += 1;
        true
    }

    fn end_doc(&mut self) {
        self.curr_doc += 1;
    }

    fn lookup(&self, tag: &[u8], src: &[u8]) -> Option<TagDirective> {
        for directive in &self.directives[..self.num_directives] {
            let handle = span_bytes(directive.handle, src);
            if !tag.starts_with(handle) {
                continue;
            }
            if handle == b"!"
                && (tag.starts_with(b"!!")
                    || tag.starts_with(b"<")
                    || tag.starts_with(b"!<")
                    || is_custom_tag(tag))
            {
                continue;
            }
            if directive.doc == self.curr_doc {
                return Some(*directive);
            }
        }
        None
    }

    fn resolve(
        &self,
        tag: Span,
        src: &[u8],
        pos: crate::parse::state::Location,
    ) -> Result<(TagResolution, bool), ParseError> {
        let bytes = span_bytes(tag, src);
        if let Some(found) = self
            .cache
            .iter()
            .find(|entry| entry.doc == self.curr_doc && span_bytes(entry.tag, src) == bytes)
        {
            return Ok((TagResolution::Existing(found.resolved), false));
        }
        if bytes.starts_with(b"<") {
            if !bytes.ends_with(b">") {
                return Err(ParseError {
                    pos,
                    msg: "malformed tag",
                });
            }
            return Ok((TagResolution::Source(tag), true));
        }
        if bytes.starts_with(b"!<") {
            if !bytes.ends_with(b">") {
                return Err(ParseError {
                    pos,
                    msg: "malformed tag",
                });
            }
            return Ok((
                TagResolution::Source(Span::new(tag.origin(), tag.start() + 1, tag.len() - 1)),
                true,
            ));
        }
        if bytes.starts_with(b"!!") {
            if let Some(long) = standard_tag_long(&bytes[2..]) {
                return Ok((TagResolution::Owned(long.to_vec()), true));
            }
        }

        let (handle_len, prefix): (usize, &[u8]) = if let Some(directive) = self.lookup(bytes, src)
        {
            (
                span_bytes(directive.handle, src).len(),
                span_bytes(directive.prefix, src),
            )
        } else if bytes.starts_with(b"!!") {
            (2, b"tag:yaml.org,2002:")
        } else if is_custom_tag(bytes) {
            return Err(ParseError {
                pos,
                msg: "tag without matching directive",
            });
        } else {
            (1, b"!")
        };
        let rest = &bytes[handle_len..];
        let mut resolved = Vec::with_capacity(prefix.len() + rest.len() + 2);
        resolved.push(b'<');
        resolved.extend_from_slice(prefix);
        let mut pos_in_tag = 0;
        while pos_in_tag < rest.len() {
            let c = rest[pos_in_tag];
            if !is_valid_tag_char(c) {
                return Err(ParseError {
                    pos,
                    msg: "invalid tag",
                });
            }
            if c == b'%' {
                if pos_in_tag + 3 > rest.len() {
                    return Err(ParseError {
                        pos,
                        msg: "invalid tag",
                    });
                }
                let hi = hex_value(rest[pos_in_tag + 1]);
                let lo = hex_value(rest[pos_in_tag + 2]);
                let value = match (hi, lo) {
                    (Some(hi), Some(lo)) => (hi << 4) | lo,
                    _ => {
                        return Err(ParseError {
                            pos,
                            msg: "invalid tag",
                        });
                    }
                };
                if value > 127 {
                    return Err(ParseError {
                        pos,
                        msg: "invalid tag",
                    });
                }
                resolved.push(value);
                pos_in_tag += 3;
            } else {
                resolved.push(c);
                pos_in_tag += 1;
            }
        }
        resolved.push(b'>');
        Ok((TagResolution::Owned(resolved), true))
    }

    fn cache(&mut self, tag: Span, resolved: Span) {
        self.cache.push(TagCacheEntry {
            tag,
            resolved,
            doc: self.curr_doc,
        });
    }
}

#[cfg(feature = "alloc")]
fn span_bytes(span: Span, src: &[u8]) -> &[u8] {
    // Parser-created source spans are validated by the scanners and u32 source
    // size check. Keeping resolution centralized preserves that invariant.
    &src[span.start() as usize..span.start() as usize + span.len() as usize]
}

#[cfg(feature = "alloc")]
fn is_custom_tag(tag: &[u8]) -> bool {
    tag.len() > 2
        && tag[0] == b'!'
        && tag[1] != b'<'
        && tag[1..]
            .iter()
            .position(|&c| c == b'!')
            .is_some_and(|p| p > 0)
}

#[cfg(feature = "alloc")]
fn standard_tag_long(tag: &[u8]) -> Option<&'static [u8]> {
    let long: &'static [u8] = match tag {
        b"map" => b"<tag:yaml.org,2002:map>",
        b"omap" => b"<tag:yaml.org,2002:omap>",
        b"pairs" => b"<tag:yaml.org,2002:pairs>",
        b"set" => b"<tag:yaml.org,2002:set>",
        b"seq" => b"<tag:yaml.org,2002:seq>",
        b"binary" => b"<tag:yaml.org,2002:binary>",
        b"bool" => b"<tag:yaml.org,2002:bool>",
        b"float" => b"<tag:yaml.org,2002:float>",
        b"int" => b"<tag:yaml.org,2002:int>",
        b"merge" => b"<tag:yaml.org,2002:merge>",
        b"null" => b"<tag:yaml.org,2002:null>",
        b"str" => b"<tag:yaml.org,2002:str>",
        b"timestamp" => b"<tag:yaml.org,2002:timestamp>",
        b"value" => b"<tag:yaml.org,2002:value>",
        b"yaml" => b"<tag:yaml.org,2002:yaml>",
        _ => return None,
    };
    Some(long)
}

#[cfg(feature = "alloc")]
fn is_valid_tag_char(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'-' | b'#'
                | b';'
                | b'/'
                | b'?'
                | b':'
                | b'@'
                | b'&'
                | b'='
                | b'+'
                | b'$'
                | b'_'
                | b'.'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
                | b'%'
        )
}

#[cfg(feature = "alloc")]
fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// The event surface the parser drives (port of the `EventHandlerTree` /
/// `EventHandlerInts` method set that the engine calls).
pub trait EventSink {
    /// The parser state stack.
    fn stack(&self) -> &[State];
    /// The parser state stack, mutable.
    fn stack_mut(&mut self) -> &mut Vec<State>;

    /// Bump-allocate `len` bytes in the arena, returning an `Origin::Arena`
    /// span. Fixed sinks report [`CapacityError`] when the arena is full.
    fn alloc_arena(&mut self, len: usize) -> Result<Span, CapacityError>;
    /// The used portion of the arena.
    fn arena(&self) -> &[u8];
    /// The arena, mutable (the engine writes filtered scalars here).
    fn arena_mut(&mut self) -> &mut [u8];

    /// Push a state level (port of `_stack_push` + handler `_push`).
    fn push_state(&mut self) -> Result<(), ParseError>;
    /// Pop a state level (port of `_stack_pop` + handler `_pop`).
    fn pop_state(&mut self);

    fn start_parse(&mut self);
    fn finish_parse(&mut self);
    fn cancel_parse(&mut self);

    fn begin_stream(&mut self);
    fn end_stream(&mut self);
    fn begin_doc(&mut self) -> Result<(), ParseError>;
    fn end_doc(&mut self);
    fn begin_doc_expl(&mut self) -> Result<(), ParseError>;
    fn end_doc_expl(&mut self);

    fn begin_map_key_flow(&mut self) -> Result<(), ParseError>;
    fn begin_map_key_block(&mut self) -> Result<(), ParseError>;
    fn begin_map_val_flow(&mut self) -> Result<(), ParseError>;
    fn begin_map_val_block(&mut self) -> Result<(), ParseError>;
    fn end_map_block(&mut self);
    fn end_map_flow(&mut self, multiline: bool, multiline_style: NodeType);

    fn begin_seq_key_flow(&mut self) -> Result<(), ParseError>;
    fn begin_seq_key_block(&mut self) -> Result<(), ParseError>;
    fn begin_seq_val_flow(&mut self) -> Result<(), ParseError>;
    fn begin_seq_val_block(&mut self) -> Result<(), ParseError>;
    fn end_seq_block(&mut self);
    fn end_seq_flow(&mut self, multiline: bool, multiline_style: NodeType);

    fn add_sibling(&mut self) -> Result<(), ParseError>;
    fn graft_map_key_flow(&mut self) -> Result<(), ParseError>;
    fn graft_map_key_block(&mut self) -> Result<(), ParseError>;

    fn set_key_empty(&mut self);
    fn set_val_empty(&mut self);
    fn set_key_scalar_plain(&mut self, s: Span);
    fn set_val_scalar_plain(&mut self, s: Span);
    fn set_key_scalar_dquoted(&mut self, s: Span);
    fn set_val_scalar_dquoted(&mut self, s: Span);
    fn set_key_scalar_squoted(&mut self, s: Span);
    fn set_val_scalar_squoted(&mut self, s: Span);
    fn set_key_scalar_literal(&mut self, s: Span);
    fn set_val_scalar_literal(&mut self, s: Span);
    fn set_key_scalar_folded(&mut self, s: Span);
    fn set_val_scalar_folded(&mut self, s: Span);
    fn mark_key_scalar_unfiltered(&mut self);
    fn mark_val_scalar_unfiltered(&mut self);

    fn set_key_anchor(&mut self, s: Span);
    fn set_val_anchor(&mut self, s: Span);
    fn set_key_ref(&mut self, s: Span);
    fn set_val_ref(&mut self, s: Span);
    fn set_key_tag(&mut self, s: Span);
    fn set_val_tag(&mut self, s: Span);
    fn add_directive_yaml(&mut self, version: Span);
    /// Add a `%TAG` directive. Returns `false` when the directive table is
    /// full (`RYML_MAX_TAG_DIRECTIVES`), which is a parse error.
    fn add_directive_tag(&mut self, handle: Span, prefix: Span) -> bool;
    /// Resolve `tag` against the current document's directives, caching the
    /// result (`ParseEngine::_resolve_tag`). The error position is the
    /// parser's position after scanning the tag.
    #[cfg(feature = "alloc")]
    fn resolve_tag(
        &mut self,
        tag: Span,
        src: &[u8],
        pos: crate::parse::state::Location,
    ) -> Result<Span, ParseError>;

    /// Snapshot the source's newline offsets before parsing mutates it
    /// (`ParseEngine::_prepare_locations`). `enabled == false` clears any
    /// snapshot from a previous parse.
    fn prepare_locations(&mut self, _src: &[u8], _enabled: bool) -> Result<(), ParseError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Shared stack bookkeeping (EventHandlerStack)
// ---------------------------------------------------------------------------

/// `_stack_should_push_on_begin_doc`: the root is promoted to a stream when
/// it already has content before a new doc begins.
fn push_on_begin_doc(stack: &[State]) -> bool {
    if stack.len() != 1 {
        return false;
    }
    let s = &stack[0];
    s.has_children
        || s.evt_type
            .has_any(NodeType::DOC | NodeType::VAL | NodeType::MAP | NodeType::SEQ)
}

/// `_stack_should_pop_on_end_doc`.
fn pop_on_end_doc(stack: &[State]) -> bool {
    stack.len() > 1 && stack[stack.len() - 1].evt_type.has_any(NodeType::DOC)
}

/// `_stack_reset_root`.
fn stack_reset_root(stack: &mut Vec<State>) {
    stack.clear();
    stack.push(State::default());
}

/// `_stack_push` (with the handler's `_push` extension applied by callers).
///
/// C++ uses `push_top()`, which copies the current top state before resetting
/// the fields that must not be inherited.
fn stack_push(stack: &mut Vec<State>) {
    let top = stack.len() - 1;
    let mut pushed = stack[top].clone();
    pushed.reset_after_push();
    stack.push(pushed);
}

/// `_stack_pop`.
fn stack_pop(stack: &mut Vec<State>) {
    // C++ asserts parent non-null and size > 1.
    let top = stack.len() - 1;
    let parent = top - 1;
    let popped = stack[top].clone();
    stack[parent].reset_before_pop(&popped);
    stack.pop();
}

/// Contents of an integer-event recording: the flat event array, the
/// (possibly in-place modified) source and the used arena bytes.
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDump {
    pub evts: Vec<i32>,
    pub src: Vec<u8>,
    pub arena: Vec<u8>,
}

/// Records the integer-event encoding of a parse (port of
/// `extra::ievt::EventHandlerInts<true>`, the resizing variant used by the
/// C++ oracle).
///
/// Representation: `evts` always holds `m_evt.len + 1` slots; the trailing
/// slot is the scratch slot that C++ keeps at `ptr[m_evt.len]` (zero after a
/// flag-only event, `PEX2` after a string event), and sends OR their flags
/// into it.
#[cfg(feature = "alloc")]
pub struct IntsHandler {
    stack: Vec<State>,
    evts: Vec<i32>,
    arena: Vec<u8>,
    arena_pos: usize,
    evt_prev: i32,
    tags: TagState,
}

#[cfg(feature = "alloc")]
impl Default for IntsHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl IntsHandler {
    pub fn new() -> Self {
        let mut stack = Vec::new();
        stack_reset_root(&mut stack);
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = NodeType::NOTYPE;
        stack[0].evt_id = 0;
        IntsHandler {
            stack,
            evts: vec![0],
            arena: Vec::new(),
            arena_pos: 0,
            evt_prev: 0,
            tags: TagState::default(),
        }
    }

    /// The flat event array (without the internal scratch slot).
    pub fn evts(&self) -> &[i32] {
        let len = self.evts.len() - 1;
        &self.evts[..len]
    }

    /// The used arena bytes.
    pub fn arena(&self) -> &[u8] {
        &self.arena[..self.arena_pos]
    }

    /// Finish the parse and take the recording.
    pub fn into_dump(self, src: Vec<u8>) -> EventDump {
        EventDump {
            evts: self.evts[..self.evts.len() - 1].to_vec(),
            src,
            arena: self.arena[..self.arena_pos].to_vec(),
        }
    }

    #[inline(always)]
    fn curr(&mut self) -> &mut State {
        let top = self.stack.len() - 1;
        &mut self.stack[top]
    }

    #[inline(always)]
    fn enable(&mut self, bits: NodeType) {
        self.curr().evt_type.add(bits);
    }

    /// `_mark_parent_with_children_`.
    #[inline(always)]
    fn mark_parent_with_children(&mut self) {
        let n = self.stack.len();
        if n > 1 {
            self.stack[n - 2].has_children = true;
        }
    }

    /// `_grow_arena`: `next = max(2*len, len+more, 256)`.
    fn grow_arena(&mut self, more: usize) {
        let next = core::cmp::max(self.arena.len() + more, 2 * self.arena.len());
        let next = core::cmp::max(next, 256);
        self.arena.resize(next, 0);
    }

    /// `alloc_arena`, resizing variant: always succeeds.
    fn alloc_arena_impl(&mut self, len: usize) -> Span {
        if len > self.arena.len().saturating_sub(self.arena_pos) {
            self.grow_arena(len);
        }
        let span = Span::arena(self.arena_pos as u32, len as u32);
        self.arena_pos += len;
        span
    }

    /// `_next` (WSTR-based, as in the ints handler).
    #[inline(always)]
    fn next(&self, pos: i32) -> i32 {
        let i = pos as usize;
        pos + if Evt(self.evts[i]).has_any(Evt::WSTR) {
            3
        } else {
            1
        }
    }

    /// `_prev` (PEX2-based).
    #[inline(always)]
    fn prev(&self, pos: i32) -> i32 {
        let i = pos as usize;
        pos - if Evt(self.evts[i]).has_any(Evt::PEX2) {
            3
        } else {
            1
        }
    }

    /// `_send_flag_only_`: OR flags into the scratch slot, then advance and
    /// zero the next scratch slot.
    fn send_flag_only(&mut self, flags: Evt) {
        let len = self.evts.len() - 1;
        self.evts[len] |= flags.0;
        self.curr().evt_id = len as i32;
        self.evt_prev = len as i32;
        self.evts.push(0);
    }

    /// `_send_str_`: OR flags into the scratch slot, append the string's
    /// offset/length slots and a `PEX2` scratch marker, then advance by 3.
    fn send_str(&mut self, s: Span, flags: Evt) {
        let len = self.evts.len() - 1;
        self.evts[len] |= flags.0;
        // _add_scalar_:
        if s.origin() == Origin::Arena {
            self.evts[len] |= Evt::AREN.0;
        }
        self.evts.push(s.start() as i32);
        self.evts.push(s.len() as i32);
        self.evts.push(Evt::PEX2.0);
        self.curr().evt_id = len as i32;
        self.evt_prev = len as i32;
    }

    /// `_mark_scalar_unfiltered`: OR `UNFL` into the scratch slot, so it
    /// lands on the next event (the scalar the engine sends right after).
    fn mark_unfiltered(&mut self) {
        let len = self.evts.len() - 1;
        self.evts[len] |= Evt::UNFL.0;
    }

    /// `_get_latest_empty_scalar`: `m_src.first(0)`.
    fn empty_scalar() -> Span {
        Span::source(0, 0)
    }

    /// `translate_flowml_`: FLOW_ML1/MLN/MLX map to FML1/FMLN/FMLX by a
    /// fixed 11-bit shift.
    #[inline(always)]
    fn translate_flowml(style: NodeType) -> Evt {
        Evt((style.bits() << 11) as i32)
    }

    /// `find_matching_open_` (event_ints.cpp): index of the begin event
    /// matching the given end event.
    fn find_matching_open(&self, pos: i32) -> i32 {
        let evt = Evt(self.evts[pos as usize]);
        const MASK_OPEN_CLOSE: i32 =
            (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7);
        let close = evt.0 & MASK_OPEN_CLOSE;
        let open = (close & !(1 << 3)) | (1 << 2);
        let mut pos = pos - prevstep(evt);
        let mut count: u32 = 0;
        while pos >= 0 {
            let evt = Evt(self.evts[pos as usize]);
            if (evt.0 & close) == close {
                count += 1;
            } else if (evt.0 & open) == open {
                // post-decrement check: match only when count was zero
                if count == 0 {
                    return pos;
                }
                count -= 1;
            }
            pos -= prevstep(evt);
        }
        // C++ reports a basic error here; unreachable for well-formed events.
        0
    }

    /// `_extend_left_to_include_tag_and_or_anchor`.
    fn extend_left_to_annotations(&self, pos: i32) -> i32 {
        let mut pos = pos;
        let mut prev = self.prev(pos);
        while prev > 0 {
            let evt = Evt(self.evts[prev as usize]);
            if evt.has_none(Evt::TAG | Evt::ANCH) {
                break;
            }
            pos = prev;
            prev = self.prev(prev);
        }
        pos
    }

    /// `graft_as_map_key_` (outer).
    fn graft_as_map_key(&mut self, sty: Evt, stack_bits: NodeType) {
        // C++ asserts m_evt.len > 2 and m_evt_prev > 0.
        let mut pos = self.evt_prev;
        if Evt(self.evts[pos as usize]).has_any(Evt::WSTR) {
            pos = self.graft_scalar(sty);
        } else {
            pos = self.graft_container(sty);
        }
        // The inner graft made room for the shift, which also supplies the
        // scratch slot for the incremented logical event length. C++ only
        // increments m_evt.len here, once.
        let len = self.evts.len() - 2;
        self.curr().evt_id = len as i32 - 2;
        self.evt_prev += 1;
        self.enable(stack_bits);
        self.push_state_impl();
        let parent = self.stack.len() - 2;
        self.stack[parent].evt_id = pos;
    }

    fn push_state_impl(&mut self) {
        stack_push(&mut self.stack);
        self.curr().evt_type = NodeType::NOTYPE;
    }

    /// `graft_as_map_key_sclr_`: insert the BMAP event before the previous
    /// scalar event, and turn the scalar into its key.
    fn graft_scalar(&mut self, sty: Evt) -> i32 {
        let pos = self.extend_left_to_annotations(self.evt_prev);
        // make room for the shift (C++ grows when len+1 >= cap)
        self.evts.push(0);
        let mut i = pos;
        while i <= self.evt_prev {
            self.evts[i as usize] |= Evt::KEY.0;
            self.evts[i as usize] &= !Evt::VAL.0;
            i = self.next(i);
        }
        // The helper's push supplies the destination slot for the shift, while
        // the logical event length is still the pre-push value.
        let len = self.evts.len() - 2;
        let num_move = len as i32 + 1 - pos;
        let from = pos as usize;
        let to = from + 1;
        let count = num_move as usize;
        self.evts.copy_within(from..from + count, to);
        // start the map; C++ assigns the event outright, dropping KEY/VAL.
        self.evts[pos as usize] = (Evt::VAL | Evt::BMAP | sty).0;
        // move PEX2 to pos
        if Evt(self.evts[(pos + 1) as usize]).has_any(Evt::PEX2) {
            self.evts[pos as usize] |= Evt::PEX2.0;
            self.evts[(pos + 1) as usize] &= !Evt::PEX2.0;
        }
        pos
    }

    /// `graft_as_map_key_cont_`: insert the BMAP event before the begin of
    /// the previous container, and set the container as key.
    fn graft_container(&mut self, sty: Evt) -> i32 {
        // C++ asserts the prev event is an end container event.
        let pos = self.find_matching_open(self.evt_prev);
        // make room for the shift; the logical event length is unchanged
        self.evts.push(0);
        let len = self.evts.len() - 2;
        let num_move = len as i32 + 1 - pos;
        let from = pos as usize;
        self.evts
            .copy_within(from..from + num_move as usize, from + 1);
        // start the map (keep existing keyval)
        self.evts[pos as usize] &= Evt::KEY.0 | Evt::VAL.0;
        self.evts[pos as usize] |= (Evt::BMAP | sty).0;
        // set the container as key, not val
        self.evts[(pos + 1) as usize] |= Evt::KEY.0;
        self.evts[(pos + 1) as usize] &= !Evt::VAL.0;
        // move PEX2 to pos
        if Evt(self.evts[(pos + 1) as usize]).has_any(Evt::PEX2) {
            self.evts[pos as usize] |= Evt::PEX2.0;
            self.evts[(pos + 1) as usize] &= !Evt::PEX2.0;
        }
        pos
    }
}

#[cfg(feature = "alloc")]
impl EventSink for IntsHandler {
    fn stack(&self) -> &[State] {
        &self.stack
    }
    fn stack_mut(&mut self) -> &mut Vec<State> {
        &mut self.stack
    }
    fn alloc_arena(&mut self, len: usize) -> Result<Span, CapacityError> {
        Ok(self.alloc_arena_impl(len))
    }
    fn arena(&self) -> &[u8] {
        &self.arena[..self.arena_pos]
    }
    fn arena_mut(&mut self) -> &mut [u8] {
        let pos = self.arena_pos;
        &mut self.arena[..pos]
    }
    fn push_state(&mut self) -> Result<(), ParseError> {
        self.push_state_impl();
        Ok(())
    }
    fn pop_state(&mut self) {
        stack_pop(&mut self.stack);
    }
    fn start_parse(&mut self) {
        let node_id = self.curr().node_id;
        self.curr().start_parse(node_id);
    }
    fn finish_parse(&mut self) {}
    fn cancel_parse(&mut self) {
        while self.stack.len() > 1 {
            stack_pop(&mut self.stack);
        }
    }

    fn begin_stream(&mut self) {
        self.send_flag_only(Evt::BSTR);
    }
    fn end_stream(&mut self) {
        self.send_flag_only(Evt::ESTR);
    }

    fn begin_doc(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::BDOC);
        if push_on_begin_doc(&self.stack) {
            self.push_state_impl();
            self.enable(NodeType::DOC);
        }
        Ok(())
    }
    fn end_doc(&mut self) {
        self.send_flag_only(Evt::EDOC);
        if pop_on_end_doc(&self.stack) {
            stack_pop(&mut self.stack);
        }
        self.tags.end_doc();
    }
    fn begin_doc_expl(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::BDOC | Evt::EXPL);
        self.push_state_impl();
        self.enable(NodeType::DOC);
        Ok(())
    }
    fn end_doc_expl(&mut self) {
        self.send_flag_only(Evt::EDOC | Evt::EXPL);
        if pop_on_end_doc(&self.stack) {
            stack_pop(&mut self.stack);
        }
        self.tags.end_doc();
    }

    fn begin_map_key_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BMAP | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::MAP | NodeType::FLOW_SL);
        self.push_state_impl();
        Ok(())
    }
    fn begin_map_key_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BMAP);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::MAP | NodeType::BLOCK);
        self.push_state_impl();
        Ok(())
    }
    fn begin_map_val_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BMAP | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::MAP | NodeType::FLOW_SL);
        self.push_state_impl();
        Ok(())
    }
    fn begin_map_val_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BMAP);
        self.mark_parent_with_children();
        self.enable(NodeType::MAP | NodeType::BLOCK);
        self.push_state_impl();
        Ok(())
    }
    fn end_map_block(&mut self) {
        stack_pop(&mut self.stack);
        self.send_flag_only(Evt::EMAP);
    }
    fn end_map_flow(&mut self, multiline: bool, multiline_style: NodeType) {
        stack_pop(&mut self.stack);
        let evt_id = self.curr().evt_id as usize;
        let bits = if multiline {
            Self::translate_flowml(multiline_style)
        } else {
            Evt::FSL
        };
        self.evts[evt_id] |= bits.0;
        self.send_flag_only(Evt::EMAP);
    }

    fn begin_seq_key_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BSEQ | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::SEQ | NodeType::FLOW_SL);
        self.push_state_impl();
        Ok(())
    }
    fn begin_seq_key_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BSEQ);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::SEQ | NodeType::BLOCK);
        self.push_state_impl();
        Ok(())
    }
    fn begin_seq_val_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BSEQ | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::SEQ | NodeType::FLOW_SL);
        self.push_state_impl();
        Ok(())
    }
    fn begin_seq_val_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BSEQ);
        self.mark_parent_with_children();
        self.enable(NodeType::SEQ | NodeType::BLOCK);
        self.push_state_impl();
        Ok(())
    }
    fn end_seq_block(&mut self) {
        stack_pop(&mut self.stack);
        self.send_flag_only(Evt::ESEQ);
    }
    fn end_seq_flow(&mut self, multiline: bool, multiline_style: NodeType) {
        stack_pop(&mut self.stack);
        let evt_id = self.curr().evt_id as usize;
        let bits = if multiline {
            Self::translate_flowml(multiline_style)
        } else {
            Evt::FSL
        };
        self.evts[evt_id] |= bits.0;
        self.send_flag_only(Evt::ESEQ);
    }

    fn add_sibling(&mut self) -> Result<(), ParseError> {
        self.curr().evt_type = NodeType::NOTYPE;
        Ok(())
    }
    fn graft_map_key_flow(&mut self) -> Result<(), ParseError> {
        self.graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL);
        Ok(())
    }
    fn graft_map_key_block(&mut self) -> Result<(), ParseError> {
        self.graft_as_map_key(Evt(0), NodeType::MAP | NodeType::BLOCK);
        Ok(())
    }

    fn set_key_empty(&mut self) {
        let s = Self::empty_scalar();
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::PLAI);
        self.enable(NodeType::KEY | NodeType::KEY_PLAIN | NodeType::KEYNIL);
    }
    fn set_val_empty(&mut self) {
        let s = Self::empty_scalar();
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::PLAI);
        self.enable(NodeType::VAL | NodeType::VAL_PLAIN | NodeType::VALNIL);
    }
    fn set_key_scalar_plain(&mut self, s: Span) {
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::PLAI);
        self.enable(NodeType::KEY | NodeType::KEY_PLAIN);
    }
    fn set_val_scalar_plain(&mut self, s: Span) {
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::PLAI);
        self.enable(NodeType::VAL | NodeType::VAL_PLAIN);
    }
    fn set_key_scalar_dquoted(&mut self, s: Span) {
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::DQUO);
        self.enable(NodeType::KEY | NodeType::KEY_DQUO);
    }
    fn set_val_scalar_dquoted(&mut self, s: Span) {
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::DQUO);
        self.enable(NodeType::VAL | NodeType::VAL_DQUO);
    }
    fn set_key_scalar_squoted(&mut self, s: Span) {
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::SQUO);
        self.enable(NodeType::KEY | NodeType::KEY_SQUO);
    }
    fn set_val_scalar_squoted(&mut self, s: Span) {
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::SQUO);
        self.enable(NodeType::VAL | NodeType::VAL_SQUO);
    }
    fn set_key_scalar_literal(&mut self, s: Span) {
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::LITL);
        self.enable(NodeType::KEY | NodeType::KEY_LITERAL);
    }
    fn set_val_scalar_literal(&mut self, s: Span) {
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::LITL);
        self.enable(NodeType::VAL | NodeType::VAL_LITERAL);
    }
    fn set_key_scalar_folded(&mut self, s: Span) {
        self.send_str(s, Evt::KEY | Evt::SCLR | Evt::FOLD);
        self.enable(NodeType::KEY | NodeType::KEY_FOLDED);
    }
    fn set_val_scalar_folded(&mut self, s: Span) {
        self.send_str(s, Evt::VAL | Evt::SCLR | Evt::FOLD);
        self.enable(NodeType::VAL | NodeType::VAL_FOLDED);
    }
    fn mark_key_scalar_unfiltered(&mut self) {
        self.mark_unfiltered();
    }
    fn mark_val_scalar_unfiltered(&mut self) {
        self.mark_unfiltered();
    }

    fn set_key_anchor(&mut self, s: Span) {
        self.enable(NodeType::KEYANCH);
        self.send_str(s, Evt::KEY | Evt::ANCH);
    }
    fn set_val_anchor(&mut self, s: Span) {
        self.enable(NodeType::VALANCH);
        self.send_str(s, Evt::VAL | Evt::ANCH);
    }
    fn set_key_ref(&mut self, s: Span) {
        // C++ asserts begins_with('*') and sends ref.sub(1).
        let r = Span::new(s.origin(), s.start() + 1, s.len().saturating_sub(1));
        self.enable(NodeType::KEY | NodeType::KEYREF);
        self.send_str(r, Evt::KEY | Evt::ALIA);
    }
    fn set_val_ref(&mut self, s: Span) {
        let r = Span::new(s.origin(), s.start() + 1, s.len().saturating_sub(1));
        self.enable(NodeType::VAL | NodeType::VALREF);
        self.send_str(r, Evt::VAL | Evt::ALIA);
    }
    fn set_key_tag(&mut self, s: Span) {
        self.enable(NodeType::KEYTAG);
        self.send_str(s, Evt::KEY | Evt::TAG);
    }
    fn set_val_tag(&mut self, s: Span) {
        self.enable(NodeType::VALTAG);
        self.send_str(s, Evt::VAL | Evt::TAG);
    }
    fn add_directive_yaml(&mut self, version: Span) {
        self.send_str(version, Evt::YAML);
    }
    fn add_directive_tag(&mut self, handle: Span, prefix: Span) -> bool {
        if !self.tags.add_directive(handle, prefix) {
            return false;
        }
        self.send_str(handle, Evt::TAGH);
        self.send_str(prefix, Evt::TAGP);
        true
    }
    fn resolve_tag(
        &mut self,
        tag: Span,
        src: &[u8],
        pos: crate::parse::state::Location,
    ) -> Result<Span, ParseError> {
        let (resolution, cache) = self.tags.resolve(tag, src, pos)?;
        let resolved = match resolution {
            TagResolution::Existing(span) => span,
            TagResolution::Source(span) => span,
            TagResolution::Owned(bytes) => {
                let span = self.alloc_arena_impl(bytes.len());
                let start = span.start() as usize;
                self.arena[start..start + bytes.len()].copy_from_slice(&bytes);
                span
            }
        };
        if cache {
            self.tags.cache(tag, resolved);
        }
        Ok(resolved)
    }
}

#[cfg(feature = "alloc")]
impl IntsHandler {
    /// Number of event slots of the last parse (`required_size_events`).
    pub fn required_size_events(&self) -> usize {
        self.evts.len() - 1
    }
    /// Used arena bytes of the last parse (`required_size_arena`).
    pub fn required_size_arena(&self) -> usize {
        self.arena_pos
    }
}

// ---------------------------------------------------------------------------
// Tree handler
// ---------------------------------------------------------------------------

/// An owning, growable event sink which builds a root [`Tree`].
///
/// This is the root-destination subset of `EventHandlerTree`: node identity is
/// stored in the parser stack, while scalar views remain source/arena offsets.
pub struct TreeHandler {
    tree: Tree,
    stack: Vec<State>,
    tags: TagState,
}

impl TreeHandler {
    /// Create a handler with the tree's default initial node capacity.
    pub fn new() -> Result<Self, CapacityError> {
        let tree = Tree::new()?;
        let mut stack = Vec::new();
        stack_reset_root(&mut stack);
        stack[0].node_id = NodeId::ROOT;
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = tree.node(NodeId::ROOT).ty();
        Ok(TreeHandler {
            tree,
            stack,
            tags: TagState::default(),
        })
    }

    /// Take the completed tree. Install the parsed source with
    /// [`Tree::set_source`] when source spans need to be resolved.
    pub fn into_tree(self) -> Tree {
        self.tree
    }

    /// Reserve node slots from the source when the options ask for it
    /// (C++ `reserve_from_source_`). Called before parsing starts.
    pub fn reserve_from_source(
        &mut self,
        src: &[u8],
        opts: ParserOptions,
    ) -> Result<(), CapacityError> {
        crate::parse::estimate::reserve_from_source(&mut self.tree, src, opts)
    }

    #[inline(always)]
    fn curr(&mut self) -> &mut State {
        let top = self.stack.len() - 1;
        &mut self.stack[top]
    }

    fn error(&self, msg: &'static str) -> ParseError {
        ParseError {
            pos: self.stack[self.stack.len() - 1].pos,
            msg,
        }
    }

    fn enable(&mut self, bits: NodeType) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).ty_mut().add(bits);
        self.curr().evt_type.add(bits);
    }

    fn disable(&mut self, bits: NodeType) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).ty_mut().rem(bits);
        self.curr().evt_type.rem(bits);
    }

    fn push_impl(&mut self) -> Result<(), ParseError> {
        stack_push(&mut self.stack);
        let parent = self.stack[self.stack.len() - 2].node_id;
        match self.tree.append_child(parent) {
            Ok(id) => {
                let curr = self.curr();
                curr.node_id = id;
                curr.evt_type = NodeType::NOTYPE;
                Ok(())
            }
            Err(_) => {
                self.stack.pop();
                Err(self.error("could not grow tree"))
            }
        }
    }

    fn remove_speculative(&mut self) {
        if self.tree.size() <= 1 {
            return;
        }
        let last = NodeId::new(self.tree.size() - 1);
        let node = self.tree.node(last);
        if node.ty().is_notype() && node.raw_parent().is_some() {
            self.tree.release(last);
            let curr = self.curr();
            curr.node_id = NodeId::new(curr.node_id.get().saturating_sub(1));
        }
    }

    fn pop_impl(&mut self) {
        self.remove_speculative();
        stack_pop(&mut self.stack);
    }

    fn set_root_as_stream(&mut self) -> Result<(), ParseError> {
        self.tree
            .set_root_as_stream()
            .map_err(|_| self.error("could not grow tree"))?;
        self.curr().node_id = NodeId::ROOT;
        self.curr().evt_type.set(NodeType::STREAM);
        Ok(())
    }

    fn save_loc(&mut self) {
        let curr = self.curr();
        let id = curr.node_id;
        let off = curr.line_contents.rem.off;
        self.tree
            .node_mut(id)
            .val_mut()
            .set(Some(Span::source(off as u32, 0)));
    }

    fn begin_val(&mut self, bits: NodeType) -> Result<(), ParseError> {
        self.enable(bits);
        self.save_loc();
        self.push_impl()
    }

    fn reject_container_key(&self) -> ParseError {
        self.error("ryml trees cannot handle containers as keys")
    }

    fn set_key(&mut self, scalar: Option<Span>, bits: NodeType) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).key_mut().set(scalar);
        self.enable(bits);
    }

    fn set_val(&mut self, scalar: Option<Span>, bits: NodeType) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).val_mut().set(scalar);
        self.enable(bits);
    }

    fn set_ref(&mut self, s: Span, key: bool) {
        let id = self.curr().node_id;
        let anchor = Span::new(s.origin(), s.start() + 1, s.len().saturating_sub(1));
        let node = self.tree.node_mut(id);
        let scalar = if key { node.key_mut() } else { node.val_mut() };
        scalar.set(Some(s));
        scalar.set_anchor(Some(anchor));
        if key {
            self.enable(NodeType::KEY | NodeType::KEYREF);
        } else {
            self.enable(NodeType::VAL | NodeType::VALREF);
        }
    }
}

impl EventSink for TreeHandler {
    fn stack(&self) -> &[State] {
        &self.stack
    }
    fn stack_mut(&mut self) -> &mut Vec<State> {
        &mut self.stack
    }
    fn alloc_arena(&mut self, len: usize) -> Result<Span, CapacityError> {
        self.tree.arena_alloc(len)
    }
    fn arena(&self) -> &[u8] {
        self.tree.arena()
    }
    fn arena_mut(&mut self) -> &mut [u8] {
        self.tree.arena_mut()
    }
    fn push_state(&mut self) -> Result<(), ParseError> {
        self.push_impl()
    }
    fn pop_state(&mut self) {
        self.pop_impl();
    }
    fn start_parse(&mut self) {
        let id = self.curr().node_id;
        self.curr().start_parse(id);
    }
    fn finish_parse(&mut self) {}
    fn cancel_parse(&mut self) {
        while self.stack.len() > 1 {
            self.pop_impl();
        }
    }

    fn begin_stream(&mut self) {}
    fn end_stream(&mut self) {}
    fn begin_doc(&mut self) -> Result<(), ParseError> {
        if push_on_begin_doc(&self.stack) {
            self.set_root_as_stream()?;
            self.push_impl()?;
            self.enable(NodeType::DOC);
        }
        Ok(())
    }
    fn end_doc(&mut self) {
        if pop_on_end_doc(&self.stack) {
            self.remove_speculative();
            self.pop_impl();
        }
        self.tags.end_doc();
    }
    fn begin_doc_expl(&mut self) -> Result<(), ParseError> {
        if self.tree.node(NodeId::ROOT).ty().is_stream() {
            self.push_impl()?;
        } else {
            self.set_root_as_stream()?;
            let first = self.tree.node(NodeId::ROOT).raw_first_child();
            let ty = self.tree.node(first).ty();
            self.push_impl()?;
            if !ty.is_container() && !ty.has_any(NodeType::VAL) {
                self.remove_speculative();
                let id = self.tree.node(NodeId::ROOT).raw_last_child();
                let ty = self.tree.node(id).ty();
                self.curr().node_id = id;
                self.curr().evt_type.set(ty);
            }
        }
        self.enable(NodeType::DOC);
        Ok(())
    }
    fn end_doc_expl(&mut self) {
        self.remove_speculative();
        if pop_on_end_doc(&self.stack) {
            self.pop_impl();
        }
        self.tags.end_doc();
    }

    fn begin_map_key_flow(&mut self) -> Result<(), ParseError> {
        Err(self.reject_container_key())
    }
    fn begin_map_key_block(&mut self) -> Result<(), ParseError> {
        Err(self.reject_container_key())
    }
    fn begin_map_val_flow(&mut self) -> Result<(), ParseError> {
        self.begin_val(NodeType::MAP | NodeType::FLOW_SL)
    }
    fn begin_map_val_block(&mut self) -> Result<(), ParseError> {
        self.begin_val(NodeType::MAP | NodeType::BLOCK)
    }
    fn end_map_block(&mut self) {
        self.pop_impl();
    }
    fn end_map_flow(&mut self, multiline: bool, multiline_style: NodeType) {
        self.pop_impl();
        if multiline {
            self.disable(NodeType::FLOW_SL);
            self.enable(multiline_style);
        }
    }

    fn begin_seq_key_flow(&mut self) -> Result<(), ParseError> {
        Err(self.reject_container_key())
    }
    fn begin_seq_key_block(&mut self) -> Result<(), ParseError> {
        Err(self.reject_container_key())
    }
    fn begin_seq_val_flow(&mut self) -> Result<(), ParseError> {
        self.begin_val(NodeType::SEQ | NodeType::FLOW_SL)
    }
    fn begin_seq_val_block(&mut self) -> Result<(), ParseError> {
        self.begin_val(NodeType::SEQ | NodeType::BLOCK)
    }
    fn end_seq_block(&mut self) {
        self.pop_impl();
    }
    fn end_seq_flow(&mut self, multiline: bool, multiline_style: NodeType) {
        self.pop_impl();
        if multiline {
            self.disable(NodeType::FLOW_SL);
            self.enable(multiline_style);
        }
    }

    fn add_sibling(&mut self) -> Result<(), ParseError> {
        let parent = self.stack[self.stack.len() - 2].node_id;
        let id = self
            .tree
            .append_child(parent)
            .map_err(|_| self.error("could not grow tree"))?;
        self.curr().node_id = id;
        self.curr().evt_type = NodeType::NOTYPE;
        Ok(())
    }
    fn graft_map_key_flow(&mut self) -> Result<(), ParseError> {
        let old_id = self.curr().node_id;
        if self.tree.node(old_id).ty().is_container() {
            return Err(self.reject_container_key());
        }
        let old = self.tree.node(old_id);
        let key_type = old.ty().val_to_key();
        let key = *old.val();
        self.disable(NodeType::VALMASK_ | NodeType::VAL_STYLE | NodeType::VALNIL);
        self.tree.node_mut(old_id).val_mut().clear();
        self.begin_map_val_flow()?;
        let id = self.curr().node_id;
        self.tree.node_mut(id).ty_mut().set(key_type);
        *self.tree.node_mut(id).key_mut() = key;
        self.curr().evt_type.set(key_type);
        Ok(())
    }
    fn graft_map_key_block(&mut self) -> Result<(), ParseError> {
        Err(self.reject_container_key())
    }

    fn set_key_empty(&mut self) {
        self.set_key(None, NodeType::KEY | NodeType::KEY_PLAIN | NodeType::KEYNIL);
    }
    fn set_val_empty(&mut self) {
        self.set_val(None, NodeType::VAL | NodeType::VAL_PLAIN | NodeType::VALNIL);
    }
    fn set_key_scalar_plain(&mut self, s: Span) {
        self.set_key(Some(s), NodeType::KEY | NodeType::KEY_PLAIN);
    }
    fn set_val_scalar_plain(&mut self, s: Span) {
        self.set_val(Some(s), NodeType::VAL | NodeType::VAL_PLAIN);
    }
    fn set_key_scalar_dquoted(&mut self, s: Span) {
        self.set_key(Some(s), NodeType::KEY | NodeType::KEY_DQUO);
    }
    fn set_val_scalar_dquoted(&mut self, s: Span) {
        self.set_val(Some(s), NodeType::VAL | NodeType::VAL_DQUO);
    }
    fn set_key_scalar_squoted(&mut self, s: Span) {
        self.set_key(Some(s), NodeType::KEY | NodeType::KEY_SQUO);
    }
    fn set_val_scalar_squoted(&mut self, s: Span) {
        self.set_val(Some(s), NodeType::VAL | NodeType::VAL_SQUO);
    }
    fn set_key_scalar_literal(&mut self, s: Span) {
        self.set_key(Some(s), NodeType::KEY | NodeType::KEY_LITERAL);
    }
    fn set_val_scalar_literal(&mut self, s: Span) {
        self.set_val(Some(s), NodeType::VAL | NodeType::VAL_LITERAL);
    }
    fn set_key_scalar_folded(&mut self, s: Span) {
        self.set_key(Some(s), NodeType::KEY | NodeType::KEY_FOLDED);
    }
    fn set_val_scalar_folded(&mut self, s: Span) {
        self.set_val(Some(s), NodeType::VAL | NodeType::VAL_FOLDED);
    }
    fn mark_key_scalar_unfiltered(&mut self) {
        self.enable(NodeType::KEY_UNFILT);
    }
    fn mark_val_scalar_unfiltered(&mut self) {
        self.enable(NodeType::VAL_UNFILT);
    }

    fn set_key_anchor(&mut self, s: Span) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).key_mut().set_anchor(Some(s));
        self.enable(NodeType::KEYANCH);
    }
    fn set_val_anchor(&mut self, s: Span) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).val_mut().set_anchor(Some(s));
        self.enable(NodeType::VALANCH);
    }
    fn set_key_ref(&mut self, s: Span) {
        self.set_ref(s, true);
    }
    fn set_val_ref(&mut self, s: Span) {
        self.set_ref(s, false);
    }
    fn set_key_tag(&mut self, s: Span) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).key_mut().set_tag(Some(s));
        self.enable(NodeType::KEYTAG);
    }
    fn set_val_tag(&mut self, s: Span) {
        let id = self.curr().node_id;
        self.tree.node_mut(id).val_mut().set_tag(Some(s));
        self.enable(NodeType::VALTAG);
    }
    fn add_directive_yaml(&mut self, _version: Span) {}
    fn add_directive_tag(&mut self, handle: Span, prefix: Span) -> bool {
        self.tags.add_directive(handle, prefix)
    }
    fn resolve_tag(
        &mut self,
        tag: Span,
        src: &[u8],
        pos: crate::parse::state::Location,
    ) -> Result<Span, ParseError> {
        let (resolution, cache) = self.tags.resolve(tag, src, pos)?;
        let resolved = match resolution {
            TagResolution::Existing(span) => span,
            TagResolution::Source(span) => span,
            TagResolution::Owned(bytes) => {
                let span = self.tree.arena_alloc(bytes.len()).map_err(|_| ParseError {
                    pos,
                    msg: "could not grow arena",
                })?;
                let start = span.start() as usize;
                self.tree.arena_mut()[start..start + bytes.len()].copy_from_slice(&bytes);
                span
            }
        };
        if cache {
            self.tags.cache(tag, resolved);
        }
        Ok(resolved)
    }

    fn prepare_locations(&mut self, src: &[u8], enabled: bool) -> Result<(), ParseError> {
        if enabled {
            self.tree
                .prepare_locations(src)
                .map_err(|_| self.error("could not allocate location table"))
        } else {
            self.tree.clear_locations();
            Ok(())
        }
    }
}

#[allow(dead_code)]
const _: usize = NPOS;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::NodeId;
    use crate::parse::state::{Location, Sub};

    #[test]
    fn push_clones_state() {
        let mut stack = vec![State::default()];
        stack[0].flags = Flags::RMAP | Flags::RFLOW;
        stack[0].level = 2;
        stack[0].indref = 4;
        stack[0].pos = Location {
            offset: 7,
            line: 3,
            col: 5,
        };
        stack[0].line_contents.rem = Sub::new(7, 4);
        stack[0].line_contents.full = Sub::new(7, 5);
        stack[0].scalar_col = 3;
        stack[0].evt_id = 9;

        stack_push(&mut stack);

        let child = &stack[1];
        assert_eq!(child.flags, Flags::RMAP | Flags::RFLOW);
        assert_eq!(child.level, 3);
        assert_eq!(child.pos, stack[0].pos);
        assert_eq!(child.line_contents, stack[0].line_contents);
        assert_eq!(child.scalar_col, 3);
        assert_eq!(child.evt_id, 9);
        // Fields reset by reset_after_push.
        assert_eq!(child.node_id, NodeId::NONE);
        assert_eq!(child.indref, NPOS);
        assert!(!child.more_indented);
        assert!(!child.has_children);
    }

    #[test]
    fn graft_scalar_orders_map() {
        let mut handler = IntsHandler::new();
        handler.set_val_scalar_plain(Span::source(1, 1));
        handler.graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL);

        let evts = handler.evts();
        assert_eq!(evts.len(), 4);
        assert_eq!(evts[0], (Evt::VAL | Evt::BMAP | Evt::FLOW).0);
        assert_eq!(evts[1], (Evt::KEY | Evt::SCLR | Evt::PLAI).0);
        assert_eq!(evts[2], 1);
        assert_eq!(evts[3], 1);
    }

    #[test]
    fn graft_container_orders_map() {
        let mut handler = IntsHandler::new();
        handler.begin_seq_val_flow().unwrap();
        handler.end_seq_flow(false, NodeType::NOTYPE);
        handler.graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL);

        let evts = handler.evts();
        assert_eq!(evts.len(), 3);
        assert_eq!(evts[0], (Evt::VAL | Evt::BMAP | Evt::FLOW).0);
        assert_eq!(evts[1], (Evt::KEY | Evt::BSEQ | Evt::FLOW | Evt::FSL).0);
        assert_eq!(evts[2], Evt::ESEQ.0);
    }
}
