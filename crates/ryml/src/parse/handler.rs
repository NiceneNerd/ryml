//! Event sinks: what the parser drives to build a tree or record events.
//!
//! The engine calls sink methods for every parsing event: begin/end documents,
//! maps, sequences, scalars, anchors, tags. The sink owns the parser state
//! stack, the arena and destination-specific bookkeeping.

use crate::Origin;
#[cfg(feature = "alloc")]
use crate::Tree;
use crate::buf::{Buf, FixedBuf};
use crate::evt::{Evt, prevstep};
use crate::parse::engine::ParseError;
#[cfg(feature = "alloc")]
use crate::parse::engine::ParserOptions;
use crate::parse::state::{Flags, State};
use crate::{CapacityError, FixedTree, NodeId, NodeType, Span};
#[cfg(feature = "alloc")]
use alloc::vec;
#[cfg(feature = "alloc")]
use alloc::vec::Vec;

#[derive(Clone, Copy)]
struct TagDirective {
    handle: Span,
    prefix: Span,
    doc: u32,
}

impl Default for TagDirective {
    fn default() -> Self {
        TagDirective {
            handle: Span::source(0, 0),
            prefix: Span::source(0, 0),
            doc: 0,
        }
    }
}

/// Storage entry for a tag and its per-document resolution.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TagCacheEntry {
    tag: Span,
    resolved: Span,
    doc: u32,
}

impl Default for TagCacheEntry {
    fn default() -> Self {
        TagCacheEntry {
            tag: Span::source(0, 0),
            resolved: Span::source(0, 0),
            doc: 0,
        }
    }
}

/// Per-parse tag directives and resolved-tag cache (`TagDirectives` and
/// `TagCache` in C++). Directive storage is global and capped at four entries;
/// the document id on each entry provides the per-document lookup scope.
#[derive(Default)]
struct TagState<C> {
    directives: [TagDirective; 4],
    num_directives: usize,
    cache: C,
    curr_doc: u32,
}

#[derive(Clone, Copy)]
enum TagPrefix {
    Static(&'static [u8]),
    Source(Span),
}

#[derive(Clone, Copy)]
enum TagResolution {
    Existing(Span),
    Source(Span),
    Owned {
        prefix: TagPrefix,
        rest: Span,
        brackets: bool,
    },
}

impl TagResolution {
    fn owned_len(self, src: &[u8]) -> usize {
        let TagResolution::Owned {
            prefix,
            rest,
            brackets,
        } = self
        else {
            return 0;
        };
        let prefix = match prefix {
            TagPrefix::Static(bytes) => bytes,
            TagPrefix::Source(span) => span_bytes(span, src),
        };
        let rest = span_bytes(rest, src);
        let escaped = rest.iter().filter(|&&byte| byte == b'%').count();
        prefix.len() + rest.len() - 2 * escaped + if brackets { 2 } else { 0 }
    }

    fn write_owned(self, src: &[u8], out: &mut [u8]) {
        let TagResolution::Owned {
            prefix,
            rest,
            brackets,
        } = self
        else {
            return;
        };
        let prefix = match prefix {
            TagPrefix::Static(bytes) => bytes,
            TagPrefix::Source(span) => span_bytes(span, src),
        };
        let mut pos = 0;
        if brackets {
            out[pos] = b'<';
            pos += 1;
        }
        out[pos..pos + prefix.len()].copy_from_slice(prefix);
        pos += prefix.len();
        let rest = span_bytes(rest, src);
        let mut idx = 0;
        while idx < rest.len() {
            if rest[idx] == b'%' {
                let hi = hex_value(rest[idx + 1]);
                let lo = hex_value(rest[idx + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out[pos] = (hi << 4) | lo;
                }
                idx += 3;
            } else {
                out[pos] = rest[idx];
                idx += 1;
            }
            pos += 1;
        }
        if brackets {
            out[pos] = b'>';
        }
    }
}

impl<C: core::ops::Deref<Target = [TagCacheEntry]>> TagState<C> {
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
                    capacity: None,
                });
            }
            return Ok((TagResolution::Source(tag), true));
        }
        if bytes.starts_with(b"!<") {
            if !bytes.ends_with(b">") {
                return Err(ParseError {
                    pos,
                    msg: "malformed tag",
                    capacity: None,
                });
            }
            return Ok((
                TagResolution::Source(Span::new(tag.origin(), tag.start() + 1, tag.len() - 1)),
                true,
            ));
        }
        if bytes.starts_with(b"!!") {
            if let Some(long) = standard_tag_long(&bytes[2..]) {
                return Ok((
                    TagResolution::Owned {
                        prefix: TagPrefix::Static(long),
                        rest: Span::source(0, 0),
                        brackets: false,
                    },
                    true,
                ));
            }
        }

        let (handle_len, prefix) = if let Some(directive) = self.lookup(bytes, src) {
            (
                span_bytes(directive.handle, src).len(),
                TagPrefix::Source(directive.prefix),
            )
        } else if bytes.starts_with(b"!!") {
            (2, TagPrefix::Static(b"tag:yaml.org,2002:"))
        } else if is_custom_tag(bytes) {
            return Err(ParseError {
                pos,
                msg: "tag without matching directive",
                capacity: None,
            });
        } else {
            (1, TagPrefix::Static(b"!"))
        };
        let rest = &bytes[handle_len..];
        let mut pos_in_tag = 0;
        while pos_in_tag < rest.len() {
            let c = rest[pos_in_tag];
            if !is_valid_tag_char(c) {
                return Err(ParseError {
                    pos,
                    msg: "invalid tag",
                    capacity: None,
                });
            }
            if c == b'%' {
                if pos_in_tag + 3 > rest.len() {
                    return Err(ParseError {
                        pos,
                        msg: "invalid tag",
                        capacity: None,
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
                            capacity: None,
                        });
                    }
                };
                if value > 127 {
                    return Err(ParseError {
                        pos,
                        msg: "invalid tag",
                        capacity: None,
                    });
                }
                pos_in_tag += 3;
            } else {
                pos_in_tag += 1;
            }
        }
        let rest = Span::new(
            tag.origin(),
            tag.start() + handle_len as u32,
            tag.len() - handle_len as u32,
        );
        Ok((
            TagResolution::Owned {
                prefix,
                rest,
                brackets: true,
            },
            true,
        ))
    }

    fn cache(&mut self, tag: Span, resolved: Span) -> Result<(), CapacityError>
    where
        C: Buf<TagCacheEntry>,
    {
        self.cache
            .push(TagCacheEntry {
                tag,
                resolved,
                doc: self.curr_doc,
            })
            .map_err(|err| err.for_resource(crate::Resource::TagCache))
    }
}

