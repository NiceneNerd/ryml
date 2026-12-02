//! The parse engine: line-by-line scanning of YAML and JSON source.
//!
//! Drives an [`EventSink`] to produce integer events or a tree. Covers stream and document handling, flow and block
//! containers, every scalar style and filter, anchors, aliases, tags,
//! directives and the dedicated JSON engine.
#![allow(
    clippy::collapsible_if,
    clippy::collapsible_match,
    clippy::if_same_then_else
)]

use crate::filter::{self, Chomp, FilterError};
use crate::parse::handler::EventSink;
use crate::parse::state::{Flags, LineContents, Location, NPOS, State, Sub};
use crate::{CapacityError, NodeType, Origin, Span};

/// A parse error with the document-relative position where it was raised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Where the error was detected in the YAML source.
    pub pos: Location,
    /// Short description.
    pub msg: &'static str,
    /// The exhausted fixed or fallible growable resource, when this is a
    /// capacity failure rather than a syntax error.
    pub capacity: Option<CapacityError>,
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} at line {} col {} (offset {})",
            self.msg, self.pos.line, self.pos.col, self.pos.offset
        )
    }
}

impl core::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        self.capacity
            .as_ref()
            .map(|err| err as &(dyn core::error::Error + 'static))
    }
}

/// Parser options (port of `parse_options.hpp`). Defaults match C++:
/// scalar filtering on, flow-multiline detection on, capacity estimation on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParserOptions {
    bits: u32,
    flow_ml_style: NodeType,
    estimate_capacity_min_size: usize,
}

#[allow(non_upper_case_globals)]
impl ParserOptions {
    const DETECT_FLOW_ML: u32 = 1 << 0;
    const RESOLVE_TAGS: u32 = 1 << 1;
    const RESOLVE_TAGS_ALL: u32 = 1 << 2;
    const SCALAR_FILTERING: u32 = 1 << 3;
    const LOCATIONS: u32 = 1 << 4;
    const ESTIMATE_CAPACITY: u32 = 1 << 5;
    const DEFAULTS: u32 = Self::SCALAR_FILTERING | Self::DETECT_FLOW_ML | Self::ESTIMATE_CAPACITY;

    /// Default parser options.
    pub const fn new() -> Self {
        ParserOptions {
            bits: Self::DEFAULTS,
            flow_ml_style: NodeType::FLOW_ML1,
            estimate_capacity_min_size: 131072,
        }
    }

    const fn set_flag(mut self, enabled: bool, f: u32) -> Self {
        if enabled {
            self.bits |= f;
        } else {
            self.bits &= !f;
        }
        self
    }

    /// Enable or disable flow-multiline style detection.
    pub const fn detect_flow_ml(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::DETECT_FLOW_ML)
    }
    /// Enable or disable resolution of custom tags.
    pub const fn resolve_tags(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::RESOLVE_TAGS)
    }
    /// Enable or disable resolution of all tags.
    pub const fn resolve_tags_all(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::RESOLVE_TAGS_ALL)
    }
    /// Enable or disable scalar filtering (unfiltered scalars get `UNFL`).
    pub const fn scalar_filtering(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::SCALAR_FILTERING)
    }
    /// Enable or disable source-location tracking.
    pub const fn locations(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::LOCATIONS)
    }
    /// Enable or disable parse-time capacity estimation.
    pub const fn estimate_capacity(self, enabled: bool) -> Self {
        self.set_flag(enabled, Self::ESTIMATE_CAPACITY)
    }
    /// Set the source size from which capacity estimation kicks in
    /// (C++ default: 128 KiB). The getter is [`Self::estimate_capacity_min_size`].
    pub const fn with_estimate_min_size(mut self, min_size: usize) -> Self {
        self.estimate_capacity_min_size = min_size;
        self
    }
    /// Select the style recorded for multiline flow containers.
    pub fn flow_ml_style(mut self, style: NodeType) -> Self {
        self.flow_ml_style = style & NodeType::FLOW_MLX;
        self
    }

    #[inline(always)]
    /// Whether flow-multiline style detection is enabled.
    pub const fn detect_flow_ml_enabled(self) -> bool {
        (self.bits & Self::DETECT_FLOW_ML) != 0
    }
    #[inline(always)]
    /// Whether custom-tag resolution is enabled.
    pub const fn resolve_tags_enabled(self) -> bool {
        (self.bits & Self::RESOLVE_TAGS) != 0
    }
    #[inline(always)]
    /// Whether all-tag resolution is enabled.
    pub const fn resolve_tags_all_enabled(self) -> bool {
        (self.bits & Self::RESOLVE_TAGS_ALL) != 0
    }
    #[inline(always)]
    /// Whether scalar filtering is enabled.
    pub const fn scalar_filtering_enabled(self) -> bool {
        (self.bits & Self::SCALAR_FILTERING) != 0
    }
    #[inline(always)]
    /// Whether source-location tracking is enabled.
    pub const fn locations_enabled(self) -> bool {
        (self.bits & Self::LOCATIONS) != 0
    }
    #[inline(always)]
    /// Whether capacity estimation is enabled.
    pub const fn estimate_capacity_enabled(self) -> bool {
        (self.bits & Self::ESTIMATE_CAPACITY) != 0
    }
    #[inline(always)]
    /// The configured multiline flow style bits.
    pub const fn flow_ml_style_bits(self) -> NodeType {
        self.flow_ml_style
    }
    #[inline(always)]
    /// Source size from which capacity estimation kicks in.
    pub const fn estimate_capacity_min_size(self) -> usize {
        self.estimate_capacity_min_size
    }
}

impl Default for ParserOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// A scanned scalar: source view plus whether filtering is needed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScannedScalar {
    /// The scalar bytes in the source.
    pub scalar: Sub,
    /// Whether the scalar needs filtering (multiline, escapes, ...).
    pub needs_filter: bool,
}

/// A scanned block scalar: the raw block (full lines, line breaks included),
/// the content indentation and the chomping indicator (C++ `ScannedBlock`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScannedBlock {
    /// The raw block: full lines, including line breaks.
    pub scalar: Sub,
    /// The indentation of the block content.
    pub indentation: usize,
    /// The chomping indicator.
    pub chomp: Chomp,
}

/// The outcome of a block-container state step: either restart the state
/// machine (the C++ `goto ..._again` edge) or finish the container (the C++
/// `goto ..._finish` edge).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MapStep {
    /// Restart the container state machine.
    Again,
    /// The container is complete; return to the main parse loop.
    Finish,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    Nobom,
    Utf8,
}

/// One pending anchor/tag annotation (`Annotation` in C++).
#[derive(Clone, Copy, Debug)]
struct Annotation {
    span: Span,
    indentation: usize,
    line: usize,
    orig: Span,
}

impl Default for Annotation {
    fn default() -> Self {
        Annotation {
            span: Span::source(0, 0),
            indentation: 0,
            line: 0,
            orig: Span::source(0, 0),
        }
    }
}

const NUMANNOT: usize = 2; // RYML_NUMANNOT_

#[derive(Clone, Debug)]
struct PendingAnnotations {
    annotations: [Annotation; NUMANNOT],
    num_entries: usize,
}

impl Default for PendingAnnotations {
    fn default() -> Self {
        PendingAnnotations {
            annotations: [Annotation::default(); NUMANNOT],
            num_entries: 0,
        }
    }
}

impl PendingAnnotations {
    fn clear(&mut self) {
        self.num_entries = 0;
    }
}

/// The parse engine.
pub struct Parser<'a, H: EventSink> {
    handler: H,
    src: &'a mut [u8],
    opts: ParserOptions,
    pending_anchors: PendingAnnotations,
    pending_tags: PendingAnnotations,
    has_directives_yaml: bool,
    has_directives: bool,
    doc_empty: bool,
    prev_colon: usize,
    prev_val_end: usize,
    bom_len: usize,
    bom_line: usize,
    encoding: Encoding,
}

impl<'a, H: EventSink> Parser<'a, H> {
    /// Create a parser over `src`, driving `handler` with `opts`.
    pub fn new(handler: H, src: &'a mut [u8], opts: ParserOptions) -> Self {
        Parser {
            handler,
            src,
            opts,
            pending_anchors: PendingAnnotations::default(),
            pending_tags: PendingAnnotations::default(),
            has_directives_yaml: false,
            has_directives: false,
            doc_empty: true,
            prev_colon: NPOS,
            prev_val_end: NPOS,
            bom_len: 0,
            bom_line: 0,
            encoding: Encoding::Nobom,
        }
    }

    /// Give back the sink (and its recording).
    /// Give the sink back after parsing.
    pub fn into_handler(self) -> H {
        self.handler
    }

    /// The sink being driven.
    pub fn handler(&self) -> &H {
        &self.handler
    }

    /// The sink being driven, mutable.
    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    /// `parse_in_place_ev`: parse the whole source.
    pub fn parse(&mut self) -> Result<(), ParseError> {
        self.handler.start_parse();
        self.handler.begin_stream();
        let result = (|| {
            self.reset()?;
            while !self.finished_file() {
                self.scan_line();
                while !self.finished_line() {
                    // C++ asserts the line remainder is non-empty.
                    if self.has_any(Flags::RFLOW) {
                        if self.has_none(Flags::RSEQIMAP) {
                            if self.has_any(Flags::RSEQ) {
                                self.handle_seq_flow()?;
                            } else {
                                // C++ asserts RMAP
                                self.handle_map_flow()?;
                            }
                        } else {
                            self.handle_seq_imap()?;
                        }
                    } else if self.has_any(Flags::RBLCK) {
                        if self.has_any(Flags::RSEQ) {
                            self.handle_seq_block()?;
                        } else {
                            // C++ asserts RMAP
                            self.handle_map_block()?;
                        }
                    } else if self.has_any(Flags::RUNK) {
                        self.handle_unk()?;
                    } else if self.has_any(Flags::USTY) {
                        self.handle_usty()?;
                    } else {
                        return Err(self.err("internal error"));
                    }
                }
                if self.finished_file() {
                    break; // it may have finished because of multiline blocks
                }
                self.line_ended();
            }
            self.end_stream()
        })();
        if result.is_ok() {
            self.handler.finish_parse();
        } else {
            self.handler.cancel_parse();
        }
        result
    }

    /// `parse_json_in_place_ev`: parse the whole source with the dedicated
    /// JSON state handlers. JSON mode has no directives, annotations, block
    /// scalars or implicit maps; it dispatches only on seq/map/unknown.
    pub fn parse_json(&mut self) -> Result<(), ParseError> {
        self.handler.start_parse();
        self.handler.begin_stream();
        let result = (|| {
            self.reset()?;
            while !self.finished_file() {
                self.scan_line();
                while !self.finished_line() {
                    if self.has_any(Flags::RSEQ) {
                        self.handle_seq_json()?;
                    } else if self.has_any(Flags::RMAP) {
                        self.handle_map_json()?;
                    } else if self.has_any(Flags::RUNK) {
                        self.handle_unk_json()?;
                    } else {
                        return Err(self.err("internal error"));
                    }
                }
                if self.finished_file() {
                    break;
                }
                self.line_ended();
            }
            self.end_stream()
        })();
        if result.is_ok() {
            self.handler.finish_parse();
        } else {
            self.handler.cancel_parse();
        }
        result
    }

    // -----------------------------------------------------------------------
    // error and state helpers
    // -----------------------------------------------------------------------

    #[inline(always)]
    fn err(&self, msg: &'static str) -> ParseError {
        ParseError {
            pos: self.cur().pos,
            msg,
            capacity: None,
        }
    }

    #[inline(always)]
    fn cur(&self) -> &State {
        let s = self.handler.stack();
        &s[s.len() - 1]
    }

    #[inline(always)]
    fn curr(&mut self) -> &mut State {
        let s = self.handler.stack_mut();
        let n = s.len();
        &mut s[n - 1]
    }

    #[inline(always)]
    fn parent_ref(&self) -> &State {
        let s = self.handler.stack();
        &s[s.len() - 2]
    }

    #[inline(always)]
    fn buf_rem(&self) -> Sub {
        let off = self.cur().pos.offset;
        Sub::new(off, self.src.len() - off)
    }

    #[inline(always)]
    fn has_all(&self, f: Flags) -> bool {
        self.cur().flags.has_all(f)
    }
    #[inline(always)]
    fn has_any(&self, f: Flags) -> bool {
        self.cur().flags.has_any(f)
    }
    #[inline(always)]
    fn has_none(&self, f: Flags) -> bool {
        self.cur().flags.has_none(f)
    }
    #[inline(always)]
    fn add_flags(&mut self, on: Flags) {
        self.curr().flags |= on;
    }
    #[inline(always)]
    fn addrem_flags(&mut self, on: Flags, off: Flags) {
        let c = self.curr();
        c.flags.0 &= !off.0;
        c.flags.0 |= on.0;
    }
    #[inline(always)]
    fn rem_flags(&mut self, off: Flags) {
        self.curr().flags.0 &= !off.0;
    }

    /// The handler's per-state `evt_type` bits (`has_any_<...>()` in C++).
    #[inline(always)]
    fn evt_has_any(&self, bits: NodeType) -> bool {
        self.cur().evt_type.has_any(bits)
    }

    #[inline(always)]
    fn set_indentation(&mut self, indentation: usize) {
        self.curr().indref = indentation;
    }

    fn save_indentation(&mut self) {
        // C++ asserts rem is a sub of full.
        let col = self.cur().line_contents.current_col();
        self.curr().indref = col;
    }

    fn mark_seqflow_val_end(&mut self) {
        self.prev_val_end = self.cur().pos.line;
    }