fn span_bytes(span: Span, src: &[u8]) -> &[u8] {
    // Parser-created source spans are validated by the scanners and u32 source
    // size check. Keeping resolution centralized preserves that invariant.
    &src[span.start() as usize..span.start() as usize + span.len() as usize]
}

fn is_custom_tag(tag: &[u8]) -> bool {
    tag.len() > 2
        && tag[0] == b'!'
        && tag[1] != b'<'
        && tag[1..]
            .iter()
            .position(|&c| c == b'!')
            .is_some_and(|p| p > 0)
}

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

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Parser-state storage used by growable and fixed-capacity sinks.
pub trait StateStack: core::ops::Deref<Target = [State]> + core::ops::DerefMut {
    /// Push a parser state, or report that the stack is full.
    fn push(&mut self, state: State) -> Result<(), CapacityError>;
    /// Pop and return the top parser state, if any.
    fn pop(&mut self) -> Option<State>;
    /// Remove all parser states.
    fn clear(&mut self);
}

impl<B: Buf<State>> StateStack for B {
    fn push(&mut self, state: State) -> Result<(), CapacityError> {
        Buf::push(self, state).map_err(|err| err.for_resource(crate::Resource::ParserStack))
    }

    fn pop(&mut self) -> Option<State> {
        Buf::pop(self)
    }

    fn clear(&mut self) {
        Buf::clear(self);
    }
}

/// The event surface the parser drives (port of the `EventHandlerTree` /
/// `EventHandlerInts` method set that the engine calls).
pub trait EventSink {
    /// Storage for the parser state stack.
    type Stack: StateStack;

    /// The parser state stack.
    fn stack(&self) -> &[State];
    /// The parser state stack, mutable.
    fn stack_mut(&mut self) -> &mut Self::Stack;

    /// Bump-allocate `len` bytes in the arena, returning an `Origin::Arena`
    /// span. Fixed sinks report [`CapacityError`] when the arena is full.
    fn alloc_arena(&mut self, len: usize) -> Result<Span, CapacityError>;
    /// The used portion of the arena.
    fn arena(&self) -> &[u8];
    /// The arena, mutable (the engine writes filtered scalars here).
    fn arena_mut(&mut self) -> &mut [u8];

    /// Push a state level.
    fn push_state(&mut self) -> Result<(), ParseError>;
    /// Pop a state level.
    fn pop_state(&mut self);

    /// Called before parsing by `Parser::parse()` and `Parser::parse_json()`.
    fn start_parse(&mut self);
    /// Called only when parsing succeeds.
    fn finish_parse(&mut self);
    /// Called exactly once on every error after parsing has started.
    fn cancel_parse(&mut self);

    /// Begin a stream.
    fn begin_stream(&mut self);
    /// End the current stream.
    fn end_stream(&mut self);
    /// Begin an implicit document.
    fn begin_doc(&mut self) -> Result<(), ParseError>;
    /// End an implicit document.
    fn end_doc(&mut self);
    /// Begin an explicitly delimited document.
    fn begin_doc_expl(&mut self) -> Result<(), ParseError>;
    /// End an explicitly delimited document.
    fn end_doc_expl(&mut self);

    /// Begin a flow-style map in key position.
    fn begin_map_key_flow(&mut self) -> Result<(), ParseError>;
    /// Begin a block-style map in key position.
    fn begin_map_key_block(&mut self) -> Result<(), ParseError>;
    /// Begin a flow-style map in value position.
    fn begin_map_val_flow(&mut self) -> Result<(), ParseError>;
    /// Begin a block-style map in value position.
    fn begin_map_val_block(&mut self) -> Result<(), ParseError>;
    /// End a block-style map.
    fn end_map_block(&mut self);
    /// End a flow-style map and apply its single- or multi-line style.
    fn end_map_flow(&mut self, multiline: bool, multiline_style: NodeType);

    /// Begin a flow-style sequence in key position.
    fn begin_seq_key_flow(&mut self) -> Result<(), ParseError>;
    /// Begin a block-style sequence in key position.
    fn begin_seq_key_block(&mut self) -> Result<(), ParseError>;
    /// Begin a flow-style sequence in value position.
    fn begin_seq_val_flow(&mut self) -> Result<(), ParseError>;
    /// Begin a block-style sequence in value position.
    fn begin_seq_val_block(&mut self) -> Result<(), ParseError>;
    /// End a block-style sequence.
    fn end_seq_block(&mut self);
    /// End a flow-style sequence and apply its single- or multi-line style.
    fn end_seq_flow(&mut self, multiline: bool, multiline_style: NodeType);

    /// Advance to the next sibling in the current container.
    fn add_sibling(&mut self) -> Result<(), ParseError>;
    /// Turn the preceding value into the key of a new flow-style map.
    fn graft_map_key_flow(&mut self) -> Result<(), ParseError>;
    /// Turn the preceding value into the key of a new block-style map.
    fn graft_map_key_block(&mut self) -> Result<(), ParseError>;

    /// Set an empty plain scalar as the current key.
    fn set_key_empty(&mut self);
    /// Set an empty plain scalar as the current value.
    fn set_val_empty(&mut self);
    /// Set a plain scalar as the current key.
    fn set_key_scalar_plain(&mut self, s: Span);
    /// Set a plain scalar as the current value.
    fn set_val_scalar_plain(&mut self, s: Span);
    /// Set a double-quoted scalar as the current key.
    fn set_key_scalar_dquoted(&mut self, s: Span);
    /// Set a double-quoted scalar as the current value.
    fn set_val_scalar_dquoted(&mut self, s: Span);
    /// Set a single-quoted scalar as the current key.
    fn set_key_scalar_squoted(&mut self, s: Span);
    /// Set a single-quoted scalar as the current value.
    fn set_val_scalar_squoted(&mut self, s: Span);
    /// Set a literal block scalar as the current key.
    fn set_key_scalar_literal(&mut self, s: Span);
    /// Set a literal block scalar as the current value.
    fn set_val_scalar_literal(&mut self, s: Span);
    /// Set a folded block scalar as the current key.
    fn set_key_scalar_folded(&mut self, s: Span);
    /// Set a folded block scalar as the current value.
    fn set_val_scalar_folded(&mut self, s: Span);
    /// Mark the current key scalar as unfiltered.
    fn mark_key_scalar_unfiltered(&mut self);
    /// Mark the current value scalar as unfiltered.
    fn mark_val_scalar_unfiltered(&mut self);

    /// Set the anchor on the current key.
    fn set_key_anchor(&mut self, s: Span);
    /// Set the anchor on the current value.
    fn set_val_anchor(&mut self, s: Span);
    /// Set an alias as the current key.
    fn set_key_ref(&mut self, s: Span);
    /// Set an alias as the current value.
    fn set_val_ref(&mut self, s: Span);
    /// Set the tag on the current key.
    fn set_key_tag(&mut self, s: Span);
    /// Set the tag on the current value.
    fn set_val_tag(&mut self, s: Span);
    /// Record a `%YAML` directive.
    fn add_directive_yaml(&mut self, version: Span);
    /// Add a `%TAG` directive. Returns `false` when the directive table is
    /// full (`RYML_MAX_TAG_DIRECTIVES`), which is a parse error.
    fn add_directive_tag(&mut self, handle: Span, prefix: Span) -> bool;
    /// Resolve `tag` against the current document's directives, caching the
    /// result (`ParseEngine::_resolve_tag`). The error position is the
    /// parser's position after scanning the tag.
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
fn stack_reset_root<S: StateStack>(stack: &mut S) -> Result<(), CapacityError> {
    stack.clear();
    stack.push(State::default())
}

/// `_stack_push` (with the handler's `_push` extension applied by callers).
///
/// C++ uses `push_top()`, which copies the current top state before resetting
/// the fields that must not be inherited.
fn stack_push<S: StateStack>(stack: &mut S) -> Result<(), CapacityError> {
    let top = stack.len() - 1;
    let mut pushed = stack[top];
    pushed.reset_after_push();
    stack.push(pushed)
}

/// `_stack_pop`.
fn stack_pop<S: StateStack>(stack: &mut S) {
    // C++ asserts parent non-null and size > 1.
    let top = stack.len() - 1;
    let parent = top - 1;
    let popped = stack[top];
    stack[parent].reset_before_pop(&popped);
    stack.pop();
}

/// Contents of an integer-event recording: the flat event array, the
/// (possibly in-place modified) source and the used arena bytes.
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDump {
    /// Flat integer-event encoding, including string offset and length slots.
    pub evts: Vec<i32>,
    /// Source bytes, including any in-place scalar filtering.
    pub src: Vec<u8>,
    /// Arena bytes referenced by arena-origin spans.
    pub arena: Vec<u8>,
}

/// Backing storage for integer events.
#[doc(hidden)]
pub trait EventStore: core::ops::Deref<Target = [i32]> + core::ops::DerefMut {
    /// Return the number of physically available event slots.
    fn capacity(&self) -> usize;
    /// Ensure physical storage for at least `len` event slots when growable.
    fn ensure(&mut self, len: usize);
}

#[cfg(feature = "alloc")]
impl EventStore for Vec<i32> {
    fn capacity(&self) -> usize {
        self.len()
    }