    fn reset(&mut self) -> Result<(), ParseError> {
        self.pending_anchors = PendingAnnotations::default();
        self.pending_tags = PendingAnnotations::default();
        self.has_directives_yaml = false;
        self.has_directives = false;
        self.doc_empty = true;
        self.prev_colon = NPOS;
        self.prev_val_end = NPOS;
        self.bom_len = 0;
        self.encoding = Encoding::Nobom;
        self.bom_line = 0;
        // Snapshot locations before parsing mutates the source in place.
        self.handler
            .prepare_locations(&*self.src, self.opts.locations_enabled())?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // line handling
    // -----------------------------------------------------------------------

    fn finished_file(&self) -> bool {
        self.cur().pos.offset >= self.src.len()
    }

    #[inline(always)]
    fn finished_line(&self) -> bool {
        self.cur().line_contents.rem.len == 0
    }

    fn scan_line(&mut self) {
        let off = self.cur().pos.offset;
        let src_len = self.src.len();
        // Split borrows: the stack lives in the handler, the source is a
        // separate field.
        let stack = self.handler.stack_mut();
        let top = stack.len() - 1;
        let lc = &mut stack[top].line_contents;
        if off < src_len {
            lc.reset_with_next_line(&*self.src, off);
        } else {
            lc.reset_with_next_line(&[], 0);
        }
    }

    /// `_line_progressed`.
    fn line_progressed(&mut self, ahead: usize) {
        let c = self.curr();
        c.pos.offset += ahead;
        c.pos.col += ahead;
        // C++ asserts pos.col <= num_cols+1
        c.line_contents.rem = c.line_contents.rem.sub(ahead);
    }

    fn line_ended(&mut self) {
        let c = self.curr();
        // C++ asserts pos.col == num_cols+1
        c.pos.offset += c.line_contents.full.len - c.line_contents.num_cols;
        c.pos.line += 1;
        c.pos.col = 1;
    }

    // -----------------------------------------------------------------------
    // skipping helpers
    // -----------------------------------------------------------------------

    fn maybe_skip_whitespace_tokens(&mut self) {
        let rem = self.cur().line_contents.rem;
        if rem.len > 0 && self.src[rem.off] == b' ' {
            let pos = rem.first_not_of(self.src, " ");
            let pos = if pos == NPOS { rem.len } else { pos };
            self.line_progressed(pos);
        }
    }

    fn maybe_skipchars(&mut self, c: u8) {
        let rem = self.cur().line_contents.rem;
        if rem.len > 0 && self.src[rem.off] == c {
            let pos = rem.first_not_of(self.src, core::str::from_utf8(&[c]).unwrap_or(" "));
            let pos = if pos == NPOS { rem.len } else { pos };
            self.line_progressed(pos);
        }
    }

    fn skipchars(&mut self, chars: &str) {
        // C++ asserts rem begins with one of chars.
        let rem = self.cur().line_contents.rem;
        let pos = rem.first_not_of(self.src, chars);
        let pos = if pos == NPOS { rem.len } else { pos };
        self.line_progressed(pos);
    }

    fn skip_comment(&mut self) -> Result<(), ParseError> {
        let rem = self.cur().line_contents.rem;
        let full = self.cur().line_contents.full;
        // C++ asserts rem begins with '#' and col == rem.off - full.off.
        if rem.off != full.off {
            let col = self.cur().pos.col - 1;
            let prev = self.src[full.off + col - 1];
            if prev != b' ' && prev != b'\t' {
                return Err(self.err("comment not preceded by whitespace"));
            }
        }
        let len = rem.len;
        self.line_progressed(len);
        Ok(())
    }

    fn maybe_skip_comment_strict(&mut self) -> Result<(), ParseError> {
        let rem = self.cur().line_contents.rem;
        let pos = rem.first_not_of(self.src, " \t");
        if pos != NPOS && self.src[rem.off + pos] == b'#' {
            self.line_progressed(pos);
            self.skip_comment()?;
        }
        Ok(())
    }

    fn maybe_skip_comment(&mut self) -> Result<(), ParseError> {
        let rem = self.cur().line_contents.rem;
        let pos = rem.first_not_of(self.src, " \t");
        if pos != NPOS {
            if self.src[rem.off + pos] == b'#' {
                self.line_progressed(pos);
                self.skip_comment()?;
            }
        } else {
            let len = rem.len;
            self.line_progressed(len);
        }
        Ok(())
    }

    #[inline(always)]
    fn maybe_scan_following_colon(&mut self) -> bool {
        let rem = self.cur().line_contents.rem;
        // A key is normally followed immediately by `: `. Avoid the general
        // whitespace scan for this overwhelmingly common case.
        if rem.len > 0 && self.src[rem.off] == b':' {
            let mut pos = 1;
            if pos < rem.len {
                if self.src[rem.off + pos] == b' ' {
                    pos += 1;
                } else {
                    return false;
                }
            }
            self.line_progressed(pos);
            return true;
        }
        let pos = rem.first_not_of(self.src, " \t");
        if pos != NPOS {
            if self.src[rem.off + pos] == b':' {
                // bump pos to skip the colon as well, and check the colon
                // is followed by space or tab
                let mut pos = pos + 1;
                if pos < rem.len {
                    let next = self.src[rem.off + pos];
                    if next == b' ' {
                        pos += 1;
                    } else {
                        return false;
                    }
                }
                self.line_progressed(pos);
                return true;
            }
        } else {
            let len = rem.len;
            self.line_progressed(len);
        }
        false
    }

    fn handle_flow_skip_whitespace(&mut self) {
        let rem = self.cur().line_contents.rem;
        if rem.len > 0 {
            let c = self.src[rem.off];
            if c == b' ' || c == b'\t' {
                self.skipchars(" \t");
            }
            let rem = self.cur().line_contents.rem;
            if rem.len > 0 && self.src[rem.off] == b'#' {
                let len = rem.len;
                self.line_progressed(len);
            }
        }
    }

    fn handle_flow_line_beginning(&mut self) -> Result<(), ParseError> {
        // C++ asserts at_line_beginning.
        if self.cur().indentation_lt() {
            let ind = self.cur().line_contents.indentation;
            let trimmed = self.cur().line_contents.rem.sub(ind);
            if trimmed.len > 0 && trimmed.triml(self.src, " \t").len > 0 {
                self.line_progressed(ind);
                return Err(self.err("bad indentation"));
            }
        }
        Ok(())
    }

    fn skip_leading_ws(&mut self) -> usize {
        let mark = self.cur().pos.offset;
        let rem = self.cur().line_contents.rem;
        let firstpos = rem.first_not_of(self.src, " \t");
        if firstpos != NPOS {
            self.line_progressed(firstpos);
            mark
        } else {
            let len = rem.len;
            self.line_progressed(len);
            NPOS
        }
    }

    fn check_leading_tabs(&self, start_mark: usize, end_mark: usize) -> Result<(), ParseError> {
        // C++ asserts end_mark >= start_mark.
        if end_mark != start_mark && end_mark > start_mark {
            let leading = Sub::new(start_mark, end_mark - start_mark);
            let pos = leading.find(self.src, b'\t');
            if pos != NPOS {
                let fno = leading.first_not_of(self.src, " \t");
                if fno == NPOS || pos < fno {
                    return Err(self.err("invalid tab character to the left"));
                }
            }
        }
        Ok(())
    }

    fn check_quoted_newline(&self) -> Result<(), ParseError> {
        if self.has_all(Flags::RMAP | Flags::RBLCK | Flags::RKEY) {
            Err(self.err("multiline quoted keys are invalid"))
        } else {
            let minindent = self.cur().indref
                + ((self.has_any(Flags::RMAP | Flags::RSEQ) && self.has_any(Flags::RBLCK))
                    as usize);
            if self.cur().line_contents.indentation < minindent {
                Err(self.err("invalid indentation in quoted scalar"))
            } else {
                Ok(())
            }
        }
    }

    fn handle_colon(&mut self) -> Result<(), ParseError> {
        let curr = self.cur().pos.line;
        if self.prev_colon != NPOS && curr == self.prev_colon {
            return Err(self.err("two colons on same line"));
        }
        self.prev_colon = curr;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // token predicates
    // -----------------------------------------------------------------------

    fn is_blck_token(&self, s: Sub) -> bool {
        // C++ asserts s.len > 0 and s[0] in {'-', ':', '?'}.
        s.len > 0 && (s.len == 1 || self.src[s.off + 1] == b' ')
    }

    fn maybe_blck_seq(&self, s: Sub) -> bool {
        s.len >= 1 && self.src[s.off] == b'-' && (s.len == 1 || self.src[s.off + 1] == b' ')
    }

    fn is_doc_begin_token(&self, s: Sub) -> bool {
        // C++ asserts begins_with('-') and no trailing newline.
        s.len >= 3
            && self.src[s.off + 1] == b'-'
            && self.src[s.off + 2] == b'-'
            && (s.len == 3 || self.src[s.off + 3] == b' ')
    }

    fn is_doc_end_token(&self, s: Sub) -> bool {
        // C++ asserts begins_with('.').
        s.len >= 3
            && self.src[s.off + 1] == b'.'
            && self.src[s.off + 2] == b'.'
            && (s.len == 3 || self.src[s.off + 3] == b' ')
    }

    fn is_doc_token(&self, s: Sub) -> bool {
        if s.len >= 3 {
            match self.src[s.off] {
                b'-' => {
                    self.src[s.off + 1] == b'-'
                        && self.src[s.off + 2] == b'-'
                        && (s.len == 3 || self.src[s.off + 3] == b' ')
                }
                b'.' => {
                    self.src[s.off + 1] == b'.'
                        && self.src[s.off + 2] == b'.'
                        && (s.len == 3 || self.src[s.off + 3] == b' ')
                }
                _ => false,
            }
        } else {
            false
        }
    }

    fn is_doc_begin(&self, s: Sub) -> bool {
        self.cur().line_contents.indentation == 0
            && self.cur().at_line_beginning()
            && self.is_doc_begin_token(s)
    }

    fn is_doc_end(&self, s: Sub) -> bool {
        self.cur().line_contents.indentation == 0
            && self.cur().at_line_beginning()
            && self.is_doc_end_token(s)
    }

    // -----------------------------------------------------------------------
    // doc begin/end
    // -----------------------------------------------------------------------

    fn begin2_doc(&mut self) -> Result<(), ParseError> {
        self.has_directives_yaml = false;
        self.has_directives = false;
        self.doc_empty = true;
        self.addrem_flags(Flags::RDOC, Flags::SDDN);
        self.handler.begin_doc()?;
        self.curr().indref = 0;
        Ok(())
    }

    fn begin2_doc_expl(&mut self) -> Result<(), ParseError> {
        self.has_directives_yaml = false;
        self.has_directives = false;
        self.doc_empty = true;
        self.addrem_flags(Flags::RDOC, Flags::SDDN);
        self.handler.begin_doc_expl()?;
        self.curr().indref = 0;
        Ok(())
    }

    fn end2_doc(&mut self) -> Result<(), ParseError> {
        // C++ asserts has_any(RDOC).
        if self.doc_empty
            || self.pending_tags.num_entries > 0
            || self.pending_anchors.num_entries > 0
        {
            self.annotate_val()?;
            self.handler.set_val_empty();
        }
        self.handler.end_doc();
        self.bom_len = 0;
        Ok(())
    }

    fn end2_doc_expl(&mut self) -> Result<(), ParseError> {
        if self.doc_empty
            || self.pending_tags.num_entries > 0
            || self.pending_anchors.num_entries > 0
        {
            self.annotate_val()?;
            self.handler.set_val_empty();
        }
        self.handler.end_doc_expl();
        self.bom_len = 0;
        Ok(())
    }

    fn maybe_begin_doc(&mut self) -> Result<(), ParseError> {
        if self.has_none(Flags::RDOC) {
            self.begin2_doc()?;
        }
        Ok(())
    }

    fn maybe_end_doc(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RDOC) {
            self.end2_doc()?;
        }
        Ok(())
    }

    fn end_doc_suddenly_pop(&mut self) -> Result<(), ParseError> {
        // C++ asserts stack size >= 1 and root RDOC.
        if self.cur().level != 0 {
            self.handle_indentation_pop(0)?;
        }
        Ok(())
    }

    fn check_trailing_doc_token(&self) -> Result<(), ParseError> {
        let is_root = self.handler.stack().len() == 1;
        let suspicious = self.evt_has_any(NodeType::MAP | NodeType::SEQ | NodeType::VAL);
        if (is_root || self.evt_has_any(NodeType::DOC)) && suspicious {
            let sudden = self.has_any(Flags::SDDN);
            let isndoc = self.has_any(Flags::NDOC);
            if !sudden || !isndoc {
                return Err(self.err("parse error"));
            }
        }
        Ok(())
    }

    fn end_doc_suddenly(&mut self) -> Result<(), ParseError> {
        self.end_doc_suddenly_pop()?;
        self.end2_doc_expl()?;
        self.addrem_flags(
            Flags::RUNK | Flags::RTOP | Flags::NDOC | Flags::SDDN,
            Flags::RMAP | Flags::RSEQ | Flags::RDOC,
        );
        Ok(())
    }

    fn start_doc_suddenly(&mut self) -> Result<(), ParseError> {
        self.end_doc_suddenly_pop()?;
        self.end2_doc()?;
        self.begin2_doc_expl()?;
        Ok(())
    }

    fn check_doc_end_tokens(&self) -> Result<(), ParseError> {
        let rem = self.cur().line_contents.rem;
        // C++ asserts !rem.begins_with_any(". \t").
        if rem.len > 0 && self.src[rem.off] != b'#' {
            return Err(self.err("parse error"));
        }
        Ok(())
    }

    fn handle_indentation_pop(&mut self, popto: usize) -> Result<(), ParseError> {
        while self.handler.stack().len() - 1 != popto {
            if self.has_any(Flags::RSEQ) {
                self.end2_seq()?;
            } else if self.has_any(Flags::RMAP) {
                self.end2_map()?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn indentation_pop_from_seq(&mut self) -> Result<(), ParseError> {
        let stack = self.handler.stack();
        let curr = stack.len() - 1;
        let indentation = stack[curr].line_contents.indentation;
        let mut popto = None;
        for i in (0..curr).rev() {
            if stack[i].indref == indentation {
                popto = Some(i);
                break;
            }
        }
        let Some(popto) = popto else {
            return Err(self.err("parse error: incorrect indentation?"));
        };
        if stack[popto].level >= stack[curr].level {
            return Err(self.err("parse error: incorrect indentation?"));
        }
        self.handle_indentation_pop(popto)
    }

    fn indentation_pop_from_map(&mut self) -> Result<(), ParseError> {
        let stack = self.handler.stack();
        let curr = stack.len() - 1;
        let indentation = stack[curr].line_contents.indentation;
        let rem = stack[curr].line_contents.rem;
        let mut popto = None;
        for i in (1..curr).rev() {
            let state = &stack[i];
            if state.indref < indentation {
                break;
            }
            if state.indref == indentation {
                if popto.is_some()
                    && state.flags.has_any(Flags::RTOP)
                    && state.flags.has_none(Flags::RMAP | Flags::RSEQ)
                {
                    break;
                }
                popto = Some(i);
                if state.flags.has_all(Flags::RSEQ | Flags::RBLCK) {
                    let first = rem.first_not_of(self.src, " ");
                    let after = rem.right_of(first, true);
                    if after.begins_with_char(self.src, b'-') && self.is_blck_token(after) {
                        break;
                    }
                }
            }
        }
        let Some(popto) = popto else {
            return Err(self.err("parse error: incorrect indentation?"));
        };
        if stack[popto].level >= stack[curr].level {
            return Err(self.err("parse error: incorrect indentation?"));
        }
        self.handle_indentation_pop(popto)
    }

    fn end2_map(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RBLCK) {
            self.end_map_blck()?;
        } else {
            // C++ asserts !RFLOW and USTY.
            self.handler.pop_state();
        }
        Ok(())
    }

    fn end2_seq(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RBLCK) {
            self.end_seq_blck()?;
        } else {
            self.handler.pop_state();
        }
        Ok(())
    }

    fn end_map_blck(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RKCL | Flags::RVAL) {
            self.annotate_val()?;
            self.handler.set_val_empty();
        } else if self.has_any(Flags::QMRK) {
            self.annotate_key()?;
            self.handler.set_key_empty();
            self.annotate_val()?;
            self.handler.set_val_empty();
        }
        self.handler.end_map_block();
        Ok(())
    }

    fn end_seq_blck(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RVAL) {
            self.annotate_val()?;
            self.handler.set_val_empty();
        }
        self.handler.end_seq_block();
        Ok(())
    }