    fn ensure(&mut self, len: usize) {
        if self.len() < len {
            self.resize(len, 0);
        }
    }
}

impl EventStore for &mut [i32] {
    fn capacity(&self) -> usize {
        self.len()
    }

    fn ensure(&mut self, _len: usize) {}
}

/// Backing storage for arena bytes.
#[doc(hidden)]
pub trait ArenaStore: core::ops::Deref<Target = [u8]> + core::ops::DerefMut {
    /// Return the number of physically available arena bytes.
    fn capacity(&self) -> usize;
    /// Ensure physical storage for at least `len` arena bytes when growable.
    fn ensure(&mut self, len: usize);
}

#[cfg(feature = "alloc")]
impl ArenaStore for Vec<u8> {
    fn capacity(&self) -> usize {
        self.len()
    }

    fn ensure(&mut self, len: usize) {
        if self.len() < len {
            let next = core::cmp::max(len, 2 * self.len());
            self.resize(core::cmp::max(next, 256), 0);
        }
    }
}

impl ArenaStore for &mut [u8] {
    fn capacity(&self) -> usize {
        self.len()
    }

    fn ensure(&mut self, _len: usize) {}
}

/// Shared resizing and fixed integer-event handler. Logical event and arena
/// lengths are independent of physical capacity, matching C++ no-resize sizing
/// passes. An undersized successful parse is useful only for its required sizes.
pub struct IntsSink<E, A, S, C> {
    stack: S,
    evts: E,
    arena: A,
    evt_len: usize,
    arena_pos: usize,
    evt_prev: i32,
    tags: TagState<C>,
}

/// Growable integer-event recorder.
#[cfg(feature = "alloc")]
pub type IntsHandler = IntsSink<Vec<i32>, Vec<u8>, Vec<State>, Vec<TagCacheEntry>>;

/// Allocation-free integer-event recorder over caller-provided buffers.
pub type FixedIntsHandler<'e, 'a, 's> =
    IntsSink<&'e mut [i32], &'a mut [u8], FixedBuf<'s, State>, FixedBuf<'s, TagCacheEntry>>;

#[cfg(feature = "alloc")]
impl Default for IntsHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl IntsHandler {
    /// Create an empty growable integer-event recorder.
    pub fn new() -> Self {
        let mut stack = vec![State::default()];
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = NodeType::NOTYPE;
        stack[0].evt_id = 0;
        IntsHandler {
            stack,
            evts: vec![0],
            arena: Vec::new(),
            evt_len: 0,
            arena_pos: 0,
            evt_prev: 0,
            tags: TagState::default(),
        }
    }

    /// Finish the parse and take the recording.
    pub fn into_dump(self, src: Vec<u8>) -> EventDump {
        EventDump {
            evts: self.evts[..self.evt_len].to_vec(),
            src,
            arena: self.arena[..self.arena_pos].to_vec(),
        }
    }
}

impl<'e, 'a, 's> FixedIntsHandler<'e, 'a, 's> {
    /// Borrow event, arena, parser-state and resolved-tag storage. Only parser
    /// stack and tag-cache exhaustion are immediate errors; event and arena
    /// requirements continue accumulating after their buffers fill.
    pub fn new(
        evts: &'e mut [i32],
        arena: &'a mut [u8],
        states: &'s mut [State],
        tags: &'s mut [TagCacheEntry],
    ) -> Result<Self, CapacityError> {
        let mut stack = FixedBuf::new(states);
        stack_reset_root(&mut stack)?;
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = NodeType::NOTYPE;
        stack[0].evt_id = 0;
        Ok(IntsSink {
            stack,
            evts,
            arena,
            evt_len: 0,
            arena_pos: 0,
            evt_prev: 0,
            tags: TagState {
                directives: [TagDirective::default(); 4],
                num_directives: 0,
                cache: FixedBuf::new(tags),
                curr_doc: 0,
            },
        })
    }
}

impl<E: EventStore, A: ArenaStore, S: StateStack, C> IntsSink<E, A, S, C> {
    /// Physically recorded event prefix. It is a complete recording only when
    /// [`fits_buffers`](Self::fits_buffers) is true.
    pub fn evts(&self) -> &[i32] {
        &self.evts[..core::cmp::min(self.evt_len, self.evts.capacity())]
    }