    fn end_stream(&mut self) -> Result<(), ParseError> {
        if self.has_any(Flags::RFLOW) {
            if self.has_any(Flags::RMAP) {
                return Err(self.err("missing terminating }"));
            } else if self.has_any(Flags::RSEQ | Flags::RSEQIMAP) {
                return Err(self.err("missing terminating ]"));
            }
        }
        if self.handler.stack().len() > 1 {
            self.handle_indentation_pop(0)?;
        }
        if self.has_all(Flags::RDOC) {
            self.end2_doc()?;
        }
        self.handler.end_stream();
        if self.has_directives {
            return Err(self.err("directives cannot be used without a document"));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // annotations
    // -----------------------------------------------------------------------

    fn add_annotation(
        &mut self,
        is_tag: bool,
        span: Span,
        indentation: usize,
        line: usize,
        orig: Span,
    ) -> Result<(), ParseError> {
        let dst = if is_tag {
            &mut self.pending_tags
        } else {
            &mut self.pending_anchors
        };
        if dst.num_entries < NUMANNOT && !(dst.num_entries > 0 && dst.annotations[0].line == line) {
            dst.annotations[dst.num_entries] = Annotation {
                span,
                indentation,
                line,
                orig,
            };
            dst.num_entries += 1;
            Ok(())
        } else {
            Err(self.err("too many annotations"))
        }
    }

    fn annotations_require_key_container(&self) -> bool {
        self.pending_tags.num_entries > 1 || self.pending_anchors.num_entries > 1
    }

    fn annotate_unexpected_rkey(&mut self) -> Result<bool, ParseError> {
        if self.pending_tags.num_entries | self.pending_anchors.num_entries == 0 {
            return Ok(false);
        }
        if self.pending_anchors.num_entries > 0 {
            if self.pending_anchors.num_entries == 1 {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_key_anchor(a);
                self.pending_anchors.clear();
            } else {
                return Err(self.err("too many anchors"));
            }
        }
        if self.pending_tags.num_entries > 0 {
            if self.pending_tags.num_entries == 1 {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_key_tag(t);
                self.pending_tags.clear();
            } else {
                return Err(self.err("too many tags"));
            }
        }
        self.handler.set_key_empty();
        self.handler.set_val_empty();
        Ok(true)
    }

    #[inline(always)]
    fn annotate_key(&mut self) -> Result<(), ParseError> {
        if self.pending_anchors.num_entries > 0 {
            if self.pending_anchors.num_entries == 1 {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_key_anchor(a);
                self.pending_anchors.clear();
            } else {
                return Err(self.err("too many anchors"));
            }
        }
        if self.pending_tags.num_entries > 0 {
            if self.pending_tags.num_entries == 1 {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_key_tag(t);
                self.pending_tags.clear();
            } else {
                return Err(self.err("too many tags"));
            }
        }
        Ok(())
    }

    #[inline(always)]
    fn annotate_val(&mut self) -> Result<(), ParseError> {
        if self.pending_anchors.num_entries > 0 {
            if self.pending_anchors.num_entries == 1 {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_val_anchor(a);
                self.pending_anchors.clear();
            } else {
                return Err(self.err("too many anchors"));
            }
        }
        if self.pending_tags.num_entries > 0 {
            if self.pending_tags.num_entries == 1 {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_val_tag(t);
                self.pending_tags.clear();
            } else {
                return Err(self.err("too many tags"));
            }
        }
        Ok(())
    }

    fn annotate_map_start(&mut self, current_line: usize) -> Result<(), ParseError> {
        if self.pending_anchors.num_entries == 2 {
            let a = self.pending_anchors.annotations[0].span;
            self.handler.set_val_anchor(a);
        } else if self.pending_anchors.num_entries == 1 {
            if self.pending_anchors.annotations[0].line < current_line {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_val_anchor(a);
                self.pending_anchors.clear();
            }
        }
        if self.pending_tags.num_entries == 2 {
            let t = self.pending_tags.annotations[0].span;
            self.handler.set_val_tag(t);
        } else if self.pending_tags.num_entries == 1 {
            if self.pending_tags.annotations[0].line < current_line {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_val_tag(t);
                self.pending_tags.clear();
            }
        }
        Ok(())
    }

    fn annotate_map_as_key(&mut self) {
        let line = self.cur().pos.line;
        match self.pending_anchors.num_entries {
            1 if self.pending_anchors.annotations[0].line != line => {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_key_anchor(a);
                self.pending_anchors.clear();
            }
            2 => {
                let a = self.pending_anchors.annotations[0].span;
                self.handler.set_key_anchor(a);
            }
            _ => {}
        }
        match self.pending_tags.num_entries {
            1 if self.pending_tags.annotations[0].line != line => {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_key_tag(t);
                self.pending_tags.clear();
            }
            2 => {
                let t = self.pending_tags.annotations[0].span;
                self.handler.set_key_tag(t);
            }
            _ => {}
        }
    }

    fn annotate_map_after(
        &mut self,
        key_indentation: usize,
        key_line: usize,
    ) -> Result<(), ParseError> {
        // C++ asserts <= 2 pending entries.
        let mut key_indentation = key_indentation;
        if self.pending_anchors.num_entries > 0 || self.pending_tags.num_entries > 0 {
            key_indentation = self.select_indentation_from_annotations(key_indentation, key_line);
            match self.pending_anchors.num_entries {
                1 => {
                    let a = self.pending_anchors.annotations[0].span;
                    self.handler.set_key_anchor(a);
                    self.pending_anchors.clear();
                }
                2 => {
                    let a = self.pending_anchors.annotations[1].span;
                    self.handler.set_key_anchor(a);
                    self.pending_anchors.clear();
                }
                _ => {}
            }
            match self.pending_tags.num_entries {
                1 => {
                    let t = self.pending_tags.annotations[0].span;
                    self.handler.set_key_tag(t);
                    self.pending_tags.clear();
                }
                2 => {
                    let t = self.pending_tags.annotations[1].span;
                    self.handler.set_key_tag(t);
                    self.pending_tags.clear();
                }
                _ => {}
            }
        }
        self.set_indentation(key_indentation);
        Ok(())
    }

    fn select_indentation_from_annotations(
        &self,
        val_indentation: usize,
        val_line: usize,
    ) -> usize {
        // select the left-most annotation on the max line
        let mut curr: Option<&Annotation> = if self.pending_anchors.num_entries > 0 {
            Some(&self.pending_anchors.annotations[0])
        } else if self.pending_tags.num_entries > 0 {
            Some(&self.pending_tags.annotations[0])
        } else {
            None
        };
        for ann in &self.pending_anchors.annotations[..self.pending_anchors.num_entries] {
            match curr {
                None => curr = Some(ann),
                Some(c) => {
                    if ann.line > c.line || ann.indentation < c.indentation {
                        curr = Some(ann);
                    }
                }
            }
        }
        for ann in &self.pending_tags.annotations[..self.pending_tags.num_entries] {
            match curr {
                None => curr = Some(ann),
                Some(c) => {
                    if ann.line > c.line || ann.indentation < c.indentation {
                        curr = Some(ann);
                    }
                }
            }
        }
        match curr {
            // An annotation on an earlier line belongs to the map, so the
            // value keeps its own indentation.
            Some(c) if c.line < val_line => val_indentation,
            Some(c) => c.indentation,
            None => val_indentation,
        }
    }

    // -----------------------------------------------------------------------
    // anchors / refs / tags / directives
    // -----------------------------------------------------------------------

    fn scan_anchor(&mut self) -> Span {
        let rem = self.cur().line_contents.rem;
        // C++ asserts rem begins with '&'.
        let end = rem.first_of(self.src, " ,]}\t");
        let anchor = rem.range(1, if end == NPOS { rem.len } else { end });
        self.line_progressed(1 + anchor.len);
        self.maybe_skipchars(b' ');
        Span::source(anchor.off as u32, anchor.len as u32)
    }

    fn scan_ref_seq(&mut self) -> Span {
        let rem = self.cur().line_contents.rem;
        let end = rem.first_of(self.src, " ,]\t");
        let s = rem.first(if end == NPOS { rem.len } else { end });
        self.line_progressed(s.len);
        Span::source(s.off as u32, s.len as u32)
    }

    fn scan_ref_map(&mut self) -> Span {
        let rem = self.cur().line_contents.rem;
        let end = rem.first_of(self.src, " ,}\t");
        let s = rem.first(if end == NPOS { rem.len } else { end });
        self.line_progressed(s.len);
        Span::source(s.off as u32, s.len as u32)
    }

    /// `_scan_tag()`: the ordinary scanner used by flow containers. It stops
    /// at flow delimiters so the closing bracket/brace remains in the input.
    fn scan_tag(&mut self) -> Result<Span, ParseError> {
        Ok(self.scan_tag_impl(false)?.0)
    }

    /// `_scan_tag(csubstr*)`: the annotation variant used by `_handle_unk`,
    /// which also returns the original (unresolved) tag.
    fn scan_tag_orig(&mut self) -> Result<(Span, Span), ParseError> {
        self.scan_tag_impl(true)
    }

    fn scan_tag_impl(&mut self, keep_orig: bool) -> Result<(Span, Span), ParseError> {
        let rem = self.cur().line_contents.rem;
        // C++ asserts begins_with('!').
        if rem.begins_with(self.src, "!<") {
            let pos = rem.find(self.src, b'>');
            if pos == NPOS {
                return Err(self.err("invalid tag"));
            }
            let t = rem.first(pos + 1);
            self.line_progressed(t.len);
            let orig = t;
            let sub = t.sub(1);
            self.maybe_skip_whitespace_tokens();
            Ok((
                Span::source(sub.off as u32, sub.len as u32),
                Span::source(orig.off as u32, orig.len as u32),
            ))
        } else {
            let delimiters = if keep_orig { " ,\t" } else { " ,]}\t" };
            let end = rem.first_of(self.src, delimiters);
            let t = rem.first(if end == NPOS { rem.len } else { end });
            if t.first_of(self.src, "[{") != NPOS {
                return Err(self.err("invalid tag"));
            }
            self.line_progressed(t.len);
            let orig = t;
            let resolved = Span::source(t.off as u32, t.len as u32);
            let resolved = if self.opts.resolve_tags_all_enabled()
                || (self.opts.resolve_tags_enabled()
                    && is_custom_tag_bytes(&self.src[t.off..t.off + t.len]))
            {
                let pos = self.cur().pos;
                self.handler.resolve_tag(resolved, self.src, pos)?
            } else {
                resolved
            };
            self.maybe_skip_whitespace_tokens();
            Ok((resolved, Span::source(orig.off as u32, orig.len as u32)))
        }
    }

    /// `_add_annotation(dst, str)`: the basic form used by flow parsing.
    fn add_annotation_basic(&mut self, is_tag: bool, span: Span) -> Result<(), ParseError> {
        let dst = if is_tag {
            &mut self.pending_tags
        } else {
            &mut self.pending_anchors
        };
        if dst.num_entries >= NUMANNOT {
            return Err(self.err("too many annotations"));
        }
        dst.annotations[dst.num_entries] = Annotation {
            span,
            indentation: 0,
            line: 0,
            orig: Span::source(0, 0),
        };
        dst.num_entries += 1;
        Ok(())
    }

    fn handle_keyref(&mut self, alias: Span) -> Result<(), ParseError> {
        if self.pending_anchors.num_entries | self.pending_tags.num_entries == 0 {
            self.handler.set_key_ref(alias);
            Ok(())
        } else {
            Err(self.err("aliases cannot have anchors or tags"))
        }
    }

    fn handle_valref(&mut self, alias: Span) -> Result<(), ParseError> {
        if self.pending_anchors.num_entries | self.pending_tags.num_entries == 0 {
            self.handler.set_val_ref(alias);
            Ok(())
        } else {
            Err(self.err("aliases cannot have anchors or tags"))
        }
    }

    fn handle_directive(&mut self, directive: Sub) -> Result<(), ParseError> {
        // C++ asserts the remainder begins with '%'.
        let mut directive = directive;
        if isdirective(directive, self.src, "%TAG") {
            let (truncated, handle, prefix) = match self.validate_directive_tag(directive) {
                Some(v) => v,
                None => return Err(self.err("invalid %TAG directive")),
            };
            directive = truncated;
            let added = self.handler.add_directive_tag(
                Span::source(handle.off as u32, handle.len as u32),
                Span::source(prefix.off as u32, prefix.len as u32),
            );
            if !added {
                return Err(self.err("too many %TAG directives"));
            }
        } else if isdirective(directive, self.src, "%YAML") {
            let (truncated, version) = match self.validate_directive_yaml(directive) {
                Some(v) => v,
                None => return Err(self.err("invalid %YAML directive")),
            };
            directive = truncated;
            if self.has_directives_yaml {
                return Err(self.err("multiple %YAML directives"));
            }
            self.has_directives_yaml = true;
            self.handler
                .add_directive_yaml(Span::source(version.off as u32, version.len as u32));
        }
        self.has_directives = true;
        let rem = self.cur().line_contents.rem;
        // C++ starts the search at the (possibly truncated) directive length.
        let pos = {
            let s = rem.sub(directive.len);
            let p = s.first_not_of(self.src, " \t");
            if p == NPOS {
                rem.len
            } else {
                directive.len + p
            }
        };
        self.line_progressed(pos);
        let rem = self.cur().line_contents.rem;
        if rem.len > 0 && self.src[rem.off] != b'#' {
            return Err(self.err("invalid tokens after directive"));
        }
        Ok(())
    }

    /// Validate a `%YAML` directive. Returns the validated prefix (as C++
    /// does through `_set_first_strict`) and the version span.
    fn validate_directive_yaml(&self, directive: Sub) -> Option<(Sub, Sub)> {
        // first_not_of(" \t", 5)
        let version_start = {
            // first_not_of starting at index 5
            let s = directive.sub(5);
            let p = s.first_not_of(self.src, " \t");
            if p == NPOS {
                return None;
            }
            p + 5
        };
        let digits = "0123456789";
        let major_end = {
            // first_not_of(digits, version_start)
            let s = directive.sub(version_start);
            let p = s.first_not_of(self.src, digits);
            if p == NPOS { NPOS } else { p + version_start }
        };
        if major_end != NPOS && self.src[directive.off + major_end] == b'.' {
            let minor_end = {
                let s = directive.sub(major_end + 1);
                let p = s.first_not_of(self.src, digits);
                if p == NPOS {
                    directive.len
                } else {
                    p + major_end + 1
                }
            };
            return Some((
                directive.range(0, minor_end),
                directive.range(version_start, minor_end),
            ));
        }
        None
    }

    /// Validate a `%TAG` directive. Returns the validated prefix, the handle
    /// and the tag prefix.
    fn validate_directive_tag(&self, directive: Sub) -> Option<(Sub, Sub, Sub)> {
        let whitespace = " \t";
        let handle_start = {
            let s = directive.sub(4);
            let p = s.first_not_of(self.src, whitespace);
            if p == NPOS {
                return None;
            }
            p + 4
        };
        if self.src[directive.off + handle_start] != b'!' {
            return None;
        }
        let handle_end = {
            let s = directive.sub(handle_start);
            let p = s.first_of(self.src, whitespace);
            if p == NPOS {
                return None;
            }
            p + handle_start
        };
        let prefix_start = {
            let s = directive.sub(handle_end);
            let p = s.first_not_of(self.src, whitespace);
            if p == NPOS {
                return None;
            }
            p + handle_end
        };
        let prefix_end = {
            let s = directive.sub(prefix_start);
            let p = s.first_of(self.src, whitespace);
            if p == NPOS {
                directive.len
            } else {
                p + prefix_start
            }
        };
        let handle = directive.range(handle_start, handle_end);
        let prefix = directive.range(prefix_start, prefix_end);
        if is_valid_tag_handle(handle, self.src) {
            Some((directive.range(0, prefix_end), handle, prefix))
        } else {
            None
        }
    }

    fn handle_bom(&mut self) -> Result<bool, ParseError> {
        let rem = self.cur().line_contents.rem;
        if rem.len > 0 {
            let buf: &[u8] = &*self.src;
            let b = |i: usize| if i < rem.len { buf[rem.off + i] } else { 0 };
            let isascii = |c: u8| c > 0 && c <= 0x7f;
            if (b(0) == 0 && b(1) == 0 && b(2) == 0xfe && b(3) == 0xff)
                || (b(0) == 0 && b(1) == 0 && b(2) == 0 && rem.len >= 4 && isascii(b(3)))
            {
                return Err(self.err("UTF32BE not supported"));
            } else if (b(0) == 0xff && b(1) == 0xfe && b(2) == 0 && b(3) == 0)
                || (b(1) == 0 && b(2) == 0 && b(3) == 0 && rem.len >= 4 && isascii(b(0)))
            {
                return Err(self.err("UTF32LE not supported"));
            } else if (b(0) == 0xfe && b(1) == 0xff) || (b(0) == 0 && rem.len >= 2 && isascii(b(1)))
            {
                return Err(self.err("UTF16BE not supported"));
            } else if (b(0) == 0xff && b(1) == 0xfe) || (b(1) == 0 && rem.len >= 2 && isascii(b(0)))
            {
                return Err(self.err("UTF16LE not supported"));
            } else if b(0) == 0xef && b(1) == 0xbb && b(2) == 0xbf {
                self.handle_bom_enc(Encoding::Utf8)?;
                self.line_progressed(3);
                self.bom_len = 3;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn handle_bom_enc(&mut self, enc: Encoding) -> Result<(), ParseError> {
        if self.encoding == Encoding::Nobom {
            self.encoding = enc;
            Ok(())
        } else if enc != self.encoding {
            Err(self.err("byte order mark can only be set once"))
        } else {
            Ok(())
        }
    }

    // -----------------------------------------------------------------------
    // scalar filters
    // -----------------------------------------------------------------------

    fn filter_scalar_plain(&mut self, s: Sub, indentation: usize) -> Result<Span, ParseError> {
        let buf = &mut self.src[s.off..s.off + s.len];
        match filter::filter_plain_inplace(buf, s.len, s.len, indentation) {
            Ok(w) => Ok(Span::source(s.off as u32, w as u32)),
            Err(_) => Err(self.err("plain scalar filter failed")), // C++ asserts valid
        }
    }

    fn filter_scalar_squot(&mut self, s: Sub) -> Result<Span, ParseError> {
        let buf = &mut self.src[s.off..s.off + s.len];
        match filter::filter_squoted_inplace(buf, s.len, s.len) {
            Ok(w) => Ok(Span::source(s.off as u32, w as u32)),
            Err(_) => Err(self.err("squoted scalar filter failed")),
        }
    }

    fn filter_scalar_dquot(&mut self, s: Sub) -> Result<Span, ParseError> {
        let buf = &mut self.src[s.off..s.off + s.len];
        let rest = match filter::filter_dquoted_split(buf, s.len, s.len) {
            Ok(w) => return Ok(Span::source(s.off as u32, w as u32)),
            Err(filter::DquotedSplit::Error(_)) => {
                return Err(self.err("dquoted scalar filter failed"));
            }
            Err(filter::DquotedSplit::Capacity(rest)) => rest,
        };
        // The in-place pass rewrote the prefix it managed to filter, so only
        // the tail is still the original subject. Size the arena from that
        // tail and put the filtered prefix ahead of it.
        let tail_len = {
            let tail = &self.src[s.off + rest.tail..s.off + rest.end];
            match filter::filter_dquoted(tail, &mut []) {
                Ok(w) => w,
                Err(FilterError::Capacity { required }) => required,
                Err(_) => return Err(self.err("dquoted scalar filter failed")),
            }
        };
        let len = rest.prefix + tail_len;
        let dst = self.handler.alloc_arena(len).map_err(|e: CapacityError| {
            let mut err = self.err("arena capacity exceeded");
            err.capacity = Some(e);
            err
        })?;
        let start = dst.start() as usize;
        let out = {
            let arena = self.handler.arena_mut();
            let src = &self.src;
            match arena.get_mut(start..start.saturating_add(len)) {
                Some(out) => {
                    out[..rest.prefix].copy_from_slice(&src[s.off..s.off + rest.prefix]);
                    filter::filter_dquoted(
                        &src[s.off + rest.tail..s.off + rest.end],
                        &mut out[rest.prefix..],
                    )
                }
                None => return Ok(Span::arena(dst.start(), len as u32)),
            }
        };
        match out {
            Ok(w) => Ok(Span::arena(dst.start(), (rest.prefix + w) as u32)),
            Err(_) => Err(self.err("dquoted scalar filter failed")),
        }
    }

    fn filter_key_plain(
        &mut self,
        sc: ScannedScalar,
        indentation: usize,
    ) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_plain(sc.scalar, indentation)
            } else {
                self.handler.mark_key_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    fn filter_val_plain(
        &mut self,
        sc: ScannedScalar,
        indentation: usize,
    ) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_plain(sc.scalar, indentation)
            } else {
                self.handler.mark_val_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    fn filter_key_squot(&mut self, sc: ScannedScalar) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_squot(sc.scalar)
            } else {
                self.handler.mark_key_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    fn filter_val_squot(&mut self, sc: ScannedScalar) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_squot(sc.scalar)
            } else {
                self.handler.mark_val_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    fn filter_key_dquot(&mut self, sc: ScannedScalar) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_dquot(sc.scalar)
            } else {
                self.handler.mark_key_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    fn filter_val_dquot(&mut self, sc: ScannedScalar) -> Result<Span, ParseError> {
        if sc.needs_filter {
            if self.opts.scalar_filtering_enabled() {
                self.filter_scalar_dquot(sc.scalar)
            } else {
                self.handler.mark_val_scalar_unfiltered();
                Ok(source_span(sc.scalar))
            }
        } else {
            Ok(source_span(sc.scalar))
        }
    }

    /// `_filter_scalar_literal`: in-place filtering; when clip mode needs one
    /// more byte for the trailing newline the scalar shifts left by one.
    fn filter_scalar_literal(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        let len = sb.scalar.len;
        let buf = &mut self.src[sb.scalar.off..sb.scalar.off + len];
        match filter::filter_block_literal_inplace(buf, len, len, sb.indentation, sb.chomp) {
            Ok(w) => Ok(Span::source(sb.scalar.off as u32, w as u32)),
            Err(_) => {
                // C++ only allows this when a single newline is added (clip
                // mode); release-mode C++ calls the shift regardless.
                self.shift_left_add_nl(sb.scalar)
            }
        }
    }

    /// `_filter_scalar_folded`: as the literal variant.
    fn filter_scalar_folded(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        let len = sb.scalar.len;
        let buf = &mut self.src[sb.scalar.off..sb.scalar.off + len];
        match filter::filter_block_folded_inplace(buf, len, len, sb.indentation, sb.chomp) {
            Ok(w) => Ok(Span::source(sb.scalar.off as u32, w as u32)),
            Err(_) => self.shift_left_add_nl(sb.scalar),
        }
    }

    /// `_shift_left_add_nl`.
    fn shift_left_add_nl(&mut self, s: Sub) -> Result<Span, ParseError> {
        if s.off > 0 {
            // C++ asserts s is a sub of the buffer
            if s.len > 0 {
                self.src.copy_within(s.off..s.off + s.len, s.off - 1);
            }
            self.src[s.off - 1 + s.len] = b'\n';
            Ok(Span::source((s.off - 1) as u32, (s.len + 1) as u32))
        } else {
            let dst = self.handler.alloc_arena(s.len + 1).map_err(|e| {
                let mut err = self.err("arena capacity exceeded");
                err.capacity = Some(e);
                err
            })?;
            let start = dst.start() as usize;
            if let Some(out) = self
                .handler
                .arena_mut()
                .get_mut(start..start.saturating_add(s.len + 1))
            {
                out[..s.len].copy_from_slice(&self.src[s.off..s.off + s.len]);
                out[s.len] = b'\n';
            }
            Ok(Span::arena(dst.start(), (s.len + 1) as u32))
        }
    }

    fn filter_key_literal(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        if self.opts.scalar_filtering_enabled() {
            self.filter_scalar_literal(sb)
        } else {
            self.handler.mark_key_scalar_unfiltered();
            Ok(source_span(sb.scalar))
        }
    }

    fn filter_val_literal(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        if self.opts.scalar_filtering_enabled() {
            self.filter_scalar_literal(sb)
        } else {
            self.handler.mark_val_scalar_unfiltered();
            Ok(source_span(sb.scalar))
        }
    }

    fn filter_key_folded(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        if self.opts.scalar_filtering_enabled() {
            self.filter_scalar_folded(sb)
        } else {
            self.handler.mark_key_scalar_unfiltered();
            Ok(source_span(sb.scalar))
        }
    }

    fn filter_val_folded(&mut self, sb: ScannedBlock) -> Result<Span, ParseError> {
        if self.opts.scalar_filtering_enabled() {
            self.filter_scalar_folded(sb)
        } else {
            self.handler.mark_val_scalar_unfiltered();
            Ok(source_span(sb.scalar))
        }
    }

    // -----------------------------------------------------------------------
    // scalar scanners
    // -----------------------------------------------------------------------

    fn valid_flow_block_token(&self, s: Sub) -> Result<bool, ParseError> {
        // C++ asserts s.begins_with_any(":-"), no newlines.
        if s.len > 1 {
            match self.src[s.off + 1] {
                b' ' | b',' | b'}' | b']' | b'\t' => {
                    if self.src[s.off] == b':' {
                        return Ok(false);
                    }
                    return Err(self.err("invalid scalar"));
                }
                b'{' | b'[' => {
                    return Err(self.err("invalid token"));
                }
                _ => {}
            }
        } else {
            if self.src[s.off] == b'-' {
                return Err(self.err("invalid scalar"));
            }
            return Ok(false);
        }
        Ok(true)
    }

    fn valid_flow_qmrk(&self, s: Sub) -> Result<bool, ParseError> {
        // C++ asserts s[0]=='?', no newlines.
        if s.len > 1 {
            match self.src[s.off + 1] {
                b' ' | b'\t' => return Ok(false),
                b'{' | b'}' | b'[' | b']' => return Err(self.err("invalid token")),
                _ => {}
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn valid_plain_flow(&self, s: Sub) -> Result<bool, ParseError> {
        // C++ asserts !s.empty().
        match self.src[s.off] {
            b'[' | b']' | b'{' | b'}' | b'&' | b'*' | b'!' | b'|' | b'>' | b'#' | b',' => Ok(false),
            b'-' | b':' => self.valid_flow_block_token(s),
            b'?' => self.valid_flow_qmrk(s),
            _ => Ok(true),
        }
    }

    /// `_scan_scalar_plain_handle_newline`: returns whether the scalar
    /// continues after the newline.
    fn plain_newline(&mut self, s: Sub, offs: usize) -> Result<bool, ParseError> {
        if s.len > offs + 1 {
            let next_line = s.sub(offs + 1);
            let next_line_indentation = next_line.first_not_of(self.src, " ");
            if next_line_indentation != NPOS {
                let end = next_line.first_of(self.src, "\n\r");
                let next_line = next_line.first(if end == NPOS { next_line.len } else { end });
                if next_line_indentation >= self.cur().indref {
                    // larger indentation
                } else if next_line.len > 0 && next_line.triml(self.src, " ").len > 0 {
                    // smaller indentation: cannot reduce indentation here
                    let len = self.cur().line_contents.rem.len;
                    self.line_progressed(len);
                    self.line_ended();
                    self.scan_line();
                    if self.cur().line_contents.indentation != NPOS {
                        let ind = self.cur().line_contents.indentation;
                        self.line_progressed(ind);
                    }
                    return Err(self.err("cannot reduce indentation here"));
                }
                if next_line.len > 0 {
                    let fno = next_line.first_not_of(self.src, " \t");
                    if fno != NPOS {
                        match self.src[next_line.off + fno] {
                            b',' | b']' | b'#' => return Ok(false),
                            b':' => {
                                if fno + 1 == next_line.len
                                    || self.is_blck_token(next_line.sub(fno))
                                {
                                    return Ok(false);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        let len = self.cur().line_contents.rem.len;
        self.line_progressed(len);
        self.line_ended();
        self.scan_line();
        Ok(true)
    }

    fn scan_plain_seq(&mut self) -> Result<Option<ScannedScalar>, ParseError> {
        // C++ asserts RMAP/RBLCK absent, RSEQ|RSEQIMAP and RFLOW|RVAL present.
        {
            let rem = self.cur().line_contents.rem;
            if rem.len == 0 {
                return Ok(None);
            }
            if !self.valid_plain_flow(rem)? {
                return Ok(None);
            }
        }
        let s = self.buf_rem(); // the full remaining string
        let mut col = 0usize;
        let mut offs = 0usize;
        let mut needs_filter = false;
        while offs < s.len {
            let c = self.src[s.off + offs];
            match c {
                b',' | b']' => {
                    break;
                }
                b'\n' => {
                    if !self.plain_newline(s, offs)? {
                        break;
                    }
                    // C++ sets col to size_t(-1) so the loop increment
                    // makes the first character of the next line column 0.
                    col = usize::MAX;
                    needs_filter = true;
                }
                b'\r' => {
                    col = col.wrapping_sub(1);
                    needs_filter = true;
                }
                b':' => {
                    if s.len > offs + 1 {
                        let mut next = self.src[s.off + offs + 1];
                        if next == b'\r' {
                            let after = s.sub(offs + 1).triml(self.src, "\r");
                            if after.len > 0 {
                                next = self.src[after.off];
                            }
                        }
                        if next == b' ' || next == b',' || next == b'\n' || next == b']' {
                            break;
                        }
                    } else {
                        // C++ asserts s.len == offs + 1
                        self.line_progressed(col);
                        return Err(self.err("missing termination"));
                    }
                }
                b'#' => {
                    // C++ asserts offs > 0
                    if offs > 0 {
                        let prev = self.src[s.off + offs - 1];
                        if prev == b' ' {
                            break;
                        }
                    }
                }
                b'[' | b'{' | b'}' => {
                    self.line_progressed(col);
                    return Err(self.err("invalid character"));
                }
                b'-' | b'.' => {
                    if offs == 0 && self.cur().at_line_beginning() {
                        if s.len >= 3 && self.src[s.off + 1] == c && self.src[s.off + 2] == c {
                            return Err(self.err("parse error"));
                        }
                    }
                }
                _ => {}
            }
            offs += 1;
            col = col.wrapping_add(1);
        }
        self.line_progressed(col);
        let scalar = s.first(offs);
        let scalar = scalar.trimr(self.src, " ");
        Ok(Some(ScannedScalar {
            scalar,
            needs_filter,
        }))
    }

    fn scan_plain_map(&mut self) -> Result<Option<ScannedScalar>, ParseError> {
        // C++ asserts flags.
        {
            let rem = self.cur().line_contents.rem;
            if rem.len == 0 {
                return Ok(None);
            }
            if !self.valid_plain_flow(rem)? {
                return Ok(None);
            }
        }
        let s = self.buf_rem();
        let mut col = 0usize;
        let mut offs = 0usize;
        let mut needs_filter = false;
        while offs < s.len {
            let c = self.src[s.off + offs];
            match c {
                b',' | b'}' => break,
                b'\n' => {
                    if !self.plain_newline(s, offs)? {
                        break;
                    }
                    // C++ sets col to size_t(-1) so the loop increment
                    // makes the first character of the next line column 0.
                    col = usize::MAX;
                    needs_filter = true;
                }
                b'\r' => {
                    col = col.wrapping_sub(1);
                    needs_filter = true;
                }
                b':' => {
                    if s.len == offs + 1 {
                        // falls through
                    } else {
                        let next = self.src[s.off + offs + 1];
                        if next == b' '
                            || next == b','
                            || next == b'}'
                            || next == b'\n'
                            || next == b'\r'
                        {
                            break;
                        }
                    }
                }
                b'{' | b'[' => {
                    self.line_progressed(col);
                    return Err(self.err("invalid character"));
                }
                b']' => break,
                _ => {}
            }
            offs += 1;
            col = col.wrapping_add(1);
        }
        self.line_progressed(col);
        let scalar = s.first(offs);
        let scalar = scalar.trimr(self.src, " ");
        Ok(Some(ScannedScalar {
            scalar,
            needs_filter,
        }))
    }

    /// `_starts_special_json_scalar`: only lowercase `false`, `true`
    /// and `null` are recognized.
    fn starts_special_json_scalar(&self, s: Sub) -> usize {
        let bytes = &self.src[s.off..s.off + s.len];
        if bytes.starts_with(b"false") {
            5
        } else if bytes.starts_with(b"true") {
            4
        } else if bytes.starts_with(b"null") {
            4
        } else {
            0
        }
    }

    /// `_scan_scalar_seq_json`: scan one JSON sequence scalar on the current
    /// line, with the special-scalar delimiter check before the generic scan.
    fn scan_scalar_seq_json(&mut self) -> Option<ScannedScalar> {
        let s = self.cur().line_contents.rem;
        if s.len == 0 {
            return None;
        }
        match self.src[s.off] {
            b']' | b'{' | b',' => return None,
            _ => {}
        }
        let special = self.starts_special_json_scalar(s);
        if special > 0 {
            let next = if s.len > special {
                self.src[s.off + special]
            } else {
                b','
            };
            if matches!(next, b',' | b']' | b' ' | b'\n' | b'\t' | b'\r') {
                self.line_progressed(special);
                return Some(ScannedScalar {
                    scalar: s.first(special),
                    needs_filter: false,
                });
            }
            return None;
        }
        let mut i = 0;
        while i < s.len {
            match self.src[s.off + i] {
                b',' | b']' | b' ' | b'\t' => break,
                _ => i += 1,
            }
        }
        self.line_progressed(i);
        Some(ScannedScalar {
            scalar: s.first(i),
            needs_filter: false,
        })
    }

    /// `_scan_scalar_map_json`: the map variant, which additionally rejects
    /// an empty scalar.
    fn scan_scalar_map_json(&mut self) -> Option<ScannedScalar> {
        let s = self.cur().line_contents.rem;
        if s.len == 0 {
            return None;
        }
        let special = self.starts_special_json_scalar(s);
        if special > 0 {
            let next = if s.len > special {
                self.src[s.off + special]
            } else {
                b','
            };
            if matches!(next, b',' | b'}' | b' ' | b'\n' | b'\t' | b'\r') {
                self.line_progressed(special);
                return Some(ScannedScalar {
                    scalar: s.first(special),
                    needs_filter: false,
                });
            }
            return None;
        }
        let mut i = 0;
        while i < s.len {
            match self.src[s.off + i] {
                b',' | b'}' | b' ' | b'\t' => break,
                _ => i += 1,
            }
        }
        if i == 0 {
            return None;
        }
        self.line_progressed(i);
        Some(ScannedScalar {
            scalar: s.first(i),
            needs_filter: false,
        })
    }

    fn scan_scalar_plain_seq(&mut self) -> Result<Option<ScannedScalar>, ParseError> {
        let indentation = self.cur().indref + 1;
        self.scan_scalar_plain_blck(indentation)
    }

    fn scan_scalar_plain_map(&mut self) -> Result<Option<ScannedScalar>, ParseError> {
        let indentation = self.cur().indref + 1;
        self.scan_scalar_plain_blck(indentation)
    }

    fn scan_scalar_plain_unk(&mut self) -> Result<Option<ScannedScalar>, ParseError> {
        // C++ asserts RUNK|USTY.
        let indentation = self.cur().indref;
        self.scan_scalar_plain_blck(indentation)
    }

    fn scan_scalar_plain_blck(
        &mut self,
        indentation: usize,
    ) -> Result<Option<ScannedScalar>, ParseError> {
        // C++ asserts !RFLOW, !RSEQIMAP, RBLCK|RUNK|USTY.
        let s = self.cur().line_contents.rem;
        // C++ asserts !s.begins_with(' ') and s.len > 0.
        if s.len == 0 {
            return Ok(None);
        }
        match self.src[s.off] {
            b'-' => {
                if self.is_blck_token(s) || self.is_doc_begin(s) {
                    return Ok(None);
                }
            }
            b':' | b'?' => {
                if self.is_blck_token(s) {
                    return Ok(None);
                }
            }
            b'[' | b'{' | b'&' | b'*' | b'!' | b'\t' | b',' | b'%' => return Ok(None),
            b'.' => {
                if self.is_doc_end(s) {
                    return Ok(None);
                }
            }
            _ => {}
        }

        let start_offset = self.cur().pos.offset;
        let start_line = self.cur().pos.line;
        let mut needs_filter = false;
        let plain_key = self.has_any(Flags::RKEY | Flags::QMRK);
        let mut s = s;
        'outer: loop {
            let mut i = 0usize;
            while i < s.len {
                // Keys are commonly just a few bytes. Check their first word
                // directly instead of setting up SWAR to find a colon one or
                // two bytes ahead; longer keys and all values retain the scan.
                let Some(offset) = ({
                    let src: &[u8] = &self.src[..];
                    let bytes = &src[s.off + i..s.off + s.len];
                    if plain_key {
                        let prefix = bytes.len().min(8);
                        match bytes[..prefix].iter().position(|&b| b == b':' || b == b'#') {
                            Some(pos) => Some(pos),
                            None => crate::swar::find_byte2(&bytes[prefix..], b':', b'#')
                                .map(|pos| prefix + pos),
                        }
                    } else {
                        crate::swar::find_byte2(bytes, b':', b'#')
                    }
                }) else {
                    break;
                };
                i += offset;
                let curr = self.src[s.off + i];
                match curr {
                    b':' => {
                        // are there more characters?
                        if i + 1 == s.len || self.src[s.off + i + 1] == b' ' {
                            self.line_progressed(i);
                            if self.cur().pos.line == start_line {
                                break 'outer;
                            } else {
                                return Err(self.err("multiline scalars cannot be used as keys"));
                            }
                        } else {
                            let mut j = i;
                            while j + 1 < s.len && self.src[s.off + j + 1] == b':' {
                                j += 1;
                            }
                            if j > i {
                                i = j - 1;
                            }
                        }
                    }
                    b'#' => {
                        if i == 0
                            || self.src[s.off + i - 1] == b' '
                            || self.src[s.off + i - 1] == b'\t'
                        {
                            self.line_progressed(i);
                            break 'outer;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let line_len = s.len;
            self.line_progressed(line_len);
            // Probe the next line directly. peek_next_line() followed by
            // scan_line() would find its newline and indentation twice, and
            // would first search for the current newline even though its size
            // already tells us where the next line starts.
            let next_offset = {
                let c = self.cur();
                c.pos.offset + c.line_contents.full.len - c.line_contents.num_cols
            };
            let mut next_line = LineContents::default();
            next_line.reset_with_next_line(self.src, next_offset);
            let next_peeked = next_line.rem;
            let next_indentation = next_line.indentation;
            if next_indentation < indentation {
                break 'outer;
            } else if next_indentation == 0 && next_peeked.len > 0 {
                let first = self.src[next_peeked.off];
                match first {
                    b'-' => {
                        if self.is_doc_begin_token(next_peeked) {
                            break 'outer;
                        }
                    }
                    b'.' => {
                        if self.is_doc_end_token(next_peeked) {
                            break 'outer;
                        }
                    }
                    _ => {}
                }
            }
            // Commit the probed line only when the scalar continues.
            if !self.finished_file() {
                let c = self.curr();
                c.pos.offset = next_offset;
                c.pos.line += 1;
                c.pos.col = 1;
                c.line_contents = next_line;
            } else {
                break 'outer;
            }
            s = self.cur().line_contents.rem;
            needs_filter = true;
        }

        let scalar = Sub::new(start_offset, self.cur().pos.offset - start_offset);
        let scalar = scalar.trimr(self.src, " \n\r\t");
        Ok(Some(ScannedScalar {
            scalar,
            needs_filter,
        }))
    }

    /// `_scan_block`: scan a literal (`|`) or folded (`>`) block scalar,
    /// including its indentation and chomping indicators.
    ///
    /// The raw block spans whole lines (line breaks included); the style
    /// filter later strips the indentation and applies the chomping.
    fn scan_block(&mut self, indref: usize) -> Result<ScannedBlock, ParseError> {
        // C++ asserts indref != npos and rem begins with '|' or '>'.
        let s = self.cur().line_contents.rem;
        let mut chomp = Chomp::Clip; // default to clip unless + or - are used
        let mut indentation = NPOS; // find out from the content if not given
        if s.len > 1 {
            let t = s.sub(1);
            // the indicators can only be followed by whitespace, optionally
            // followed by a comment
            {
                let indicators_end = t.first_not_of(self.src, "0123456789+-");
                if indicators_end != NPOS {
                    let after = t.sub(indicators_end);
                    let trimmed = after.triml(self.src, " \t");
                    if trimmed.len > 0
                        && (self.src[trimmed.off] != b'#' || trimmed.off == after.off)
                    {
                        return Err(self.err("parse error: invalid token"));
                    }
                }
            }
            let mut t = t;
            let mut pos = t.first_of(self.src, "-+");
            if pos != NPOS {
                match self.src[t.off + pos] {
                    b'-' => chomp = Chomp::Strip,
                    b'+' => chomp = Chomp::Keep,
                    _ => {}
                }
                t = if pos == 0 { t.sub(1) } else { t.first(pos) };
            }
            // from here to the end, only digits are considered
            pos = t.first_not_of(self.src, "0123456789");
            let rest = t.first(pos);
            if !rest.is_empty() {
                if rest.len > 1 {
                    return Err(self.err("parse error: invalid indentation"));
                }
                // C++ `c4::atou` on the single digit
                let digit = self.src[rest.off];
                if !digit.is_ascii_digit() {
                    return Err(self.err("parse error: could not read indentation as decimal"));
                }
                indentation = usize::from(digit - b'0');
                if indentation == 0 {
                    return Err(self.err("parse error: null indentation"));
                }
                indentation += self.cur().indref;
            } else {
                let rest = t.triml(self.src, " \t");
                if rest.len > 0 && (self.src[rest.off] != b'#' || self.src[t.off] == b'#') {
                    return Err(self.err("parse error: invalid token"));
                }
            }
        }

        // finish the current line
        let spec_len = s.len;
        self.line_progressed(spec_len);
        let block_end = *self.cur();
        self.line_ended();
        self.scan_line();

        // start with a zero-length block, already pointing at the right place
        let start = self.cur().pos.offset;
        let mut raw_len = 0usize;

        // read every full line into the raw block. When no explicit
        // indentation was given, pick it from the first non-empty line.
        let mut num_lines = 0usize;
        let mut provisional = NPOS;
        while !self.finished_file() {
            // peek the next line, but do not advance immediately
            let lc = {
                let buf: &[u8] = &self.src[..];
                let mut lc = LineContents::default();
                lc.reset_with_next_line(buf, self.cur().pos.offset);
                lc
            };
            // evaluate termination conditions
            if indentation != NPOS {
                // stop when the line is deindented and not empty
                if lc.indentation < indentation && !lc.rem.trim(self.src, " \t").is_empty() {
                    if raw_len == 0 {
                        // The lookahead belongs to the next line; restore the
                        // end of the block indicator rather than undoing it.
                        *self.curr() = block_end;
                    }
                    break;
                } else if indentation == 0 && self.is_doc_token(lc.rem) {
                    break;
                }
            } else {
                let fns = lc.rem.first_not_of(self.src, " ");
                if fns != NPOS {
                    // non-empty line
                    if self.src[lc.full.off] == b'\t' {
                        return Err(self.err("parse error"));
                    }
                    if lc.indentation == 0 && self.is_doc_token(lc.rem) {
                        // stop: doc token before any content
                        if raw_len == 0 {
                            *self.curr() = block_end;
                        }
                        break;
                    }
                    if provisional == NPOS {
                        if lc.indentation < indref {
                            // block terminated
                            if raw_len == 0 {
                                *self.curr() = block_end;
                            }
                            break;
                        } else if lc.indentation == self.cur().indref
                            && self.has_any(Flags::RSEQ | Flags::RMAP)
                        {
                            // block terminated: reading a container
                            break;
                        }
                        // set the indentation reference from this line
                        indentation = lc.indentation;
                    } else if lc.indentation >= provisional {
                        // set the reference from the provisional indentation
                        indentation = lc.indentation;
                    } else {
                        if lc.indentation >= indref {
                            return Err(self.err(
                                "parse error: first non-empty block line should have at least the original indentation",
                            ));
                        }
                        break;
                    }
                } else {
                    // empty line
                    if provisional != NPOS {
                        if lc.rem.len >= provisional {
                            provisional = lc.rem.len;
                        }
                    } else {
                        provisional = if lc.indentation != 0 {
                            lc.indentation
                        } else {
                            usize::from(self.has_any(Flags::RSEQ | Flags::RVAL))
                        };
                        if provisional == NPOS {
                            provisional = if lc.rem.len != 0 {
                                lc.rem.len
                            } else {
                                usize::from(self.has_any(Flags::RSEQ | Flags::RVAL))
                            };
                        }
                        if provisional < indref {
                            provisional = indref;
                        }
                    }
                }
            }
            // advance now that we know the block scalar continues
            self.curr().line_contents = lc;
            raw_len += lc.full.len;
            let rem_len = lc.rem.len;
            self.line_progressed(rem_len);
            self.line_ended();
            num_lines += 1;
        }

        if indentation == NPOS {
            indentation = provisional;
        }
        if num_lines != 0 {
            self.line_ended_undo();
        }
        Ok(ScannedBlock {
            scalar: Sub::new(start, raw_len),
            indentation,
            chomp,
        })
    }

    /// `_line_ended_undo`: step back over a line end.
    fn line_ended_undo(&mut self) {
        // C++ asserts pos.col == 1, pos.line > 0, and offset >= delta
        let c = self.curr();
        let delta = c.line_contents.full.len - c.line_contents.num_cols;
        c.pos.offset -= delta;
        c.pos.line -= 1;
        c.pos.col = c.line_contents.num_cols + 1;
        // don't forget to undo also the changes to the remainder of the line
        c.line_contents.rem = Sub::new(c.pos.offset, 0);
    }

    fn scan_scalar_squot(&mut self) -> Result<ScannedScalar, ParseError> {
        // C++ asserts _buf_rem begins with '\''.
        self.line_progressed(1); // advance over the opening quote
        let s = self.buf_rem(); // from after the opening quote to the end of file
        let mut needs_filter = false;
        loop {
            if self.finished_file() {
                return Err(self.err("reached end of file while looking for closing quote"));
            }
            let line = self.cur().line_contents.rem;
            if self.cur().at_line_beginning() && self.is_doc_token(line) {
                return Err(self.err("token can not appear at line begin"));
            }
            // Scan the line with a single bounds check for the whole slice.
            let (scan, filter) = {
                let src: &[u8] = &self.src[..];
                scan_squot_line(&src[line.off..line.off + line.len])
            };
            needs_filter |= filter;
            if let QuotedScan::Closed(i) = scan {
                self.line_progressed(i + 1);
                let pos = i + (line.off - s.off);
                let scalar = s.first(pos);
                return Ok(ScannedScalar {
                    scalar,
                    needs_filter,
                });
            }
            needs_filter = true;
            let len = line.len;
            self.line_progressed(len);
            self.line_ended();
            self.scan_line();
            self.check_quoted_newline()?;
        }
    }

    fn scan_scalar_dquot(&mut self) -> Result<ScannedScalar, ParseError> {
        // C++ asserts _buf_rem begins with '"'.
        self.line_progressed(1); // advance over the opening quote
        let s = self.buf_rem();
        let mut needs_filter = false;
        loop {
            if self.finished_file() {
                return Err(self.err("reached end of file while looking for closing quote"));
            }
            let rem = self.cur().line_contents.rem;
            if self.cur().at_line_beginning() && self.is_doc_token(rem) {
                return Err(self.err("token can not appear at line begin"));
            }
            // Scan the line with a single bounds check for the whole slice.
            let (scan, filter) = {
                let src: &[u8] = &self.src[..];
                scan_dquot_line(&src[rem.off..rem.off + rem.len])
            };
            needs_filter |= filter;
            if let QuotedScan::Closed(i) = scan {
                self.line_progressed(i + 1);
                let pos = i + (rem.off - s.off);
                let scalar = s.first(pos);
                return Ok(ScannedScalar {
                    scalar,
                    needs_filter,
                });
            }
            // leading whitespace also needs filtering
            needs_filter = true;
            let len = rem.len;
            self.line_progressed(len);
            self.line_ended();
            self.scan_line();
            self.check_quoted_newline()?;
        }
    }
    // -----------------------------------------------------------------------
    // flow containers
    // -----------------------------------------------------------------------

    fn end_flow_container(
        &mut self,
        orig_indent: usize,
        multiline: bool,
    ) -> Result<(), ParseError> {
        // called AFTER ending the flow container: now in the parent scope
        if self.has_all(Flags::RMAP | Flags::RBLCK)
            && self.has_none(Flags::RKCL | Flags::RVAL | Flags::RNXT)
        {
            if multiline {
                return Err(self.err("multiline key is invalid"));
            }
            if !self.maybe_scan_following_colon() {
                return Err(self.err("could not find ':' colon after key"));
            }
            self.addrem_flags(Flags::RVAL, Flags::RKEY | Flags::RKCL | Flags::RNXT);
        } else if self.has_none(Flags::RFLOW) {
            if self.has_any(Flags::RUNK | Flags::RSEQ | Flags::RKCL)
                && self.maybe_scan_following_colon()
            {
                if multiline {
                    return Err(self.err("multiline key is invalid"));
                }
                self.flow_was_key(orig_indent)?;
            }
        } else if self.has_any(Flags::RSEQ) {
            self.mark_seqflow_val_end();
        }
        self.maybe_skip_whitespace_tokens();
        Ok(())
    }

    fn flow_was_key(&mut self, orig_indent: usize) -> Result<(), ParseError> {
        self.handler.graft_map_key_block()?;
        self.addrem_flags(
            Flags::RMAP | Flags::RVAL | Flags::RBLCK,
            Flags::RKCL | Flags::RSEQ | Flags::RUNK,
        );
        self.set_indentation(orig_indent);
        self.maybe_skip_whitespace_tokens();
        Ok(())
    }

    fn end_map_flow(&mut self) -> Result<(), ParseError> {
        let multiline = self.parent_ref().pos.line < self.cur().pos.line;
        let orig_indent = self.cur().indref;
        self.handler.end_map_flow(
            multiline && self.opts.detect_flow_ml_enabled(),
            self.opts.flow_ml_style_bits(),
        );
        self.end_flow_container(orig_indent, multiline)
    }

    fn end_seq_flow(&mut self) -> Result<(), ParseError> {
        let multiline = self.parent_ref().pos.line < self.cur().pos.line;
        let orig_indent = self.cur().indref;
        self.handler.end_seq_flow(
            multiline && self.opts.detect_flow_ml_enabled(),
            self.opts.flow_ml_style_bits(),
        );
        self.end_flow_container(orig_indent, multiline)
    }

    /// The common tail of the flow handlers: on a finished line, advance to
    /// the next line; at EOF, report the missing terminator.
    fn flow_again(&mut self, errmsg: &'static str) -> Result<(), ParseError> {
        if self.finished_line() {
            if !self.finished_file() {
                self.line_ended();
                self.scan_line();
            } else {
                return Err(self.err(errmsg));
            }
        }
        Ok(())
    }

    /// `_handle_seq_imap`: the implicit-map element of a flow sequence, e.g.
    /// `[a: b, c: d]`. The map events are retrofitted by the handler.
    fn handle_seq_imap(&mut self) -> Result<(), ParseError> {
        loop {
            // C++ asserts RSEQIMAP, !RKEY, one of RVAL|RNXT|QMRK|RKCL, and
            // that the stack has at least three entries.
            self.handle_flow_skip_whitespace();
            if self.cur().line_contents.rem.len == 0 {
                self.flow_again("parse error")?;
                continue;
            }
            if self.has_any(Flags::RVAL) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_squoted(filtered);
                        self.end_map_flow()?;
                        return Ok(());
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.end_map_flow()?;
                        return Ok(());
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_map()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_val_plain(sc, indref)?;
                            self.annotate_val()?;
                            self.handler.set_val_scalar_plain(filtered);
                            self.end_map_flow()?;
                            return Ok(());
                        }
                        match first {
                            b'[' => {
                                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                self.annotate_val()?;
                                self.handler.begin_seq_val_flow()?;
                                self.addrem_flags(Flags::RVAL, Flags::RNXT | Flags::RSEQIMAP);
                                let ind = self.parent_ref().indref;
                                self.set_indentation(ind);
                                self.line_progressed(1);
                                return Ok(());
                            }
                            b'{' => {
                                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                self.annotate_val()?;
                                self.handler.begin_map_val_flow()?;
                                self.addrem_flags(
                                    Flags::RMAP | Flags::RKEY,
                                    Flags::RSEQ | Flags::RVAL | Flags::RSEQIMAP | Flags::RNXT,
                                );
                                let ind = self.parent_ref().indref;
                                self.set_indentation(ind);
                                self.line_progressed(1);
                                return Ok(());
                            }
                            b',' | b']' => {
                                // finish without a value
                                self.annotate_val()?;
                                self.handler.set_val_empty();
                                self.end_map_flow()?;
                                return Ok(());
                            }
                            b'*' => {
                                let r = self.scan_ref_seq();
                                self.handle_valref(r)?;
                                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            }
                            b'&' => {
                                let a = self.scan_anchor();
                                self.add_annotation_basic(false, a)?;
                            }
                            b'!' => {
                                let t = self.scan_tag()?;
                                self.add_annotation_basic(true, t)?;
                            }
                            _ => return Err(self.err("parse error")),
                        }
                    }
                }
            } else if self.has_any(Flags::RNXT) {
                let first = self.src[self.cur().line_contents.rem.off];
                if first == b',' || first == b']' {
                    // we may get here because a map or a seq started and we
                    // return later
                    self.end_map_flow()?;
                    return Ok(());
                }
                return Err(self.err("parse error"));
            } else if self.has_any(Flags::QMRK) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_key_squot(sc)?;
                        self.handler.set_key_scalar_squoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::QMRK);
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_key_dquot(sc)?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::QMRK);
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_map()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_key_plain(sc, indref)?;
                            self.handler.set_key_scalar_plain(filtered);
                            self.addrem_flags(Flags::RKCL, Flags::QMRK);
                        } else {
                            match first {
                                b'[' => {
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                    self.handler.begin_seq_key_flow()?;
                                    self.addrem_flags(
                                        Flags::RSEQ | Flags::RVAL,
                                        Flags::RKCL | Flags::RSEQIMAP,
                                    );
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b'{' => {
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                    self.handler.begin_map_key_flow()?;
                                    self.addrem_flags(
                                        Flags::RMAP | Flags::RKEY,
                                        Flags::RSEQ | Flags::RKCL | Flags::RSEQIMAP,
                                    );
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b',' | b']' => {
                                    // finish without a key
                                    self.handler.set_key_empty();
                                    self.handler.set_val_empty();
                                    self.end_map_flow()?;
                                    return Ok(());
                                }
                                b'&' => {
                                    let a = self.scan_anchor();
                                    self.handler.set_key_anchor(a);
                                }
                                b'*' => {
                                    let r = self.scan_ref_seq();
                                    self.handle_keyref(r)?;
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                }
                                _ => return Err(self.err("parse error")),
                            }
                        }
                    }
                }
            } else if self.has_any(Flags::RKCL) {
                let first = self.src[self.cur().line_contents.rem.off];
                if first == b':' {
                    self.addrem_flags(Flags::RVAL, Flags::RKCL);
                    self.line_progressed(1);
                } else if first == b',' || first == b']' {
                    // finish without a value
                    self.handler.set_val_empty();
                    self.end_map_flow()?;
                    return Ok(());
                } else {
                    return Err(self.err("parse error"));
                }
            } else {
                return Err(self.err("parse error"));
            }
        }
    }

    fn handle_seq_flow(&mut self) -> Result<(), ParseError> {
        loop {
            // C++ asserts flags; indref != npos.
            if self.cur().at_line_beginning() {
                self.handle_flow_line_beginning()?;
            }
            self.handle_flow_skip_whitespace();
            if self.cur().line_contents.rem.len == 0 {
                self.flow_again("missing terminating ]")?;
                continue;
            }

            if self.has_any(Flags::RVAL) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_squoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.mark_seqflow_val_end();
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.mark_seqflow_val_end();
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_seq()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_val_plain(sc, indref)?;
                            self.annotate_val()?;
                            self.handler.set_val_scalar_plain(filtered);
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            self.mark_seqflow_val_end();
                        } else {
                            match first {
                                b'[' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.annotate_val()?;
                                    self.handler.begin_seq_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(Flags::RVAL, Flags::RNXT);
                                    self.line_progressed(1);
                                }
                                b'{' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.annotate_val()?;
                                    self.handler.begin_map_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(
                                        Flags::RMAP | Flags::RKEY,
                                        Flags::RSEQ | Flags::RVAL | Flags::RNXT,
                                    );
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b']' => {
                                    if self.pending_anchors.num_entries
                                        | self.pending_tags.num_entries
                                        != 0
                                    {
                                        self.annotate_val()?;
                                        self.handler.set_val_empty();
                                    }
                                    self.line_progressed(1);
                                    self.end_seq_flow()?;
                                    return Ok(());
                                }
                                b'*' => {
                                    let r = self.scan_ref_seq();
                                    self.handle_valref(r)?;
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                }
                                b'&' => {
                                    let a = self.scan_anchor();
                                    self.add_annotation_basic(false, a)?;
                                }
                                b'!' => {
                                    let t = self.scan_tag()?;
                                    self.add_annotation_basic(true, t)?;
                                }
                                b':' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.handler.begin_map_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.annotate_key()?;
                                    self.handler.set_key_empty();
                                    self.addrem_flags(
                                        Flags::RSEQIMAP | Flags::RVAL,
                                        Flags::RSEQ | Flags::RNXT,
                                    );
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b'?' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.handler.begin_map_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(
                                        Flags::RSEQIMAP | Flags::QMRK,
                                        Flags::RSEQ | Flags::RNXT,
                                    );
                                    self.line_progressed(1);
                                    self.maybe_skip_whitespace_tokens();
                                    return Ok(());
                                }
                                b',' => {
                                    if self.pending_anchors.num_entries > 0
                                        || self.pending_tags.num_entries > 0
                                    {
                                        self.annotate_val()?;
                                        self.handler.set_val_empty();
                                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                        self.mark_seqflow_val_end();
                                    } else {
                                        return Err(self.err("parse error"));
                                    }
                                }
                                _ => return Err(self.err("parse error")),
                            }
                        }
                    }
                }
            } else {
                // RNXT
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b',' => {
                        self.addrem_flags(Flags::RVAL, Flags::RNXT);
                        self.handler.add_sibling()?;
                        self.line_progressed(1);
                        if self.cur().line_contents.rem.len > 0
                            && self.src[self.cur().line_contents.rem.off] == b'#'
                        {
                            return Err(self.err("parse error: invalid comment after comma"));
                        }
                        self.mark_seqflow_val_end();
                    }
                    b']' => {
                        self.line_progressed(1);
                        self.end_seq_flow()?;
                        return Ok(());
                    }
                    b':' => {
                        if self.prev_val_end != NPOS && self.cur().pos.line == self.prev_val_end {
                            self.handler.graft_map_key_flow()?;
                            let ind = self.parent_ref().indref;
                            self.set_indentation(ind);
                            self.line_progressed(1);
                            self.addrem_flags(Flags::RSEQIMAP | Flags::RVAL, Flags::RNXT);
                            return Ok(());
                        } else {
                            return Err(self.err("parse error"));
                        }
                    }
                    _ => return Err(self.err("parse error")),
                }
            }
            self.flow_again("missing terminating ]")?;
        }
    }

    fn handle_map_flow(&mut self) -> Result<(), ParseError> {
        loop {
            // C++ asserts flags.
            if self.cur().at_line_beginning() {
                self.handle_flow_line_beginning()?;
            }
            self.handle_flow_skip_whitespace();
            if self.cur().line_contents.rem.len == 0 {
                self.flow_again("missing terminating }")?;
                continue;
            }

            if self.has_any(Flags::RKEY) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_key_squot(sc)?;
                        self.annotate_key()?;
                        self.handler.set_key_scalar_squoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::RKEY | Flags::QMRK);
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_key_dquot(sc)?;
                        self.annotate_key()?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::RKEY | Flags::QMRK);
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_map()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_key_plain(sc, indref)?;
                            self.annotate_key()?;
                            self.handler.set_key_scalar_plain(filtered);
                            self.addrem_flags(Flags::RKCL, Flags::RKEY | Flags::QMRK);
                        } else {
                            match first {
                                b'?' => {
                                    self.annotate_key()?;
                                    self.addrem_flags(Flags::QMRK, Flags::RKEY);
                                    self.line_progressed(1);
                                    self.maybe_skip_whitespace_tokens();
                                }
                                b':' => {
                                    self.annotate_key()?;
                                    self.handler.set_key_empty();
                                    self.addrem_flags(Flags::RVAL, Flags::RKEY | Flags::QMRK);
                                    self.line_progressed(1);
                                    self.maybe_skip_whitespace_tokens();
                                }
                                b',' => {
                                    if !self.annotate_unexpected_rkey()? {
                                        return Err(self.err("unexpected comma"));
                                    }
                                    self.addrem_flags(Flags::RNXT, Flags::RKEY | Flags::QMRK);
                                }
                                b'}' => {
                                    let _ = self.annotate_unexpected_rkey()?;
                                    self.line_progressed(1);
                                    self.end_map_flow()?;
                                    return Ok(());
                                }
                                b'&' => {
                                    let a = self.scan_anchor();
                                    self.add_annotation_basic(false, a)?;
                                }
                                b'!' => {
                                    let t = self.scan_tag()?;
                                    self.add_annotation_basic(true, t)?;
                                }
                                b'*' => {
                                    let r = self.scan_ref_map();
                                    self.handle_keyref(r)?;
                                    self.addrem_flags(Flags::RKCL, Flags::RKEY);
                                }
                                b'[' => {
                                    self.annotate_key()?;
                                    self.addrem_flags(Flags::RKCL, Flags::RKEY);
                                    self.handler.begin_seq_key_flow()?;
                                    self.addrem_flags(
                                        Flags::RSEQ | Flags::RVAL,
                                        Flags::RMAP | Flags::RKCL,
                                    );
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b'{' => {
                                    self.annotate_key()?;
                                    self.addrem_flags(Flags::RKCL, Flags::RKEY);
                                    self.handler.begin_map_key_flow()?;
                                    self.addrem_flags(Flags::RKEY, Flags::RVAL | Flags::RKCL);
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.line_progressed(1);
                                }
                                _ => return Err(self.err("parse error")),
                            }
                        }
                    }
                }
            } else if self.has_any(Flags::RKCL) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b':' => {
                        self.addrem_flags(Flags::RVAL, Flags::RKCL);
                        self.line_progressed(1);
                    }
                    b'}' => {
                        self.addrem_flags(Flags::RVAL, Flags::RKCL);
                        self.handler.set_val_empty();
                        self.line_progressed(1);
                        self.end_map_flow()?;
                        return Ok(());
                    }
                    b',' => {
                        self.handler.set_val_empty();
                        self.handler.add_sibling()?;
                        self.addrem_flags(Flags::RKEY, Flags::RKCL);
                        self.line_progressed(1);
                        if self.cur().line_contents.rem.len > 0
                            && self.src[self.cur().line_contents.rem.off] == b'#'
                        {
                            return Err(self.err("parse error: invalid comment after comma"));
                        }
                    }
                    _ => return Err(self.err("parse error")),
                }
            } else if self.has_any(Flags::RVAL) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_squoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.annotate_val()?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_map()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_val_plain(sc, indref)?;
                            self.annotate_val()?;
                            self.handler.set_val_scalar_plain(filtered);
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        } else {
                            match first {
                                b'[' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.annotate_val()?;
                                    self.handler.begin_seq_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(
                                        Flags::RSEQ | Flags::RVAL,
                                        Flags::RMAP | Flags::RNXT,
                                    );
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b'{' => {
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                    self.annotate_val()?;
                                    self.handler.begin_map_val_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(Flags::RKEY, Flags::RNXT);
                                    self.line_progressed(1);
                                }
                                b'}' => {
                                    self.annotate_val()?;
                                    self.handler.set_val_empty();
                                    self.line_progressed(1);
                                    self.end_map_flow()?;
                                    return Ok(());
                                }
                                b',' => {
                                    self.annotate_val()?;
                                    self.handler.set_val_empty();
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                }
                                b'*' => {
                                    let r = self.scan_ref_map();
                                    self.handle_valref(r)?;
                                    self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                }
                                b'&' => {
                                    let a = self.scan_anchor();
                                    self.add_annotation_basic(false, a)?;
                                }
                                b'!' => {
                                    let t = self.scan_tag()?;
                                    self.add_annotation_basic(true, t)?;
                                }
                                _ => return Err(self.err("parse error")),
                            }
                        }
                    }
                }
            } else if self.has_any(Flags::RNXT) {
                let rem = self.cur().line_contents.rem;
                if rem.begins_with(self.src, ",") {
                    self.handler.add_sibling()?;
                    self.addrem_flags(Flags::RKEY, Flags::RNXT);
                    self.line_progressed(1);
                    if self.cur().line_contents.rem.len > 0
                        && self.src[self.cur().line_contents.rem.off] == b'#'
                    {
                        return Err(self.err("parse error: invalid comment after comma"));
                    }
                } else if rem.begins_with(self.src, "}") {
                    self.line_progressed(1);
                    self.end_map_flow()?;
                    return Ok(());
                } else {
                    return Err(self.err("parse error"));
                }
            } else if self.has_any(Flags::QMRK) {
                let first = self.src[self.cur().line_contents.rem.off];
                match first {
                    b'\'' => {
                        let sc = self.scan_scalar_squot()?;
                        let filtered = self.filter_key_squot(sc)?;
                        self.annotate_key()?;
                        self.handler.set_key_scalar_squoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::QMRK);
                    }
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_key_dquot(sc)?;
                        self.annotate_key()?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::QMRK);
                    }
                    _ => {
                        if let Some(sc) = self.scan_plain_map()? {
                            let indref = self.cur().indref;
                            let filtered = self.filter_key_plain(sc, indref)?;
                            self.annotate_key()?;
                            self.handler.set_key_scalar_plain(filtered);
                            self.addrem_flags(Flags::RKCL, Flags::QMRK);
                        } else {
                            match first {
                                b':' => {
                                    self.annotate_key()?;
                                    self.handler.set_key_empty();
                                    self.addrem_flags(Flags::RVAL, Flags::QMRK);
                                    self.line_progressed(1);
                                    self.maybe_skip_whitespace_tokens();
                                }
                                b'}' => {
                                    self.annotate_key()?;
                                    self.handler.set_key_empty();
                                    self.handler.set_val_empty();
                                    self.end_map_flow()?;
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b',' => {
                                    self.annotate_key()?;
                                    self.handler.set_key_empty();
                                    self.handler.set_val_empty();
                                    self.addrem_flags(Flags::RNXT, Flags::QMRK);
                                }
                                b'&' => {
                                    let a = self.scan_anchor();
                                    self.add_annotation_basic(false, a)?;
                                }
                                b'*' => {
                                    let r = self.scan_ref_map();
                                    self.handle_keyref(r)?;
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                }
                                b'[' => {
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                    self.annotate_key()?;
                                    self.handler.begin_seq_key_flow()?;
                                    self.addrem_flags(
                                        Flags::RSEQ | Flags::RVAL,
                                        Flags::RMAP | Flags::RKCL,
                                    );
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.line_progressed(1);
                                    return Ok(());
                                }
                                b'{' => {
                                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                                    self.annotate_key()?;
                                    self.handler.begin_map_key_flow()?;
                                    let ind = self.parent_ref().indref;
                                    self.set_indentation(ind);
                                    self.addrem_flags(Flags::RKEY, Flags::RKCL);
                                    self.line_progressed(1);
                                }
                                b'!' => {
                                    let t = self.scan_tag()?;
                                    self.add_annotation_basic(true, t)?;
                                }
                                _ => return Err(self.err("parse error")),
                            }
                        }
                    }
                }
            }
            self.flow_again("missing terminating }")?;
        }
    }

    // -----------------------------------------------------------------------
    // JSON handlers
    // -----------------------------------------------------------------------

    fn handle_seq_json(&mut self) -> Result<(), ParseError> {
        loop {
            self.handle_flow_skip_whitespace();
            if self.cur().line_contents.rem.len == 0 {
                self.flow_again("missing terminating ]")?;
                continue;
            }
            let first = self.src[self.cur().line_contents.rem.off];
            if self.has_any(Flags::RVAL) {
                match first {
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                    b'[' => {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.handler.begin_seq_val_flow()?;
                        self.addrem_flags(Flags::RVAL, Flags::RNXT);
                        self.line_progressed(1);
                    }
                    b'{' => {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.handler.begin_map_val_flow()?;
                        self.addrem_flags(
                            Flags::RMAP | Flags::RKEY,
                            Flags::RSEQ | Flags::RVAL | Flags::RNXT,
                        );
                        self.line_progressed(1);
                        return Ok(());
                    }
                    b']' => {
                        self.rem_flags(Flags::RSEQ);
                        self.end_seq_flow()?;
                        self.line_progressed(1);
                        return Ok(());
                    }
                    _ => {
                        let Some(sc) = self.scan_scalar_seq_json() else {
                            return Err(self.err("parse error"));
                        };
                        let indref = self.cur().indref;
                        let filtered = self.filter_val_plain(sc, indref)?;
                        self.handler.set_val_scalar_plain(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                }
            } else {
                match first {
                    b',' => {
                        self.addrem_flags(Flags::RVAL, Flags::RNXT);
                        self.handler.add_sibling()?;
                        self.line_progressed(1);
                    }
                    b']' => {
                        self.end_seq_flow()?;
                        self.line_progressed(1);
                        return Ok(());
                    }
                    _ => return Err(self.err("parse error")),
                }
            }
            self.flow_again("missing terminating ]")?;
        }
    }

    fn handle_map_json(&mut self) -> Result<(), ParseError> {
        loop {
            self.handle_flow_skip_whitespace();
            if self.cur().line_contents.rem.len == 0 {
                self.flow_again("missing terminating }")?;
                continue;
            }
            let first = self.src[self.cur().line_contents.rem.off];
            if self.has_any(Flags::RKEY) {
                match first {
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_key_dquot(sc)?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RKCL, Flags::RKEY);
                    }
                    b'}' => {
                        self.end_map_flow()?;
                        self.line_progressed(1);
                        return Ok(());
                    }
                    _ => return Err(self.err("parse error")),
                }
            } else if self.has_any(Flags::RVAL) {
                match first {
                    b'"' => {
                        let sc = self.scan_scalar_dquot()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                    b'[' => {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.handler.begin_seq_val_flow()?;
                        let ind = self.parent_ref().indref;
                        self.set_indentation(ind);
                        self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RNXT);
                        self.line_progressed(1);
                        return Ok(());
                    }
                    b'{' => {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.handler.begin_map_val_flow()?;
                        let ind = self.parent_ref().indref;
                        self.set_indentation(ind);
                        self.addrem_flags(Flags::RKEY, Flags::RNXT);
                        self.line_progressed(1);
                    }
                    _ => {
                        let Some(sc) = self.scan_scalar_map_json() else {
                            return Err(self.err("parse error"));
                        };
                        let indref = self.cur().indref;
                        let filtered = self.filter_val_plain(sc, indref)?;
                        self.handler.set_val_scalar_plain(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    }
                }
            } else if self.has_any(Flags::RKCL) {
                if first == b':' {
                    self.addrem_flags(Flags::RVAL, Flags::RKCL);
                    self.line_progressed(1);
                } else {
                    return Err(self.err("parse error"));
                }
            } else if self.has_any(Flags::RNXT) {
                match first {
                    b',' => {
                        self.handler.add_sibling()?;
                        self.addrem_flags(Flags::RKEY, Flags::RNXT);
                        self.line_progressed(1);
                    }
                    b'}' => {
                        self.end_map_flow()?;
                        self.line_progressed(1);
                        return Ok(());
                    }
                    _ => return Err(self.err("parse error")),
                }
            } else {
                return Err(self.err("internal error"));
            }
            self.flow_again("missing terminating }")?;
        }
    }

    fn handle_unk_json(&mut self) -> Result<(), ParseError> {
        self.maybe_skip_comment()?;
        let rem = self.cur().line_contents.rem;
        if rem.len == 0 {
            return Ok(());
        }
        let pos = rem.first_not_of(self.src, " \t");
        if pos != 0 {
            let pos = if pos == NPOS { rem.len } else { pos };
            self.line_progressed(pos);
            if self.cur().line_contents.rem.len == 0 {
                return Ok(());
            }
        }
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        if first == b'[' {
            self.check_trailing_doc_token()?;
            self.maybe_begin_doc()?;
            self.handler.begin_seq_val_flow()?;
            self.addrem_flags(
                Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                Flags::RUNK | Flags::RTOP | Flags::RDOC,
            );
            let ind = self.cur().line_contents.current_col_of(rem);
            self.set_indentation(ind);
            self.doc_empty = false;
            self.line_progressed(1);
        } else if first == b'{' {
            self.check_trailing_doc_token()?;
            self.maybe_begin_doc()?;
            self.handler.begin_map_val_flow()?;
            self.addrem_flags(
                Flags::RMAP | Flags::RFLOW | Flags::RKEY,
                Flags::RVAL | Flags::RTOP | Flags::RUNK | Flags::RDOC,
            );
            let ind = self.cur().line_contents.current_col_of(rem);
            self.set_indentation(ind);
            self.doc_empty = false;
            self.line_progressed(1);
        } else if self.handle_bom()? {
            // JSON mode does not record the BOM line.
        } else {
            self.maybe_skip_whitespace_tokens();
            let s = self.cur().line_contents.rem;
            if s.len == 0 {
                return Ok(());
            }
            let startindent = self.cur().line_contents.indentation;
            match self.src[s.off] {
                b'"' => {
                    self.check_trailing_doc_token()?;
                    self.maybe_begin_doc()?;
                    self.add_flags(Flags::RDOC);
                    self.doc_empty = false;
                    let sc = self.scan_scalar_dquot()?;
                    let filtered = self.filter_val_dquot(sc)?;
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        self.handler.set_val_scalar_dquoted(filtered);
                    } else {
                        return Err(self.err("parse error"));
                    }
                }
                _ => {
                    if let Some(sc) = self.scan_scalar_plain_unk()? {
                        self.check_trailing_doc_token()?;
                        self.maybe_begin_doc()?;
                        self.add_flags(Flags::RDOC);
                        self.doc_empty = false;
                        if !self.maybe_scan_following_colon() {
                            self.annotate_val()?;
                            let filtered = self.filter_val_plain(sc, startindent)?;
                            self.handler.set_val_scalar_plain(filtered);
                        } else {
                            return Err(self.err("parse error"));
                        }
                    } else {
                        return Err(self.err("parse error"));
                    }
                }
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // _handle_unk
    // -----------------------------------------------------------------------

    fn handle_unk_begin_doc(&mut self) -> Result<(), ParseError> {
        self.check_trailing_doc_token()?;
        self.maybe_begin_doc()?;
        self.add_flags(Flags::RDOC);
        self.doc_empty = false;
        Ok(())
    }

    fn annotation_token(&self, ann: Annotation) -> Sub {
        let span = ann.span;
        let off = span.start() as usize;
        let is_tag = span.origin() != Origin::Source
            || (!span.is_empty() && matches!(self.src[off], b'!' | b'<'));
        if is_tag {
            Sub::new(ann.orig.start() as usize, ann.orig.len() as usize)
        } else {
            Sub::new(off - 1, span.len() as usize + 1)
        }
    }

    /// Skip pending annotations which occur in the token soup to the left of
    /// an implicit key (`_handle_unk_get_first_non_pending_token_pos`).
    fn first_non_pending_token(&self, s: Sub, realindent: &mut usize) -> Result<usize, ParseError> {
        let line = self.cur().pos.line;
        let mut same = [None, None];
        let mut total = 0;
        for pending in [&self.pending_anchors, &self.pending_tags] {
            for ann in &pending.annotations[..pending.num_entries] {
                if ann.line == line && total < NUMANNOT {
                    same[total] = Some(*ann);
                    total += 1;
                }
            }
        }
        let mut pos = s.first_not_of(self.src, " \t");
        if pos == NPOS {
            pos = s.len;
        }
        if total == 0 {
            *realindent = pos;
            return Ok(pos);
        }
        let mut first = self.annotation_token(same[0].unwrap_or_default());
        if total > 1 {
            let second = self.annotation_token(same[1].unwrap_or_default());
            if first.off > second.off {
                first = second;
                same[1] = same[0];
            }
        }
        *realindent = pos;
        pos += first.len;
        if total > 1 {
            let second = self.annotation_token(same[1].unwrap_or_default());
            let rem = s.sub(pos);
            let more = rem.first_not_of(self.src, " \t");
            if more == NPOS {
                return Err(self.err("parse error"));
            }
            pos += more + second.len;
        }
        Ok(pos)
    }

    fn check_left_tokens(
        &mut self,
        mut realindent: usize,
        col: usize,
        skip_annotations: bool,
    ) -> Result<usize, ParseError> {
        // C++ asserts col >= 1 and col >= bom_len.
        let col = col - 1;
        let full = self.cur().line_contents.full;
        let s = full.range(self.bom_len, col);
        let pos = if skip_annotations {
            self.first_non_pending_token(s, &mut realindent)?
        } else {
            0
        };
        let firstns = {
            let p = s.sub(pos).first_not_of(self.src, " ");
            if p == NPOS { s.len } else { pos + p }
        };
        if self.bom_len + firstns != col {
            return Err(self.err("parse error"));
        }
        if !skip_annotations {
            realindent = firstns;
        }
        Ok(realindent)
    }

    fn handle_unk(&mut self) -> Result<(), ParseError> {
        // C++ asserts !RNXT|RSEQ|RMAP and RTOP.
        self.maybe_skipchars(b' ');
        self.maybe_skip_comment()?;

        if self.cur().line_contents.rem.len == 0 {
            return Ok(());
        }

        if self.cur().line_contents.indentation == 0
            && (self.cur().at_line_beginning()
                || (self.bom_len != 0 && self.cur().pos.line == self.bom_line))
        {
            if self.handle_bom()? {
                self.bom_line = self.cur().pos.line;
                return Ok(());
            }
            let first = self.src[self.cur().line_contents.rem.off];
            if first == b'-' {
                if self.is_doc_begin_token(self.cur().line_contents.rem) {
                    self.maybe_end_doc()?;
                    self.begin2_doc_expl()?;
                    self.set_indentation(0);
                    self.addrem_flags(Flags::RDOC | Flags::RUNK, Flags::NDOC);
                    self.line_progressed(3);
                    self.maybe_skip_whitespace_tokens();
                    return Ok(());
                }
            } else if first == b'.' {
                if self.is_doc_end_token(self.cur().line_contents.rem) {
                    if self.has_any(Flags::RDOC) {
                        self.end2_doc_expl()?;
                    }
                    self.addrem_flags(Flags::NDOC | Flags::RUNK | Flags::SDDN, Flags::RDOC);
                    self.line_progressed(3);
                    self.maybe_skip_whitespace_tokens();
                    self.check_doc_end_tokens()?;
                    return Ok(());
                }
            } else if first == b'%' {
                if self.has_any(Flags::RDOC) || (!self.doc_empty && self.has_none(Flags::NDOC)) {
                    return Err(self.err("need document footer before directives"));
                }
                let rem = self.cur().line_contents.rem;
                self.handle_directive(rem)?;
                return Ok(());
            }
        }

        // no else-if!

        let mut startindent = self.cur().line_contents.indentation;
        let mut remindent = self
            .cur()
            .line_contents
            .current_col_of(self.cur().line_contents.rem);
        if self.bom_len != 0 {
            if self.cur().pos.line == self.bom_line {
                remindent -= self.bom_len;
            } else {
                self.bom_len = 0;
            }
        }

        let startcol = self.skip_leading_ws();
        let first = self.src[self.cur().line_contents.rem.off];

        if first == b'[' {
            self.handle_unk_begin_doc()?;
            if !self.annotations_require_key_container() {
                self.annotate_val()?;
                self.handler.begin_seq_val_flow()?;
                self.addrem_flags(
                    Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                    Flags::RUNK | Flags::RTOP | Flags::RDOC,
                );
                self.set_indentation(0);
            } else {
                self.annotate_map_start(self.cur().pos.line)?;
                self.handler.begin_map_val_block()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RKEY,
                    Flags::RUNK | Flags::RTOP | Flags::RDOC,
                );
                let line = self.cur().pos.line;
                self.annotate_map_after(remindent, line)?;
                self.handler.begin_seq_key_flow()?;
                self.addrem_flags(
                    Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                    Flags::RMAP | Flags::RBLCK | Flags::RKEY,
                );
                self.set_indentation(0);
            }
            self.line_progressed(1);
        } else if first == b'{' {
            self.handle_unk_begin_doc()?;
            if !self.annotations_require_key_container() {
                self.annotate_val()?;
                self.handler.begin_map_val_flow()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RFLOW | Flags::RKEY,
                    Flags::RVAL | Flags::RTOP | Flags::RUNK | Flags::RDOC,
                );
                self.set_indentation(0);
            } else {
                self.annotate_map_start(self.cur().pos.line)?;
                self.handler.begin_map_val_block()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RKEY,
                    Flags::RUNK | Flags::RTOP | Flags::RDOC,
                );
                let line = self.cur().pos.line;
                self.annotate_map_after(remindent, line)?;
                self.handler.begin_map_key_flow()?;
                self.addrem_flags(Flags::RMAP | Flags::RFLOW, Flags::RBLCK);
                self.set_indentation(0);
            }
            self.line_progressed(1);
        } else if first == b'-' && self.is_blck_token(self.cur().line_contents.rem) {
            if !self.cur().at_first_token() {
                let col = self.cur().pos.col;
                startindent = self.check_left_tokens(startindent, col, false)?;
            }
            self.handle_unk_begin_doc()?;
            self.annotate_val()?;
            self.handler.begin_seq_val_block()?;
            self.addrem_flags(
                Flags::RSEQ | Flags::RBLCK | Flags::RVAL,
                Flags::RNXT | Flags::RTOP | Flags::RUNK | Flags::RDOC,
            );
            self.set_indentation(startindent);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
        } else if first == b'?' && self.is_blck_token(self.cur().line_contents.rem) {
            if !self.cur().at_first_token() {
                let col = self.cur().pos.col;
                startindent = self.check_left_tokens(startindent, col, false)?;
            }
            let endcol = self.cur().pos.offset;
            self.check_leading_tabs(startcol, endcol)?;
            self.handle_unk_begin_doc()?;
            self.annotate_val()?;
            self.handler.begin_map_val_block()?;
            self.addrem_flags(
                Flags::RMAP | Flags::RBLCK | Flags::QMRK,
                Flags::RKEY | Flags::RVAL | Flags::RTOP | Flags::RUNK | Flags::RDOC,
            );
            self.set_indentation(startindent);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            if self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RKCL);
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skipchars(b' ');
            }
        } else if first == b':' && self.is_blck_token(self.cur().line_contents.rem) {
            if !self.doc_empty
                && self.pending_anchors.num_entries | self.pending_tags.num_entries == 0
            {
                return Err(self.err("block colon cannot occur on a new line unless ? is used"));
            }
            if !self.cur().at_first_token() {
                let col = self.cur().pos.col;
                startindent = self.check_left_tokens(startindent, col, true)?;
            }
            let endcol = self.cur().pos.offset;
            self.check_leading_tabs(startcol, endcol)?;
            let startline = self.cur().pos.line;
            self.handle_unk_begin_doc()?;
            self.annotate_map_start(startline)?;
            self.handle_colon()?;
            self.handler.begin_map_val_block()?;
            self.annotate_map_after(startindent, startline)?;
            self.handler.set_key_empty();
            self.set_indentation(startindent);
            self.addrem_flags(
                Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                Flags::RTOP | Flags::RUNK | Flags::RDOC,
            );
            self.line_progressed(1);
            self.maybe_skip_whitespace_tokens();
        } else if first == b'&' {
            let anchor = self.scan_anchor();
            let line = self.cur().pos.line;
            self.handle_unk_begin_doc()?;
            self.add_annotation(false, anchor, remindent, line, Span::source(0, 0))?;
            self.set_indentation(0);
        } else if first == b'*' {
            let r = self.scan_ref_map();
            self.handle_unk_begin_doc()?;
            if !self.maybe_scan_following_colon() {
                self.handle_valref(r)?;
            } else {
                let endcol = self.cur().pos.offset;
                self.check_leading_tabs(startcol, endcol)?;
                let startline = self.cur().pos.line;
                self.annotate_map_start(startline)?;
                self.handler.begin_map_val_block()?;
                self.handle_keyref(r)?;
                self.maybe_skip_whitespace_tokens();
                self.set_indentation(0);
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                    Flags::RTOP | Flags::RUNK | Flags::RDOC,
                );
            }
        } else if first == b'!' {
            let (tag, orig) = self.scan_tag_orig()?;
            self.handle_unk_begin_doc()?;
            let indentation = self
                .cur()
                .line_contents
                .current_col_of(self.cur().line_contents.rem);
            let line = self.cur().pos.line;
            self.add_annotation(true, tag, indentation, line, orig)?;
        } else {
            // C++ asserts !SSCL.
            let startscalar = self.cur().pos.offset;
            let startline = self.cur().pos.line;
            match first {
                b'|' => {
                    self.handle_unk_begin_doc()?;
                    let sb = self.scan_block(startindent)?;
                    self.annotate_val()?;
                    let filtered = self.filter_val_literal(sb)?;
                    self.handler.set_val_scalar_literal(filtered);
                }
                b'>' => {
                    self.handle_unk_begin_doc()?;
                    let sb = self.scan_block(startindent)?;
                    self.annotate_val()?;
                    let filtered = self.filter_val_folded(sb)?;
                    self.handler.set_val_scalar_folded(filtered);
                }
                b'\'' => {
                    self.handle_unk_begin_doc()?;
                    let firsttoken = self.cur().at_first_token();
                    let col = self.cur().pos.col;
                    let sc = self.scan_scalar_squot()?;
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.handler.set_val_scalar_squoted(filtered);
                    } else {
                        if self.cur().pos.line > startline {
                            return Err(self.err("multiline key"));
                        }
                        if !firsttoken {
                            startindent = self.check_left_tokens(startindent, col, true)?;
                        }
                        self.beginmap(startindent, startline, startcol, startscalar)?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.handler.set_key_scalar_squoted(filtered);
                        self.after_beginmap(startindent);
                    }
                }
                b'"' => {
                    self.handle_unk_begin_doc()?;
                    let firsttoken = self.cur().at_first_token();
                    let col = self.cur().pos.col;
                    let sc = self.scan_scalar_dquot()?;
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.handler.set_val_scalar_dquoted(filtered);
                    } else {
                        if self.cur().pos.line > startline {
                            return Err(self.err("multiline key"));
                        }
                        if !firsttoken {
                            startindent = self.check_left_tokens(startindent, col, true)?;
                        }
                        self.beginmap(startindent, startline, startcol, startscalar)?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.after_beginmap(startindent);
                    }
                }
                _ => {
                    let firsttoken = self.cur().at_first_token();
                    let col = self.cur().pos.col;
                    if let Some(sc) = self.scan_scalar_plain_unk()? {
                        self.handle_unk_begin_doc()?;
                        if !self.maybe_scan_following_colon() {
                            self.annotate_val()?;
                            let filtered = self.filter_val_plain(sc, startindent)?;
                            self.handler.set_val_scalar_plain(filtered);
                        } else {
                            // C++ asserts pos.line == startline
                            if !firsttoken {
                                startindent = self.check_left_tokens(startindent, col, true)?;
                            }
                            self.beginmap(startindent, startline, startcol, startscalar)?;
                            let filtered = self.filter_val_plain(sc, startindent)?;
                            self.handler.set_key_scalar_plain(filtered);
                            self.after_beginmap(startindent);
                        }
                    } else {
                        return Err(self.err("parse error"));
                    }
                }
            }
        }

        if self.bom_len != 0 && self.has_none(Flags::RUNK) {
            if self.cur().pos.line != self.bom_line || self.cur().line_contents.rem.len == 0 {
                self.bom_len = 0;
            }
        }
        Ok(())
    }

    fn beginmap(
        &mut self,
        startindent: usize,
        startline: usize,
        startcol: usize,
        startscalar: usize,
    ) -> Result<(), ParseError> {
        if self.cur().pos.line > startline {
            return Err(self.err("multiline scalars cannot be used as implicit keys"));
        }
        self.check_leading_tabs(startcol, startscalar)?;
        self.annotate_map_start(startline)?;
        self.handle_colon()?;
        self.handler.begin_map_val_block()?;
        self.annotate_map_after(startindent, startline)?;
        Ok(())
    }

    fn after_beginmap(&mut self, startindent: usize) {
        self.maybe_skip_whitespace_tokens();
        self.set_indentation(startindent);
        self.addrem_flags(
            Flags::RMAP | Flags::RBLCK | Flags::RVAL,
            Flags::RTOP | Flags::RUNK | Flags::RDOC,
        );
    }

    // -----------------------------------------------------------------------
    // block containers
    // -----------------------------------------------------------------------

    fn handle_seq_block(&mut self) -> Result<(), ParseError> {
        loop {
            'step: {
                self.maybe_skip_comment_strict()?;
                if self.cur().line_contents.rem.len == 0 {
                    break 'step;
                }

                if self.has_any(Flags::RVAL) {
                    if self.cur().at_line_beginning() {
                        if self.cur().indentation_ge_extra() {
                            let ind = self.cur().line_contents.indentation;
                            self.line_progressed(ind);
                            if self.cur().line_contents.rem.len == 0 {
                                break 'step;
                            }
                        } else if self.cur().indentation_lt_extra() {
                            if self.cur().indentation_eq() {
                                self.annotate_val()?;
                                self.handler.set_val_empty();
                                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                                break 'step;
                            }
                            self.indentation_pop_from_seq()?;
                            return Ok(());
                        } else if self.cur().line_contents.indentation == NPOS {
                            let len = self.cur().line_contents.rem.len;
                            self.line_progressed(len);
                            break 'step;
                        }
                    }

                    let startmark = self.skip_leading_ws();
                    if startmark == NPOS {
                        break 'step;
                    }
                    let tabmark = self.cur().pos.offset;
                    let rem = self.cur().line_contents.rem;
                    let first = self.src[rem.off];
                    let startline = self.cur().pos.line;
                    let startindent = self.cur().line_contents.current_col() - self.bom_len;
                    if first == b'\'' {
                        let sc = self.scan_scalar_squot()?;
                        if !self.maybe_scan_following_colon() {
                            self.annotate_val()?;
                            let filtered = self.filter_val_squot(sc)?;
                            self.handler.set_val_scalar_squoted(filtered);
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        } else {
                            let endmark = self.cur().pos.offset;
                            self.check_leading_tabs(startmark, endmark)?;
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            self.annotate_map_start(startline)?;
                            self.handle_colon()?;
                            self.handler.begin_map_val_block()?;
                            self.annotate_map_after(startindent, startline)?;
                            let filtered = self.filter_key_squot(sc)?;
                            self.handler.set_key_scalar_squoted(filtered);
                            self.addrem_flags(Flags::RMAP | Flags::RVAL, Flags::RSEQ | Flags::RNXT);
                            self.maybe_skip_whitespace_tokens();
                            return Ok(());
                        }
                    } else if first == b'"' {
                        let sc = self.scan_scalar_dquot()?;
                        if !self.maybe_scan_following_colon() {
                            self.annotate_val()?;
                            let filtered = self.filter_val_dquot(sc)?;
                            self.handler.set_val_scalar_dquoted(filtered);
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        } else {
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            let endmark = self.cur().pos.offset;
                            self.check_leading_tabs(startmark, endmark)?;
                            self.annotate_map_start(startline)?;
                            self.handle_colon()?;
                            self.handler.begin_map_val_block()?;
                            self.annotate_map_after(startindent, startline)?;
                            let filtered = self.filter_key_dquot(sc)?;
                            self.handler.set_key_scalar_dquoted(filtered);
                            self.addrem_flags(Flags::RMAP | Flags::RVAL, Flags::RSEQ | Flags::RNXT);
                            self.maybe_skip_whitespace_tokens();
                            return Ok(());
                        }
                    } else if first == b'|' {
                        let ind = self.cur().indref + 1;
                        let sb = self.scan_block(ind)?;
                        self.annotate_val()?;
                        let filtered = self.filter_val_literal(sb)?;
                        self.handler.set_val_scalar_literal(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    } else if first == b'>' {
                        let ind = self.cur().indref + 1;
                        let sb = self.scan_block(ind)?;
                        self.annotate_val()?;
                        let filtered = self.filter_val_folded(sb)?;
                        self.handler.set_val_scalar_folded(filtered);
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                    } else if let Some(sc) = self.scan_scalar_plain_seq()? {
                        if !self.maybe_scan_following_colon() {
                            self.annotate_val()?;
                            let ind = self.cur().indref;
                            let filtered = self.filter_val_plain(sc, ind)?;
                            self.handler.set_val_scalar_plain(filtered);
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        } else {
                            self.check_leading_tabs(startmark, tabmark)?;
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            self.annotate_map_start(startline)?;
                            self.handle_colon()?;
                            self.handler.begin_map_val_block()?;
                            self.annotate_map_after(startindent, startline)?;
                            let ind = self.cur().indref;
                            let filtered = self.filter_key_plain(sc, ind)?;
                            self.handler.set_key_scalar_plain(filtered);
                            self.addrem_flags(Flags::RMAP | Flags::RVAL, Flags::RSEQ | Flags::RNXT);
                            self.maybe_skip_whitespace_tokens();
                            return Ok(());
                        }
                    } else if first == b'[' {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.annotate_val()?;
                        self.handler.begin_seq_val_flow()?;
                        self.addrem_flags(Flags::RFLOW | Flags::RVAL, Flags::RBLCK | Flags::RNXT);
                        self.line_progressed(1);
                        let ind = self.parent_ref().indref + 1;
                        self.set_indentation(ind);
                        return Ok(());
                    } else if first == b'{' {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.annotate_val()?;
                        self.handler.begin_map_val_flow()?;
                        self.addrem_flags(
                            Flags::RMAP | Flags::RKEY | Flags::RFLOW,
                            Flags::RBLCK | Flags::RSEQ | Flags::RVAL | Flags::RNXT,
                        );
                        self.line_progressed(1);
                        let ind = self.parent_ref().indref + 1;
                        self.set_indentation(ind);
                        return Ok(());
                    } else if first == b'-' {
                        let endmark = self.cur().pos.offset;
                        self.check_leading_tabs(startmark, endmark)?;
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.annotate_val()?;
                        self.handler.begin_seq_val_block()?;
                        self.addrem_flags(Flags::RVAL, Flags::RNXT);
                        self.set_indentation(startindent);
                        self.line_progressed(1);
                    } else if first == b':' {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.annotate_map_start(startline)?;
                        self.handle_colon()?;
                        self.handler.begin_map_val_block()?;
                        self.annotate_map_after(startindent, startline)?;
                        self.handler.set_key_empty();
                        self.addrem_flags(Flags::RMAP | Flags::RVAL, Flags::RSEQ | Flags::RNXT);
                        self.line_progressed(1);
                        self.maybe_skip_whitespace_tokens();
                        return Ok(());
                    } else if first == b'&' {
                        let anchor = self.scan_anchor();
                        self.add_annotation(
                            false,
                            anchor,
                            startindent,
                            startline,
                            Span::source(0, 0),
                        )?;
                    } else if first == b'*' {
                        let reference = self.scan_ref_seq();
                        if !self.maybe_scan_following_colon() {
                            self.handle_valref(reference)?;
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        } else {
                            self.addrem_flags(Flags::RNXT, Flags::RVAL);
                            self.annotate_map_start(startline)?;
                            self.handler.begin_map_val_block()?;
                            self.annotate_map_after(startindent, startline)?;
                            self.handle_keyref(reference)?;
                            self.addrem_flags(Flags::RMAP | Flags::RVAL, Flags::RSEQ | Flags::RNXT);
                            self.set_indentation(startindent);
                            self.maybe_skip_whitespace_tokens();
                            return Ok(());
                        }
                    } else if first == b'!' {
                        let tag = self.scan_tag()?;
                        self.add_annotation(true, tag, startindent, startline, Span::source(0, 0))?;
                    } else if first == b'?' {
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        self.handler.begin_map_val_block()?;
                        self.addrem_flags(Flags::RMAP | Flags::QMRK, Flags::RSEQ | Flags::RNXT);
                        self.set_indentation(startindent);
                        self.line_progressed(1);
                        self.maybe_skipchars(b' ');
                        if self.maybe_blck_seq(self.cur().line_contents.rem) {
                            self.addrem_flags(Flags::RKCL, Flags::QMRK);
                            self.handler.begin_seq_key_block()?;
                            self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RKCL);
                            self.save_indentation();
                            self.line_progressed(1);
                            self.maybe_skipchars(b' ');
                        }
                        return Ok(());
                    } else {
                        return Err(self.err("parse error"));
                    }
                } else {
                    if self.cur().at_line_beginning() {
                        if self.cur().indentation_ge() {
                            let ind = self.cur().indref;
                            self.line_progressed(ind);
                            if self.cur().line_contents.rem.len == 0 {
                                break 'step;
                            }
                        } else if self.cur().indentation_lt() {
                            self.indentation_pop_from_seq()?;
                            if self.has_all(Flags::RSEQ | Flags::RBLCK) {
                                let ind = self.cur().line_contents.indentation;
                                self.line_progressed(ind);
                                if self.cur().line_contents.rem.len == 0 {
                                    break 'step;
                                }
                            } else {
                                return Ok(());
                            }
                        } else if self.cur().line_contents.indentation == NPOS {
                            let len = self.cur().line_contents.rem.len;
                            self.line_progressed(len);
                            if self.cur().line_contents.rem.len == 0 {
                                break 'step;
                            }
                        }
                    } else {
                        let rem = self.cur().line_contents.rem;
                        if !rem.begins_with_any(self.src, " \t") {
                            return Err(self.err("parse error"));
                        }
                        self.skipchars(" \t");
                        if self.cur().line_contents.rem.len == 0 {
                            break 'step;
                        }
                    }

                    let rem = self.cur().line_contents.rem;
                    let first = self.src[rem.off];
                    if first == b'-' {
                        if self.cur().indref > 0
                            || self.cur().line_contents.indentation > 0
                            || !self.is_doc_begin_token(rem)
                        {
                            if !self.maybe_blck_seq(rem) {
                                return Err(self.err("parse error"));
                            }
                            self.addrem_flags(Flags::RVAL, Flags::RNXT);
                            self.handler.add_sibling()?;
                            self.line_progressed(1);
                        } else {
                            self.start_doc_suddenly()?;
                            self.line_progressed(3);
                            self.maybe_skip_whitespace_tokens();
                            return Ok(());
                        }
                    } else if first == b':' {
                        if self.handler.stack().len() > 1
                            && self.parent_ref().flags.has_any(Flags::RMAP)
                        {
                            self.handler.end_seq_block();
                            return Ok(());
                        }
                        return Err(self.err("parse error"));
                    } else if first == b'.' {
                        if !self.is_doc_end_token(rem) {
                            return Err(self.err("parse error"));
                        }
                        self.end_doc_suddenly()?;
                        self.line_progressed(3);
                        self.maybe_skip_whitespace_tokens();
                        self.check_doc_end_tokens()?;
                        return Ok(());
                    } else {
                        let indentless = self.handler.stack().len() > 1 && {
                            let parent = self.parent_ref();
                            parent.flags.has_all(Flags::RMAP | Flags::RBLCK)
                                && self.cur().indref == parent.indref
                        };
                        if indentless {
                            let popto = self.handler.stack().len() - 2;
                            self.handle_indentation_pop(popto)?;
                            self.handler.add_sibling()?;
                            self.addrem_flags(Flags::RKEY, Flags::RNXT);
                            return Ok(());
                        }
                        if first == b'\t' {
                            let pos = rem.first_not_of(self.src, "\t");
                            if pos == NPOS {
                                self.line_progressed(rem.len);
                                break 'step;
                            }
                        }
                        return Err(self.err("parse error"));
                    }
                }
            }

            if self.finished_line() {
                self.bom_len = 0;
                self.line_ended();
                self.scan_line();
                if self.finished_file() {
                    self.end_seq_blck()?;
                    return Ok(());
                }
            }
        }
    }
    /// `_handle_map_block`: the block-map state machine.
    ///
    /// The C++ original is a `goto` machine with the states `RKEY` -> `RVAL`
    /// -> `RNXT` and `QMRK` -> `RKCL` -> `RVAL` -> `RNXT`. Here the
    /// `mapblck_again` edge is the loop head and `mapblck_finish` is an early
    /// return to the main parse loop.
    fn handle_map_block(&mut self) -> Result<(), ParseError> {
        loop {
            let step = {
                let rem = self.cur().line_contents.rem;
                if rem.len > 0 {
                    let first = self.src[rem.off];
                    if first == b' ' || first == b'\t' || first == b'#' {
                        self.maybe_skip_comment()?;
                    }
                }
                if self.cur().line_contents.rem.len == 0 {
                    MapStep::Again
                } else if self.has_any(Flags::RKEY) {
                    self.map_block_key()?
                } else if self.has_any(Flags::RVAL) {
                    self.map_block_val()?
                } else if self.has_any(Flags::RNXT) {
                    self.map_block_next()?
                } else if self.has_any(Flags::QMRK) {
                    self.map_block_qmrk()?
                } else if self.has_any(Flags::RKCL) {
                    self.map_block_rkcl()?
                } else {
                    MapStep::Again
                }
            };
            if matches!(step, MapStep::Finish) {
                return Ok(());
            }
            // mapblck_again:
            if self.finished_line() {
                self.line_ended();
                self.scan_line();
                if self.finished_file() {
                    self.end_map_blck()?;
                    return Ok(());
                }
            }
        }
    }

    /// The `RKEY` state of `_handle_map_block`.
    fn map_block_key(&mut self) -> Result<MapStep, ParseError> {
        // handle indentation
        if self.cur().at_line_beginning() {
            if self.cur().indentation_eq() {
                let ind = self.cur().indref;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else if self.cur().indentation_lt() {
                self.indentation_pop_from_map()?;
                let ind = self.cur().line_contents.indentation;
                self.line_progressed(ind);
                if self.has_all(Flags::RMAP | Flags::RBLCK) {
                    if self.cur().line_contents.rem.len == 0 {
                        return Ok(MapStep::Again);
                    }
                } else {
                    return Ok(MapStep::Finish);
                }
            } else {
                return Err(self.err("invalid indentation"));
            }
        }
        // now handle the tokens
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        let startline = self.cur().pos.line;
        let startindent = self.cur().line_contents.current_col();
        if first == b'\'' {
            let sc = self.scan_scalar_squot()?;
            // C++ filters the key through the *value* filter here.
            let filtered = self.filter_val_squot(sc)?;
            self.annotate_key()?;
            self.handler.set_key_scalar_squoted(filtered);
            self.addrem_flags(Flags::RVAL, Flags::RKEY);
            if !self.maybe_scan_following_colon() {
                return Err(self.err("could not find ':' colon after key"));
            }
            self.handle_colon()?;
            self.maybe_skip_whitespace_tokens();
        } else if first == b'"' {
            let sc = self.scan_scalar_dquot()?;
            // C++ filters the key through the *value* filter here.
            let filtered = self.filter_val_dquot(sc)?;
            self.annotate_key()?;
            self.handler.set_key_scalar_dquoted(filtered);
            self.addrem_flags(Flags::RVAL, Flags::RKEY);
            if !self.maybe_scan_following_colon() {
                return Err(self.err("could not find ':' colon after key"));
            }
            self.handle_colon()?;
            self.maybe_skip_whitespace_tokens();
        } else if first == b'|' || first == b'>' {
            return self.map_block_key_cold(first, rem, startindent, startline);
        } else if let Some(sc) = self.scan_scalar_plain_map()? {
            let ind = self.cur().indref;
            let filtered = self.filter_val_plain(sc, ind)?;
            self.annotate_key()?;
            self.handler.set_key_scalar_plain(filtered);
            self.addrem_flags(Flags::RVAL, Flags::RKEY);
            if !self.maybe_scan_following_colon() {
                return Err(self.err("could not find ':' colon after key"));
            }
            self.handle_colon()?;
            self.maybe_skip_whitespace_tokens();
        } else {
            return self.map_block_key_cold(first, rem, startindent, startline);
        }
        Ok(MapStep::Again)
    }

    /// Rare `RKEY` tokens, kept out of the inlined scalar-key fast paths.
    #[cold]
    #[inline(never)]
    fn map_block_key_cold(
        &mut self,
        first: u8,
        rem: Sub,
        startindent: usize,
        startline: usize,
    ) -> Result<MapStep, ParseError> {
        if first == b'|' {
            return Err(self.err("block map: literal keys must be enclosed in '?'"));
        } else if first == b'>' {
            return Err(self.err("block map: folded keys must be enclosed in '?'"));
        } else if first == b'?' {
            self.addrem_flags(Flags::QMRK, Flags::RKEY);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            if self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RKCL);
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skipchars(b' ');
                return Ok(MapStep::Finish);
            }
            return Ok(MapStep::Again);
        } else if first == b':' {
            self.annotate_key()?;
            self.handler.set_key_empty();
            self.addrem_flags(Flags::RVAL, Flags::RKEY);
            self.line_progressed(1);
            self.handle_colon()?;
            self.maybe_skip_whitespace_tokens();
        } else if first == b'*' {
            let reference = self.scan_ref_map();
            self.handle_keyref(reference)?;
            self.addrem_flags(Flags::RVAL, Flags::RKEY);
            if !self.maybe_scan_following_colon() {
                return Err(self.err("could not find ':' colon after key"));
            }
            self.handle_colon()?;
            self.maybe_skip_whitespace_tokens();
        } else if first == b'&' {
            let anchor = self.scan_anchor();
            self.add_annotation(false, anchor, startindent, startline, Span::source(0, 0))?;
        } else if first == b'!' {
            let tag = self.scan_tag()?;
            self.add_annotation(true, tag, startindent, startline, Span::source(0, 0))?;
        } else if first == b'[' {
            self.annotate_key()?;
            self.handler.begin_seq_key_flow()?;
            self.addrem_flags(
                Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                Flags::RKEY | Flags::RMAP | Flags::RBLCK,
            );
            self.line_progressed(1);
            self.set_indentation(startindent);
            return Ok(MapStep::Finish);
        } else if first == b'{' {
            self.annotate_key()?;
            self.handler.begin_map_key_flow()?;
            self.addrem_flags(Flags::RFLOW | Flags::RKEY, Flags::RBLCK);
            self.line_progressed(1);
            self.set_indentation(startindent);
            return Ok(MapStep::Finish);
        } else if first == b'-' {
            if self.cur().line_contents.indentation == 0 && self.is_doc_begin_token(rem) {
                self.start_doc_suddenly()?;
                self.line_progressed(3);
                self.maybe_skip_whitespace_tokens();
                return Ok(MapStep::Finish);
            }
            return Err(self.err("parse error"));
        } else if first == b'.' {
            if self.cur().line_contents.indentation == 0 && self.is_doc_end_token(rem) {
                self.end_doc_suddenly()?;
                self.line_progressed(3);
                self.maybe_skip_whitespace_tokens();
                self.check_doc_end_tokens()?;
                return Ok(MapStep::Finish);
            }
            return Err(self.err("parse error"));
        } else {
            return Err(self.err("parse error"));
        }
        Ok(MapStep::Again)
    }

    /// The `RVAL` state of `_handle_map_block`.
    fn map_block_val(&mut self) -> Result<MapStep, ParseError> {
        // handle indentation
        if self.cur().at_line_beginning() {
            self.curr().more_indented = false;
            if self.cur().indentation_eq_extra() {
                let ind = self.cur().indref + 1;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else if self.cur().indentation_gt_extra() {
                self.curr().more_indented = true;
                let ind = self.cur().line_contents.indentation;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else if self.cur().indentation_lt_extra() {
                if self.cur().indentation_eq() {
                    // watch out for indentless seqs
                    let ind = self.cur().line_contents.indentation;
                    let rem = self.cur().line_contents.rem.sub(ind);
                    if !self.maybe_blck_seq(rem) {
                        self.annotate_val()?;
                        self.handler.set_val_empty();
                        self.addrem_flags(Flags::RNXT, Flags::RVAL);
                        return Ok(MapStep::Again);
                    }
                } else {
                    self.indentation_pop_from_map()?;
                    if self.has_all(Flags::RMAP | Flags::RBLCK) {
                        let ind = self.cur().line_contents.indentation;
                        self.line_progressed(ind);
                        if self.has_any(Flags::RNXT) {
                            self.handler.add_sibling()?;
                            self.addrem_flags(Flags::RKEY, Flags::RNXT);
                        }
                        return Ok(MapStep::Again);
                    }
                    return Ok(MapStep::Finish);
                }
            }
        }
        let startcol = self.skip_leading_ws();
        if startcol == NPOS {
            // whitespace only
            return Ok(MapStep::Again);
        }
        let tabmark = self.cur().pos.offset;
        // now handle the tokens
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        let startline = self.cur().pos.line;
        let startindent = self.cur().line_contents.current_col();
        if first == b'\'' {
            let sc = self.scan_scalar_squot()?;
            if !self.maybe_scan_following_colon() {
                self.annotate_val()?;
                let filtered = self.filter_val_squot(sc)?;
                self.handler.set_val_scalar_squoted(filtered);
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
            } else {
                let endmark = self.cur().pos.offset;
                self.check_leading_tabs(startcol, endmark)?;
                self.annotate_map_start(startline)?;
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                self.handle_colon()?;
                self.handler.begin_map_val_block()?;
                self.annotate_map_after(startindent, startline)?;
                let filtered = self.filter_key_squot(sc)?;
                self.handler.set_key_scalar_squoted(filtered);
                self.maybe_skip_whitespace_tokens();
                self.addrem_flags(Flags::RVAL, Flags::RNXT);
            }
        } else if first == b'"' {
            let sc = self.scan_scalar_dquot()?;
            if !self.maybe_scan_following_colon() {
                self.annotate_val()?;
                let filtered = self.filter_val_dquot(sc)?;
                self.handler.set_val_scalar_dquoted(filtered);
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
            } else {
                let endmark = self.cur().pos.offset;
                self.check_leading_tabs(startcol, endmark)?;
                self.annotate_map_start(startline)?;
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                self.handle_colon()?;
                self.handler.begin_map_val_block()?;
                self.annotate_map_after(startindent, startline)?;
                let filtered = self.filter_key_dquot(sc)?;
                self.handler.set_key_scalar_dquoted(filtered);
                self.maybe_skip_whitespace_tokens();
                self.addrem_flags(Flags::RVAL, Flags::RNXT);
            }
        } else if first == b'|' {
            let ind = self.cur().indref + 1;
            let sb = self.scan_block(ind)?;
            self.annotate_val()?;
            let filtered = self.filter_val_literal(sb)?;
            self.handler.set_val_scalar_literal(filtered);
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
        } else if first == b'>' {
            let ind = self.cur().indref + 1;
            let sb = self.scan_block(ind)?;
            self.annotate_val()?;
            let filtered = self.filter_val_folded(sb)?;
            self.handler.set_val_scalar_folded(filtered);
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
        } else if let Some(sc) = self.scan_scalar_plain_map()? {
            if !self.maybe_scan_following_colon() {
                self.annotate_val()?;
                let ind = self.cur().indref;
                let filtered = self.filter_val_plain(sc, ind)?;
                self.handler.set_val_scalar_plain(filtered);
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
            } else {
                self.check_leading_tabs(startcol, tabmark)?;
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                self.annotate_map_start(startline)?;
                self.handle_colon()?;
                self.handler.begin_map_val_block()?;
                self.annotate_map_after(startindent, startline)?;
                let ind = self.cur().indref;
                let filtered = self.filter_key_plain(sc, ind)?;
                self.handler.set_key_scalar_plain(filtered);
                self.maybe_skip_whitespace_tokens();
                self.addrem_flags(Flags::RVAL, Flags::RNXT);
            }
        } else if first == b'-' && self.maybe_blck_seq(rem) {
            if !self.cur().at_first_token() {
                return Err(self.err("parse error"));
            }
            let endmark = self.cur().pos.offset;
            self.check_leading_tabs(startcol, endmark)?;
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
            self.annotate_val()?;
            self.handler.begin_seq_val_block()?;
            self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RNXT);
            self.set_indentation(startindent);
            self.line_progressed(1);
            self.maybe_skip_whitespace_tokens();
            return Ok(MapStep::Finish);
        } else {
            return self.map_block_val_cold(first, startindent, startline);
        }
        Ok(MapStep::Again)
    }

    /// Rare `RVAL` tokens, kept out of the inlined scalar-value fast paths.
    #[cold]
    #[inline(never)]
    fn map_block_val_cold(
        &mut self,
        first: u8,
        startindent: usize,
        startline: usize,
    ) -> Result<MapStep, ParseError> {
        if first == b'[' {
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
            self.annotate_val()?;
            self.handler.begin_seq_val_flow()?;
            self.addrem_flags(
                Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                Flags::RMAP | Flags::RBLCK | Flags::RNXT,
            );
            let ind = self.parent_ref().indref + 1;
            self.set_indentation(ind);
            self.line_progressed(1);
            return Ok(MapStep::Finish);
        } else if first == b'{' {
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
            self.annotate_val()?;
            self.handler.begin_map_val_flow()?;
            self.addrem_flags(
                Flags::RKEY | Flags::RFLOW,
                Flags::RBLCK | Flags::RVAL | Flags::RNXT,
            );
            self.curr().scalar_col = self.cur().line_contents.indentation;
            let ind = self.parent_ref().indref + 1;
            self.set_indentation(ind);
            self.line_progressed(1);
            return Ok(MapStep::Finish);
        } else if first == b'*' {
            let reference = self.scan_ref_map();
            if self.maybe_scan_following_colon() {
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
                self.annotate_val()?;
                self.handler.begin_map_val_block()?;
                self.handle_keyref(reference)?;
                self.set_indentation(startindent);
                self.addrem_flags(Flags::RVAL, Flags::RNXT);
            } else {
                self.handle_valref(reference)?;
                self.addrem_flags(Flags::RNXT, Flags::RVAL);
            }
            self.maybe_skip_whitespace_tokens();
        } else if first == b'&' {
            let anchor = self.scan_anchor();
            self.add_annotation(false, anchor, startindent, startline, Span::source(0, 0))?;
        } else if first == b'!' {
            let tag = self.scan_tag()?;
            self.add_annotation(true, tag, startindent, startline, Span::source(0, 0))?;
        } else if first == b'?' {
            if !self.cur().at_first_token() {
                return Err(self.err("parse error"));
            }
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
            self.annotate_val()?;
            self.handler.begin_map_val_block()?;
            self.addrem_flags(Flags::QMRK, Flags::RNXT);
            self.set_indentation(startindent);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            if self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RKCL);
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skipchars(b' ');
                return Ok(MapStep::Finish);
            }
            return Ok(MapStep::Again);
        } else if first == b':' {
            self.addrem_flags(Flags::RNXT, Flags::RVAL);
            self.annotate_map_start(startline)?;
            self.handle_colon()?;
            self.handler.begin_map_val_block()?;
            self.annotate_map_after(startindent, startline)?;
            self.handler.set_key_empty();
            self.addrem_flags(Flags::RVAL, Flags::RNXT);
            self.line_progressed(1);
            self.maybe_skip_whitespace_tokens();
            return Ok(MapStep::Again);
        } else {
            return Err(self.err("parse error"));
        }
        Ok(MapStep::Again)
    }

    /// The `RNXT` state of `_handle_map_block`.
    fn map_block_next(&mut self) -> Result<MapStep, ParseError> {
        // handle indentation
        if self.cur().at_line_beginning() {
            if self.cur().indentation_eq() {
                let ind = self.cur().indref;
                self.line_progressed(ind);
                self.handler.add_sibling()?;
                self.addrem_flags(Flags::RKEY, Flags::RNXT);
                return Ok(MapStep::Again);
            } else if self.cur().indentation_lt() {
                self.indentation_pop_from_map()?;
                if self.has_all(Flags::RMAP | Flags::RBLCK) {
                    let ind = self.cur().line_contents.indentation;
                    self.line_progressed(ind);
                    if !self.has_any(Flags::RKCL) {
                        self.handler.add_sibling()?;
                        self.addrem_flags(Flags::RKEY, Flags::RNXT);
                    }
                    return Ok(MapStep::Again);
                }
                return Ok(MapStep::Finish);
            }
        } else {
            let rem = self.cur().line_contents.rem;
            if !rem.begins_with_any(self.src, " \t") {
                return Err(self.err("parse error"));
            }
            self.skipchars(" \t");
            if self.cur().line_contents.rem.len == 0 {
                return Ok(MapStep::Again);
            }
        }
        // handle tokens
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        if first == b' ' {
            self.maybe_skip_whitespace_tokens();
        } else {
            return Err(self.err("parse error"));
        }
        Ok(MapStep::Again)
    }

    /// The `QMRK` state of `_handle_map_block`
    /// (`_handle_map_block_qmrk`).
    #[inline(never)]
    fn map_block_qmrk(&mut self) -> Result<MapStep, ParseError> {
        // handle indentation
        if self.cur().at_line_beginning() {
            if self.cur().indentation_eq_extra() {
                let ind = self.cur().indref + 1;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else if self.cur().indentation_gt_extra() {
                // indentation can be larger in the QMRK state
                let ind = self.cur().line_contents.indentation;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else {
                // smaller indentation
                let rem = self.cur().line_contents.rem;
                let first = self.src[rem.off];
                if self.cur().indentation_eq() && first != b'-' {
                    // QMRK finished
                    self.annotate_key()?;
                    self.handler.set_key_empty();
                    self.addrem_flags(Flags::RKCL, Flags::QMRK);
                    return Ok(MapStep::Again);
                } else if self.cur().indentation_lt() {
                    self.indentation_pop_from_map()?;
                    let ind = self.cur().line_contents.indentation;
                    self.line_progressed(ind);
                    if self.has_all(Flags::RMAP | Flags::RBLCK) {
                        return Ok(MapStep::Again);
                    }
                    return Ok(MapStep::Finish);
                }
            }
        }
        // now handle the tokens
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        let startline = self.cur().pos.line;
        let startindent = self.cur().line_contents.current_col();
        if first == b'\'' {
            let sc = self.scan_scalar_squot()?;
            let filtered = self.filter_key_squot(sc)?;
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            if !self.maybe_scan_following_colon() {
                self.annotate_key()?;
                self.handler.set_key_scalar_squoted(filtered);
            } else {
                // start a new block map as key
                self.annotate_map_as_key();
                self.handler.begin_map_key_block()?;
                self.annotate_map_after(startindent, startline)?;
                self.handler.set_key_scalar_squoted(filtered);
                self.maybe_skip_whitespace_tokens();
                self.set_indentation(startindent);
                self.addrem_flags(Flags::RVAL, Flags::RKCL);
            }
        } else if first == b'"' {
            let sc = self.scan_scalar_dquot()?;
            let filtered = self.filter_key_dquot(sc)?;
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            if !self.maybe_scan_following_colon() {
                self.annotate_key()?;
                self.handler.set_key_scalar_dquoted(filtered);
            } else {
                // start a new block map as key
                self.annotate_map_as_key();
                self.handler.begin_map_key_block()?;
                self.annotate_map_after(startindent, startline)?;
                self.handler.set_key_scalar_dquoted(filtered);
                self.maybe_skip_whitespace_tokens();
                self.set_indentation(startindent);
                self.addrem_flags(Flags::RVAL, Flags::RKCL);
            }
        } else if first == b'|' {
            // block scalars can only appear as keys in QMRK scope
            let ind = self.cur().indref + 1;
            let sb = self.scan_block(ind)?;
            let filtered = self.filter_key_literal(sb)?;
            self.annotate_key()?;
            self.handler.set_key_scalar_literal(filtered);
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
        } else if first == b'>' {
            let ind = self.cur().indref + 1;
            let sb = self.scan_block(ind)?;
            let filtered = self.filter_key_folded(sb)?;
            self.annotate_key()?;
            self.handler.set_key_scalar_folded(filtered);
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
        } else if let Some(sc) = self.scan_scalar_plain_map()? {
            let ind = self.cur().indref;
            let filtered = self.filter_key_plain(sc, ind)?;
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            if !self.maybe_scan_following_colon() {
                self.annotate_key()?;
                self.handler.set_key_scalar_plain(filtered);
            } else {
                // start a new block map as key
                self.annotate_map_as_key();
                self.handler.begin_map_key_block()?;
                self.annotate_map_after(startindent, startline)?;
                self.handler.set_key_scalar_plain(filtered);
                self.maybe_skip_whitespace_tokens();
                self.set_indentation(startindent);
                self.addrem_flags(Flags::RVAL, Flags::RKCL);
            }
        } else if first == b':' {
            // start a new block map as key, with an empty key
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            self.annotate_map_as_key();
            self.handler.begin_map_key_block()?;
            self.annotate_map_after(startindent, startline)?;
            self.handler.set_key_empty();
            self.line_progressed(1);
            self.maybe_skip_whitespace_tokens();
            self.set_indentation(startindent);
            self.addrem_flags(Flags::RVAL, Flags::RKCL);
        } else if first == b'*' {
            let reference = self.scan_ref_map();
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            if !self.maybe_scan_following_colon() {
                self.handle_keyref(reference)?;
            } else {
                // start a new block map as key
                self.annotate_map_as_key();
                self.handler.begin_map_key_block()?;
                self.annotate_map_after(startindent, startline)?;
                self.handle_keyref(reference)?;
                self.set_indentation(startindent);
                self.addrem_flags(Flags::RVAL, Flags::RKCL | Flags::QMRK);
            }
            self.maybe_skip_whitespace_tokens();
        } else if first == b'&' {
            let anchor = self.scan_anchor();
            self.add_annotation(false, anchor, startindent, startline, Span::source(0, 0))?;
        } else if first == b'!' {
            let tag = self.scan_tag()?;
            self.add_annotation(true, tag, startindent, startline, Span::source(0, 0))?;
        } else if first == b'-' {
            if self.maybe_blck_seq(rem) {
                // start a child block seq
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.annotate_key()?;
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RVAL | Flags::RSEQ, Flags::RMAP | Flags::RKCL);
                self.set_indentation(startindent);
                self.line_progressed(1);
            } else {
                // end+start doc
                self.start_doc_suddenly()?;
                self.line_progressed(3);
            }
            self.maybe_skip_whitespace_tokens();
            return Ok(MapStep::Finish);
        } else if first == b'[' {
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            self.annotate_key()?;
            self.handler.begin_seq_key_flow()?;
            self.addrem_flags(
                Flags::RVAL | Flags::RSEQ | Flags::RFLOW,
                Flags::RMAP | Flags::RKCL | Flags::RBLCK,
            );
            let ind = self.parent_ref().indref + 1;
            self.set_indentation(ind);
            self.line_progressed(1);
            return Ok(MapStep::Finish);
        } else if first == b'{' {
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            self.annotate_key()?;
            self.handler.begin_map_key_flow()?;
            self.addrem_flags(
                Flags::RKEY | Flags::RFLOW,
                Flags::RVAL | Flags::RKCL | Flags::RBLCK,
            );
            let ind = self.parent_ref().indref + 1;
            self.set_indentation(ind);
            self.line_progressed(1);
            return Ok(MapStep::Finish);
        } else if first == b'?' {
            // another QMRK: start a child block map
            self.addrem_flags(Flags::RKCL, Flags::QMRK);
            self.annotate_key()?;
            self.handler.begin_map_key_block()?;
            self.addrem_flags(Flags::QMRK, Flags::RKCL);
            self.set_indentation(startindent);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            if self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RKCL);
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skipchars(b' ');
                return Ok(MapStep::Finish);
            }
        } else {
            return Err(self.err("parse error"));
        }
        Ok(MapStep::Again)
    }

    /// The `RKCL` state of `_handle_map_block`
    /// (`_handle_map_block_rkcl`): read the key colon after a QMRK.
    #[inline(never)]
    fn map_block_rkcl(&mut self) -> Result<MapStep, ParseError> {
        // handle indentation
        if self.cur().at_line_beginning() {
            if self.cur().indentation_eq() {
                let ind = self.cur().indref;
                self.line_progressed(ind);
                if self.cur().line_contents.rem.len == 0 {
                    return Ok(MapStep::Again);
                }
            } else if self.cur().indentation_lt() {
                return Err(self.err("invalid indentation"));
            }
        }
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        if first == b':' {
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            // a sequence is valid after the RKCL ':'
            if !self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RVAL, Flags::RKCL);
                return Ok(MapStep::Again);
            }
            self.addrem_flags(Flags::RNXT, Flags::RKCL);
            self.handler.begin_seq_val_block()?;
            self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::RNXT);
            self.save_indentation();
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            return Ok(MapStep::Finish);
        } else if first == b'?' {
            if !self.cur().at_first_token() {
                return Err(self.err("parse error"));
            }
            // the value was empty
            self.handler.set_val_empty();
            self.handler.add_sibling()?;
            self.addrem_flags(Flags::QMRK, Flags::RKCL);
            self.line_progressed(1);
            self.maybe_skipchars(b' ');
            if self.maybe_blck_seq(self.cur().line_contents.rem) {
                self.addrem_flags(Flags::RKCL, Flags::QMRK);
                self.handler.begin_seq_key_block()?;
                self.addrem_flags(Flags::RSEQ | Flags::RVAL, Flags::RMAP | Flags::QMRK);
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skipchars(b' ');
                return Ok(MapStep::Finish);
            }
        } else if first == b'-' {
            if self.cur().line_contents.indentation == 0
                && self.is_doc_begin_token(rem)
                && self.cur().at_first_token()
            {
                // end+start doc
                self.start_doc_suddenly()?;
                self.line_progressed(3);
                self.maybe_skip_whitespace_tokens();
                return Ok(MapStep::Finish);
            }
            return Err(self.err("parse error"));
        } else if first == b'.' {
            if self.cur().line_contents.indentation == 0
                && self.is_doc_end_token(rem)
                && self.cur().at_first_token()
            {
                // end doc
                self.end_doc_suddenly()?;
                self.line_progressed(3);
                self.maybe_skip_whitespace_tokens();
                self.check_doc_end_tokens()?;
                return Ok(MapStep::Finish);
            }
            return Err(self.err("parse error"));
        } else {
            // missing ':'
            if self.cur().indentation_eq() && self.cur().at_first_token() {
                self.handler.set_val_empty();
                self.handler.add_sibling()?;
                self.addrem_flags(Flags::RKEY, Flags::RKCL);
            } else {
                return Err(self.err("parse error"));
            }
        }
        Ok(MapStep::Again)
    }
    /// `_handle_usty`: parse into a destination whose type is not known
    /// yet.
    ///
    /// The C++ tree handler sets `USTY` when the parse root is not the tree
    /// root, or when the destination node already has a type; the ported
    /// `TreeHandler` always uses the root, so this path is currently
    /// unreachable, but it is ported to keep the engine complete.
    fn handle_usty(&mut self) -> Result<(), ParseError> {
        self.maybe_skip_comment()?;
        let rem = self.cur().line_contents.rem;
        if rem.len == 0 {
            return Ok(());
        }
        let pos = rem.first_not_of(self.src, " \t");
        if pos != 0 {
            let pos = if pos == NPOS { rem.len } else { pos };
            self.line_progressed(pos);
            if self.cur().line_contents.rem.len == 0 {
                return Ok(());
            }
        }
        let mut startindent = self.cur().line_contents.indentation;
        let rem = self.cur().line_contents.rem;
        let first = self.src[rem.off];
        if self.has_any(Flags::RSEQ) {
            // the destination is a sequence
            if first == b'[' {
                // it's a flow seq: merge it
                self.add_flags(Flags::RNXT);
                self.handler.push_state()?;
                self.addrem_flags(Flags::RFLOW | Flags::RVAL, Flags::RNXT | Flags::USTY);
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'-' && self.is_blck_token(rem) {
                // it's a block seq: merge it
                self.add_flags(Flags::RNXT);
                self.handler.push_state()?;
                self.addrem_flags(Flags::RBLCK | Flags::RVAL, Flags::RNXT | Flags::USTY);
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else {
                return Err(self.err("can only parse a seq into an existing seq"));
            }
        } else if self.has_any(Flags::RMAP) {
            // the destination is a map
            if first == b'{' {
                // it's a flow map: merge it
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.push_state()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RFLOW | Flags::RKEY,
                    Flags::RNXT | Flags::USTY,
                );
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'?' && self.is_blck_token(rem) {
                // it's a block map and this key is complex
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.push_state()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::QMRK,
                    Flags::RNXT | Flags::USTY,
                );
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b':' && self.is_blck_token(rem) {
                // it's a map with an empty key
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.push_state()?;
                self.handler.set_key_empty();
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                    Flags::RNXT | Flags::USTY,
                );
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if rem.begins_with_char(self.src, b'&') {
                let anchor = self.scan_anchor();
                let indentation = self.cur().line_contents.current_col_of(rem);
                let line = self.cur().pos.line;
                self.add_annotation(false, anchor, indentation, line, Span::source(0, 0))?;
                let col = self.cur().line_contents.current_col_of(rem);
                self.set_indentation(col);
            } else if first == b'*' {
                let reference = self.scan_ref_map();
                if !self.maybe_scan_following_colon() {
                    return Err(self.err("cannot read a VAL to a map"));
                }
                let startline = self.cur().pos.line;
                self.add_flags(Flags::RNXT);
                self.annotate_map_start(startline)?;
                self.handler.push_state()?;
                self.handle_keyref(reference)?;
                self.maybe_skip_whitespace_tokens();
                self.set_indentation(startindent);
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                    Flags::RNXT | Flags::USTY,
                );
            } else if first == b'!' {
                let tag = self.scan_tag()?;
                let indentation = self.cur().line_contents.current_col_of(rem);
                let line = self.cur().pos.line;
                self.add_annotation(true, tag, indentation, line, Span::source(0, 0))?;
            } else if first == b'[' || (first == b'-' && self.is_blck_token(rem)) {
                return Err(self.err("cannot parse a seq into an existing map"));
            } else {
                // maybe a scalar
                startindent = self.cur().line_contents.indentation;
                let startline = self.cur().pos.line;
                if first == b'\'' {
                    let sc = self.scan_scalar_squot()?;
                    if !self.maybe_scan_following_colon() {
                        return Err(self.err("cannot read a VAL to a map"));
                    }
                    self.add_flags(Flags::RNXT);
                    self.annotate_map_start(startline)?;
                    self.handler.push_state()?;
                    self.annotate_map_after(startindent, startline)?;
                    let filtered = self.filter_key_squot(sc)?;
                    self.handler.set_key_scalar_squoted(filtered);
                    self.set_indentation(startindent);
                    self.addrem_flags(
                        Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                        Flags::RNXT | Flags::USTY,
                    );
                    self.maybe_skip_whitespace_tokens();
                } else if first == b'"' {
                    let sc = self.scan_scalar_dquot()?;
                    if !self.maybe_scan_following_colon() {
                        return Err(self.err("cannot read a VAL to a map"));
                    }
                    self.add_flags(Flags::RNXT);
                    self.annotate_map_start(startline)?;
                    self.handler.push_state()?;
                    self.annotate_map_after(startindent, startline)?;
                    let filtered = self.filter_key_dquot(sc)?;
                    self.handler.set_key_scalar_dquoted(filtered);
                    self.set_indentation(startindent);
                    self.addrem_flags(
                        Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                        Flags::RNXT | Flags::USTY,
                    );
                    self.maybe_skip_whitespace_tokens();
                } else if first == b'|' {
                    return Err(self.err("block literal keys must be enclosed in '?'"));
                } else if first == b'>' {
                    return Err(self.err("block literal keys must be enclosed in '?'"));
                } else if let Some(sc) = self.scan_scalar_plain_unk()? {
                    if !self.maybe_scan_following_colon() {
                        return Err(self.err("cannot read a VAL to a map"));
                    }
                    self.add_flags(Flags::RNXT);
                    self.annotate_map_start(startline)?;
                    self.handler.push_state()?;
                    self.annotate_map_after(startindent, startline)?;
                    let filtered = self.filter_key_plain(sc, startindent)?;
                    self.handler.set_key_scalar_plain(filtered);
                    self.set_indentation(startindent);
                    self.addrem_flags(
                        Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                        Flags::RNXT | Flags::USTY,
                    );
                    self.maybe_skip_whitespace_tokens();
                } else {
                    return Err(self.err("parse error"));
                }
            }
        } else {
            // the destination is unknown
            if first == b'[' {
                // it's a flow seq
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.begin_seq_val_flow()?;
                self.addrem_flags(
                    Flags::RSEQ | Flags::RFLOW | Flags::RVAL,
                    Flags::RNXT | Flags::USTY,
                );
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'-' && self.is_blck_token(rem) {
                // it's a block seq
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.begin_seq_val_block()?;
                self.addrem_flags(
                    Flags::RSEQ | Flags::RBLCK | Flags::RVAL,
                    Flags::RNXT | Flags::USTY,
                );
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'{' {
                // it's a flow map
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.begin_map_val_flow()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RFLOW | Flags::RKEY,
                    Flags::RNXT | Flags::USTY,
                );
                self.set_indentation(startindent);
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'?' && self.is_blck_token(rem) {
                // it's a map and this key is complex
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.begin_map_val_block()?;
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::QMRK,
                    Flags::RNXT | Flags::USTY,
                );
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b':' && self.is_blck_token(rem) {
                // it's a map with an empty key
                self.add_flags(Flags::RNXT);
                self.annotate_val()?;
                self.handler.begin_map_val_block()?;
                self.handler.set_key_empty();
                self.addrem_flags(
                    Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                    Flags::RNXT | Flags::USTY,
                );
                self.save_indentation();
                self.line_progressed(1);
                self.maybe_skip_whitespace_tokens();
            } else if first == b'&' {
                let anchor = self.scan_anchor();
                let indentation = self.cur().line_contents.current_col_of(rem);
                let line = self.cur().pos.line;
                self.add_annotation(false, anchor, indentation, line, Span::source(0, 0))?;
                let col = self.cur().line_contents.current_col_of(rem);
                self.set_indentation(col);
            } else if first == b'*' {
                let reference = self.scan_ref_map();
                if !self.maybe_scan_following_colon() {
                    self.annotate_val()?;
                    self.handle_valref(reference)?;
                } else {
                    let startline = self.cur().pos.line;
                    self.add_flags(Flags::RNXT);
                    self.annotate_map_start(startline)?;
                    self.handler.begin_map_val_block()?;
                    self.handle_keyref(reference)?;
                    self.maybe_skip_whitespace_tokens();
                    self.set_indentation(startindent);
                    self.addrem_flags(
                        Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                        Flags::RNXT | Flags::USTY,
                    );
                }
            } else if first == b'!' {
                let tag = self.scan_tag()?;
                let indentation = self.cur().line_contents.current_col_of(rem);
                let line = self.cur().pos.line;
                self.add_annotation(true, tag, indentation, line, Span::source(0, 0))?;
            } else {
                // maybe a scalar
                startindent = self.cur().line_contents.indentation;
                let startline = self.cur().pos.line;
                if first == b'\'' {
                    let sc = self.scan_scalar_squot()?;
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        let filtered = self.filter_val_squot(sc)?;
                        self.handler.set_val_scalar_squoted(filtered);
                        self.end_stream()?;
                    } else {
                        self.add_flags(Flags::RNXT);
                        self.annotate_map_start(startline)?;
                        self.handler.begin_map_val_block()?;
                        self.annotate_map_after(startindent, startline)?;
                        let filtered = self.filter_key_squot(sc)?;
                        self.handler.set_key_scalar_squoted(filtered);
                        self.set_indentation(startindent);
                        self.addrem_flags(
                            Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                            Flags::RNXT | Flags::USTY,
                        );
                        self.maybe_skip_whitespace_tokens();
                    }
                } else if first == b'"' {
                    let sc = self.scan_scalar_dquot()?;
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        let filtered = self.filter_val_dquot(sc)?;
                        self.handler.set_val_scalar_dquoted(filtered);
                        self.end_stream()?;
                    } else {
                        self.add_flags(Flags::RNXT);
                        self.annotate_map_start(startline)?;
                        self.handler.begin_map_val_block()?;
                        self.annotate_map_after(startindent, startline)?;
                        let filtered = self.filter_key_dquot(sc)?;
                        self.handler.set_key_scalar_dquoted(filtered);
                        self.set_indentation(startindent);
                        self.addrem_flags(
                            Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                            Flags::RNXT | Flags::USTY,
                        );
                        self.maybe_skip_whitespace_tokens();
                    }
                } else if first == b'|' {
                    let sb = self.scan_block(startindent)?;
                    self.annotate_val()?;
                    let filtered = self.filter_val_literal(sb)?;
                    self.handler.set_val_scalar_literal(filtered);
                    self.end_stream()?;
                } else if first == b'>' {
                    let sb = self.scan_block(startindent)?;
                    self.annotate_val()?;
                    let filtered = self.filter_val_folded(sb)?;
                    self.handler.set_val_scalar_folded(filtered);
                    self.end_stream()?;
                } else if let Some(sc) = self.scan_scalar_plain_unk()? {
                    if !self.maybe_scan_following_colon() {
                        self.annotate_val()?;
                        let filtered = self.filter_val_plain(sc, startindent)?;
                        self.handler.set_val_scalar_plain(filtered);
                        self.end_stream()?;
                    } else {
                        self.add_flags(Flags::RNXT);
                        self.annotate_map_start(startline)?;
                        self.handler.begin_map_val_block()?;
                        self.annotate_map_after(startindent, startline)?;
                        let filtered = self.filter_key_plain(sc, startindent)?;
                        self.handler.set_key_scalar_plain(filtered);
                        self.set_indentation(startindent);
                        self.addrem_flags(
                            Flags::RMAP | Flags::RBLCK | Flags::RVAL,
                            Flags::RNXT | Flags::USTY,
                        );
                        self.maybe_skip_whitespace_tokens();
                    }
                } else {
                    return Err(self.err("parse error"));
                }
            }
        }
        Ok(())
    }
}

#[inline(always)]
fn source_span(s: Sub) -> Span {
    Span::source(s.off as u32, s.len as u32)
}

/// The outcome of scanning one line of a quoted scalar.
enum QuotedScan {
    /// The closing quote is at this byte index of the line.
    Closed(usize),
    /// No closing quote on this line; the scalar continues on the next one.
    Continue,
}

/// Scan one line of a single-quoted scalar for the closing quote.
/// `needs_filter` reports whether an escaped quote (`''`) was seen.
#[inline]
fn scan_squot_line(line: &[u8]) -> (QuotedScan, bool) {
    let mut needs_filter = false;
    let mut pos = 0usize;
    while pos < line.len() {
        let Some(offset) = crate::swar::find_byte(&line[pos..], b'\'') else {
            return (QuotedScan::Continue, needs_filter);
        };
        let i = pos + offset;
        if i + 1 < line.len() && line[i + 1] == b'\'' {
            needs_filter = true;
            pos = i + 2; // skip the escaped quote
            continue;
        }
        return (QuotedScan::Closed(i), needs_filter);
    }
    (QuotedScan::Continue, needs_filter)
}

/// Scan one line of a double-quoted scalar for the closing quote.
/// `needs_filter` reports whether an escape was seen.
#[inline]
fn scan_dquot_line(line: &[u8]) -> (QuotedScan, bool) {
    let mut needs_filter = false;
    let mut pos = 0usize;
    while pos < line.len() {
        let Some(offset) = crate::swar::find_byte2(&line[pos..], b'"', b'\\') else {
            return (QuotedScan::Continue, needs_filter);
        };
        let i = pos + offset;
        if line[i] == b'\\' {
            needs_filter = true;
            // Skip an escaped quote or backslash so it cannot close the
            // scalar (a backslash at the line end is left for the next
            // line, as in C++).
            if i + 1 < line.len() && (line[i + 1] == b'"' || line[i + 1] == b'\\') {
                pos = i + 2;
                continue;
            }
            pos = i + 1;
            continue;
        }
        return (QuotedScan::Closed(i), needs_filter);
    }
    (QuotedScan::Continue, needs_filter)
}