    /// Physically recorded arena prefix, clamped to the supplied capacity.
    pub fn arena(&self) -> &[u8] {
        &self.arena[..core::cmp::min(self.arena_pos, self.arena.capacity())]
    }

    /// Number of event slots required by the parse, excluding scratch.
    pub fn required_size_events(&self) -> usize {
        self.evt_len
    }

    /// Number of arena bytes required by the parse.
    pub fn required_size_arena(&self) -> usize {
        self.arena_pos
    }

    /// Whether both physical buffers hold the complete recording.
    pub fn fits_buffers(&self) -> bool {
        self.evt_len <= self.evts.capacity() && self.arena_pos <= self.arena.capacity()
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

    /// Allocate a logical arena span. Fixed storage may return an unbacked
    /// span during a sizing pass; all writes are guarded by physical ranges.
    fn alloc_arena_impl(&mut self, len: usize) -> Span {
        let end = self.arena_pos.saturating_add(len);
        self.arena.ensure(end);
        let span = Span::arena(self.arena_pos as u32, len as u32);
        self.arena_pos = end;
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
        let len = self.evt_len;
        self.evts.ensure(len.saturating_add(1));
        if let Some(slot) = self.evts.get_mut(len) {
            *slot |= flags.0;
        }
        self.curr().evt_id = len as i32;
        self.evt_prev = len as i32;
        self.evt_len = len.saturating_add(1);
        self.evts.ensure(self.evt_len.saturating_add(1));
        if let Some(slot) = self.evts.get_mut(self.evt_len) {
            *slot = 0;
        }
    }

    /// `_send_str_`: OR flags into the scratch slot, append the string's
    /// offset/length slots and a `PEX2` scratch marker, then advance by 3.
    fn send_str(&mut self, s: Span, flags: Evt) {
        let len = self.evt_len;
        self.evts.ensure(len.saturating_add(4));
        if len
            .checked_add(3)
            .is_some_and(|end| end < self.evts.capacity())
        {
            let mut bits = flags;
            if s.origin() == Origin::Arena {
                bits = Evt(bits.0 | Evt::AREN.0);
            }
            self.evts[len] |= bits.0;
            self.evts[len + 1] = s.start() as i32;
            self.evts[len + 2] = s.len() as i32;
            self.evts[len + 3] = Evt::PEX2.0;
        }
        self.curr().evt_id = len as i32;
        self.evt_prev = len as i32;
        self.evt_len = len.saturating_add(3);
    }

    /// `_mark_scalar_unfiltered`: OR `UNFL` into the scratch slot, so it
    /// lands on the next event (the scalar the engine sends right after).
    fn mark_unfiltered(&mut self) {
        self.evts.ensure(self.evt_len.saturating_add(1));
        if let Some(slot) = self.evts.get_mut(self.evt_len) {
            *slot |= Evt::UNFL.0;
        }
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
    fn graft_as_map_key(&mut self, sty: Evt, stack_bits: NodeType) -> Result<(), ParseError> {
        // A fixed sizing pass skips the complete mutation unless every shifted
        // event and the trailing scratch slot are physically present.
        self.evts.ensure(self.evt_len.saturating_add(2));
        let mut pos = self.evt_prev;
        if self.evt_len.saturating_add(1) < self.evts.capacity() {
            if Evt(self.evts[pos as usize]).has_any(Evt::WSTR) {
                pos = self.graft_scalar(sty);
            } else {
                pos = self.graft_container(sty);
            }
        }
        self.curr().evt_id = self.evt_len as i32 - 2;
        self.evt_prev += 1;
        self.evt_len = self.evt_len.saturating_add(1);
        self.enable(stack_bits);
        self.push_state_impl()?;
        let parent = self.stack.len() - 2;
        self.stack[parent].evt_id = pos;
        Ok(())
    }

    fn push_state_impl(&mut self) -> Result<(), ParseError> {
        let pos = self.stack[self.stack.len() - 1].pos;
        stack_push(&mut self.stack).map_err(|err| ParseError {
            pos,
            msg: "could not grow parser stack",
            capacity: Some(err),
        })?;
        self.curr().evt_type = NodeType::NOTYPE;
        Ok(())
    }

    /// `graft_as_map_key_sclr_`: insert the BMAP event before the previous
    /// scalar event, and turn the scalar into its key.
    fn graft_scalar(&mut self, sty: Evt) -> i32 {
        let pos = self.extend_left_to_annotations(self.evt_prev);
        let mut i = pos;
        while i <= self.evt_prev {
            self.evts[i as usize] |= Evt::KEY.0;
            self.evts[i as usize] &= !Evt::VAL.0;
            i = self.next(i);
        }
        let num_move = self.evt_len as i32 + 1 - pos;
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
        let num_move = self.evt_len as i32 + 1 - pos;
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

impl<E: EventStore, A: ArenaStore, S: StateStack, C: Buf<TagCacheEntry>> EventSink
    for IntsSink<E, A, S, C>
{
    type Stack = S;

    fn stack(&self) -> &[State] {
        &self.stack
    }
    fn stack_mut(&mut self) -> &mut S {
        &mut self.stack
    }
    fn alloc_arena(&mut self, len: usize) -> Result<Span, CapacityError> {
        Ok(self.alloc_arena_impl(len))
    }
    fn arena(&self) -> &[u8] {
        IntsSink::arena(self)
    }
    fn arena_mut(&mut self) -> &mut [u8] {
        let pos = core::cmp::min(self.arena_pos, self.arena.capacity());
        &mut self.arena[..pos]
    }
    fn push_state(&mut self) -> Result<(), ParseError> {
        self.push_state_impl()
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
            self.push_state_impl()?;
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
        self.push_state_impl()?;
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
        self.push_state_impl()
    }
    fn begin_map_key_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BMAP);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::MAP | NodeType::BLOCK);
        self.push_state_impl()
    }
    fn begin_map_val_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BMAP | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::MAP | NodeType::FLOW_SL);
        self.push_state_impl()
    }
    fn begin_map_val_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BMAP);
        self.mark_parent_with_children();
        self.enable(NodeType::MAP | NodeType::BLOCK);
        self.push_state_impl()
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
        if let Some(open) = self.evts.get_mut(evt_id) {
            *open |= bits.0;
        }
        self.send_flag_only(Evt::EMAP);
    }

    fn begin_seq_key_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BSEQ | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::SEQ | NodeType::FLOW_SL);
        self.push_state_impl()
    }
    fn begin_seq_key_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::KEY | Evt::BSEQ);
        self.mark_parent_with_children();
        self.enable(NodeType::KEY | NodeType::SEQ | NodeType::BLOCK);
        self.push_state_impl()
    }
    fn begin_seq_val_flow(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BSEQ | Evt::FLOW);
        self.mark_parent_with_children();
        self.enable(NodeType::SEQ | NodeType::FLOW_SL);
        self.push_state_impl()
    }
    fn begin_seq_val_block(&mut self) -> Result<(), ParseError> {
        self.send_flag_only(Evt::VAL | Evt::BSEQ);
        self.mark_parent_with_children();
        self.enable(NodeType::SEQ | NodeType::BLOCK);
        self.push_state_impl()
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
        if let Some(open) = self.evts.get_mut(evt_id) {
            *open |= bits.0;
        }
        self.send_flag_only(Evt::ESEQ);
    }

    fn add_sibling(&mut self) -> Result<(), ParseError> {
        self.curr().evt_type = NodeType::NOTYPE;
        Ok(())
    }
    fn graft_map_key_flow(&mut self) -> Result<(), ParseError> {
        self.graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL)
    }
    fn graft_map_key_block(&mut self) -> Result<(), ParseError> {
        self.graft_as_map_key(Evt(0), NodeType::MAP | NodeType::BLOCK)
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
            resolution @ TagResolution::Owned { .. } => {
                let len = resolution.owned_len(src);
                let span = self.alloc_arena_impl(len);
                let start = span.start() as usize;
                if let Some(out) = self.arena.get_mut(start..start.saturating_add(len)) {
                    resolution.write_owned(src, out);
                }
                span
            }
        };
        if cache {
            self.tags.cache(tag, resolved).map_err(|err| ParseError {
                pos,
                msg: "could not grow tag cache",
                capacity: Some(err),
            })?;
        }
        Ok(resolved)
    }
}

// ---------------------------------------------------------------------------
// Tree handler
// ---------------------------------------------------------------------------

/// Tree operations required by the parser's tree sink.
#[doc(hidden)]
pub trait HandlerTree {
    /// Return the number of allocated nodes.
    fn size(&self) -> u32;
    /// Borrow a node by id.
    fn node(&self, id: NodeId) -> &crate::Node;
    /// Mutably borrow a node by id.
    fn node_mut(&mut self, id: NodeId) -> &mut crate::Node;
    /// Append and return a child of `parent`.
    fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError>;
    /// Release a node and its descendants.
    fn release(&mut self, id: NodeId);
    /// Convert the root to a stream and return its id.
    fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError>;
    /// Add a tag directive to `doc`, returning whether storage was available.
    fn add_directive(&mut self, handle: Span, prefix: Span, doc: NodeId) -> bool;
    /// Borrow the used arena bytes.
    fn arena(&self) -> &[u8];
    /// Mutably borrow the used arena bytes.
    fn arena_mut(&mut self) -> &mut [u8];
    /// Allocate `len` bytes in the tree arena.
    fn arena_alloc(&mut self, len: usize) -> Result<Span, CapacityError>;
    /// Snapshot source newline offsets for location lookup.
    fn prepare_locations(&mut self, src: &[u8]) -> Result<(), CapacityError>;
    /// Clear the source location snapshot.
    fn clear_locations(&mut self);
}