fn isdirective(s: Sub, buf: &[u8], dir: &str) -> bool {
    if s.begins_with(buf, dir) {
        let rest = s.sub(dir.len());
        rest.len == 0 || buf[rest.off] == b' ' || buf[rest.off] == b'\t'
    } else {
        false
    }
}

fn is_custom_tag_bytes(tag: &[u8]) -> bool {
    tag.len() > 2
        && tag[0] == b'!'
        && tag[1] != b'<'
        && tag[1..]
            .iter()
            .position(|&c| c == b'!')
            .is_some_and(|p| p > 0)
}

fn is_valid_tag_handle(handle: Sub, buf: &[u8]) -> bool {
    // YAML tag handle: '!', '!!', or '!name!' where name is an
    // ASCII alphanumeric or '-'.
    if handle.len == 0 {
        return false;
    }
    let b = handle.bytes(buf);
    if b[0] != b'!' || b[b.len() - 1] != b'!' {
        return false;
    }
    if b.len() == 1 {
        return true;
    }
    b[1..b.len() - 1]
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

/// Scan the given source into integer events through `sink` (the
/// `parse_in_place_ev` entry point).
pub fn parse_in_place<H: EventSink>(
    sink: H,
    src: &mut [u8],
    opts: ParserOptions,
) -> Result<H, ParseError> {
    // The span representation stores source offsets and lengths as `u32`, so
    // a larger source cannot be represented. The C++ parser uses `size_t`
    // spans and accepts it; the port rejects it instead of silently
    // truncating the offsets.
    if src.len() > u32::MAX as usize {
        return Err(ParseError {
            pos: Location::default(),
            msg: "source is too large",
            capacity: None,
        });
    }
    let mut parser = Parser::new(sink, src, opts);
    parser.parse()?;
    Ok(parser.into_handler())
}

/// Scan the given source into integer events through `sink` using the JSON
/// engine (`parse_json_in_place_ev`).
pub fn parse_json_in_place<H: EventSink>(
    sink: H,
    src: &mut [u8],
    opts: ParserOptions,
) -> Result<H, ParseError> {
    if src.len() > u32::MAX as usize {
        return Err(ParseError {
            pos: Location::default(),
            msg: "source is too large",
            capacity: None,
        });
    }
    let mut parser = Parser::new(sink, src, opts);
    parser.parse_json()?;
    Ok(parser.into_handler())
}