#[cfg(feature = "alloc")]
impl HandlerTree for Tree {
    fn size(&self) -> u32 {
        Tree::size(self)
    }
    fn node(&self, id: NodeId) -> &crate::Node {
        Tree::node(self, id)
    }
    fn node_mut(&mut self, id: NodeId) -> &mut crate::Node {
        Tree::node_mut(self, id)
    }
    fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        Tree::append_child(self, parent)
    }
    fn release(&mut self, id: NodeId) {
        Tree::release(self, id);
    }
    fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        Tree::set_root_as_stream(self)
    }
    fn add_directive(&mut self, handle: Span, prefix: Span, doc: NodeId) -> bool {
        Tree::add_directive(self, handle, prefix, doc)
    }
    fn arena(&self) -> &[u8] {
        Tree::arena(self)
    }
    fn arena_mut(&mut self) -> &mut [u8] {
        Tree::arena_mut(self)
    }
    fn arena_alloc(&mut self, len: usize) -> Result<Span, CapacityError> {
        Tree::arena_alloc(self, len)
    }
    fn prepare_locations(&mut self, src: &[u8]) -> Result<(), CapacityError> {
        Tree::prepare_locations(self, src)
    }
    fn clear_locations(&mut self) {
        Tree::clear_locations(self);
    }
}

impl HandlerTree for FixedTree<'_> {
    fn size(&self) -> u32 {
        FixedTree::size(self)
    }
    fn node(&self, id: NodeId) -> &crate::Node {
        FixedTree::node(self, id)
    }
    fn node_mut(&mut self, id: NodeId) -> &mut crate::Node {
        FixedTree::node_mut(self, id)
    }
    fn append_child(&mut self, parent: NodeId) -> Result<NodeId, CapacityError> {
        FixedTree::append_child(self, parent)
    }
    fn release(&mut self, id: NodeId) {
        FixedTree::release(self, id);
    }
    fn set_root_as_stream(&mut self) -> Result<NodeId, CapacityError> {
        FixedTree::set_root_as_stream(self)
    }
    fn add_directive(&mut self, handle: Span, prefix: Span, doc: NodeId) -> bool {
        FixedTree::add_directive(self, handle, prefix, doc)
    }
    fn arena(&self) -> &[u8] {
        FixedTree::arena(self)
    }
    fn arena_mut(&mut self) -> &mut [u8] {
        FixedTree::arena_mut(self)
    }
    fn arena_alloc(&mut self, len: usize) -> Result<Span, CapacityError> {
        FixedTree::arena_alloc(self, len)
    }
    fn prepare_locations(&mut self, src: &[u8]) -> Result<(), CapacityError> {
        FixedTree::prepare_locations(self, src)
    }
    fn clear_locations(&mut self) {
        FixedTree::clear_locations(self);
    }
}

/// Shared tree event sink. The public growable and fixed forms differ only in
/// their tree, parser-stack and tag-cache storage.
pub struct TreeSink<T, S, C> {
    tree: T,
    stack: S,
    tags: TagState<C>,
    curr_doc: NodeId,
}

/// An owning, growable event sink which builds a root [`Tree`].
#[cfg(feature = "alloc")]
pub type TreeHandler = TreeSink<Tree, Vec<State>, Vec<TagCacheEntry>>;

#[cfg(feature = "alloc")]
impl TreeHandler {
    /// Create a handler with the tree's default initial node capacity.
    pub fn new() -> Result<Self, CapacityError> {
        TreeHandler::from_tree(Tree::new()?)
    }

    /// Reuse an existing tree, clearing its nodes and arena while retaining
    /// their allocations. The owned source is retained for the next parse.
    pub fn from_tree(mut tree: Tree) -> Result<Self, CapacityError> {
        tree.clear()?;
        tree.clear_arena();
        tree.clear_locations();
        let mut stack = Vec::new();
        stack_reset_root(&mut stack)?;
        stack[0].node_id = NodeId::ROOT;
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = tree.node(NodeId::ROOT).ty();
        Ok(TreeSink {
            tree,
            stack,
            tags: TagState::default(),
            curr_doc: NodeId::ROOT,
        })
    }

    pub(crate) fn take_source(&mut self) -> Option<Vec<u8>> {
        self.tree.take_source()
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
}

impl<T, S, C> TreeSink<T, S, C> {
    /// Take the completed tree.
    pub fn into_tree(self) -> T {
        self.tree
    }
}

impl<'a, 'b> TreeSink<FixedTree<'a>, FixedBuf<'b, State>, FixedBuf<'b, TagCacheEntry>> {
    pub(crate) fn from_fixed(
        mut tree: FixedTree<'a>,
        states: &'b mut [State],
        cache: &'b mut [TagCacheEntry],
    ) -> Result<Self, CapacityError> {
        tree.clear()?;
        tree.clear_arena();
        tree.clear_locations();
        let mut stack = FixedBuf::new(states);
        stack_reset_root(&mut stack)?;
        stack[0].node_id = NodeId::ROOT;
        stack[0].flags = Flags::RUNK | Flags::RTOP;
        stack[0].evt_type = tree.node(NodeId::ROOT).ty();
        Ok(TreeSink {
            tree,
            stack,
            tags: TagState {
                directives: [TagDirective::default(); 4],
                num_directives: 0,
                cache: FixedBuf::new(cache),
                curr_doc: 0,
            },
            curr_doc: NodeId::ROOT,
        })
    }
}

impl<T: HandlerTree, S: StateStack, C> TreeSink<T, S, C> {
    #[inline(always)]
    fn curr(&mut self) -> &mut State {
        let top = self.stack.len() - 1;
        &mut self.stack[top]
    }

    fn error(&self, msg: &'static str) -> ParseError {
        ParseError {
            pos: self.stack[self.stack.len() - 1].pos,
            msg,
            capacity: None,
        }
    }

    fn at_capacity(&self, err: CapacityError) -> ParseError {
        ParseError {
            pos: self.stack[self.stack.len() - 1].pos,
            msg: "could not grow tree",
            capacity: Some(err),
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
        let pos = self.stack[self.stack.len() - 1].pos;
        stack_push(&mut self.stack).map_err(|err| ParseError {
            pos,
            msg: "could not grow parser stack",
            capacity: Some(err),
        })?;
        let parent = self.stack[self.stack.len() - 2].node_id;
        match self.tree.append_child(parent) {
            Ok(id) => {
                let curr = self.curr();
                curr.node_id = id;
                curr.evt_type = NodeType::NOTYPE;
                Ok(())
            }
            Err(err) => {
                self.stack.pop();
                Err(self.at_capacity(err))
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
            .map_err(|err| self.at_capacity(err))?;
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

impl<T: HandlerTree, S: StateStack, C: Buf<TagCacheEntry>> EventSink for TreeSink<T, S, C> {
    type Stack = S;

    fn stack(&self) -> &[State] {
        &self.stack
    }
    fn stack_mut(&mut self) -> &mut S {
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
        self.curr_doc = self.curr().node_id;
        Ok(())
    }
    fn end_doc(&mut self) {
        self.curr_doc = NodeId::new(self.tree.size());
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
        self.curr_doc = self.curr().node_id;
        Ok(())
    }
    fn end_doc_expl(&mut self) {
        self.curr_doc = NodeId::new(self.tree.size());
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
            .map_err(|err| self.at_capacity(err))?;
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
        if !self.tags.add_directive(handle, prefix) {
            return false;
        }
        let added = self.tree.add_directive(handle, prefix, self.curr_doc);
        debug_assert!(added, "both directive tables have the same capacity");
        added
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
            resolution @ TagResolution::Owned { .. } => {
                let len = resolution.owned_len(src);
                let span = self.tree.arena_alloc(len).map_err(|err| ParseError {
                    pos,
                    msg: "could not grow arena",
                    capacity: Some(err),
                })?;
                let start = span.start() as usize;
                resolution.write_owned(src, &mut self.tree.arena_mut()[start..start + len]);
                span
            }
        };
        if cache {
            self.tags.cache(tag, resolved).map_err(|err| ParseError {
                pos,
                msg: "could not grow tag cache",
                capacity: Some(err),
            })?;
        }
        Ok(resolved)
    }

    fn prepare_locations(&mut self, src: &[u8], enabled: bool) -> Result<(), ParseError> {
        if enabled {
            self.tree
                .prepare_locations(src)
                .map_err(|err| self.at_capacity(err))
        } else {
            self.tree.clear_locations();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::NodeId;
    use crate::parse::state::{Location, NPOS, Sub};

    #[test]
    fn push_clones_state() {
        let mut states = [State::default(); 2];
        let mut stack = FixedBuf::new(&mut states);
        Buf::push(&mut stack, State::default()).unwrap();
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

        stack_push(&mut stack).unwrap();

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

    #[cfg(feature = "alloc")]
    #[test]
    fn graft_scalar_orders_map() {
        let mut handler = IntsHandler::new();
        handler.set_val_scalar_plain(Span::source(1, 1));
        handler
            .graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL)
            .unwrap();

        let evts = handler.evts();
        assert_eq!(evts.len(), 4);
        assert_eq!(evts[0], (Evt::VAL | Evt::BMAP | Evt::FLOW).0);
        assert_eq!(evts[1], (Evt::KEY | Evt::SCLR | Evt::PLAI).0);
        assert_eq!(evts[2], 1);
        assert_eq!(evts[3], 1);
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn graft_container_orders_map() {
        let mut handler = IntsHandler::new();
        handler.begin_seq_val_flow().unwrap();
        handler.end_seq_flow(false, NodeType::NOTYPE);
        handler
            .graft_as_map_key(Evt::FLOW, NodeType::MAP | NodeType::FLOW_SL)
            .unwrap();

        let evts = handler.evts();
        assert_eq!(evts.len(), 3);
        assert_eq!(evts[0], (Evt::VAL | Evt::BMAP | Evt::FLOW).0);
        assert_eq!(evts[1], (Evt::KEY | Evt::BSEQ | Evt::FLOW | Evt::FSL).0);
        assert_eq!(evts[2], Evt::ESEQ.0);
    }
}
