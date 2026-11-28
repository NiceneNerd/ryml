//! YAML and JSON emission with counting fixed-buffer and growable sinks.
//!
//! Emit a tree to a buffer or a writer. Sizing passes report the total
/// required size; undersized destinations yield no partial output.
mod json;
mod scalar;
mod style;
mod writer;
mod yaml;

use core::fmt;

#[cfg(feature = "alloc")]
use crate::Resource;
#[cfg(feature = "alloc")]
use crate::Tree;
use crate::{CapacityError, FixedTree, Node, NodeId, Scalar, Span, TagDirective};
use writer::SliceWriter;

pub use writer::FmtWriter;
#[cfg(feature = "std")]
pub use writer::IoWriter;
pub use writer::Writer;

/// Output bytes and their total required size.
#[derive(Debug)]
pub struct EmitOutcome<'a> {
    /// Valid output, or an empty slice when the destination was undersized.
    pub bytes: &'a [u8],
    /// Total output size, including bytes that did not fit.
    pub required: usize,
}

impl EmitOutcome<'_> {
    /// Whether the complete output fit in the destination.
    pub fn is_complete(&self) -> bool {
        self.bytes.len() == self.required
    }
}

/// Emission options for YAML and JSON output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmitOptions {
    flags: u32,
    max_cols: u32,
    max_depth: u32,
}

impl EmitOptions {
    const INDENT_FLOW_ML: u32 = 1 << 0;
    const FORCE_FLOW_SPC: u32 = 1 << 1;
    const NONROOT_KEY: u32 = 1 << 2;
    const NONROOT_DASH: u32 = 1 << 3;
    const JSON_STREAM: u32 = 1 << 4;
    const JSON_TAG: u32 = 1 << 5;
    const JSON_ANCHOR: u32 = 1 << 6;

    /// Indent multiline flow containers (enabled by default).
    pub fn indent_flow_ml(mut self, enabled: bool) -> Self {
        self.set_flag(Self::INDENT_FLOW_ML, enabled);
        self
    }
    /// Force spaces after commas in flow containers.
    pub fn force_flow_spc(mut self, enabled: bool) -> Self {
        self.set_flag(Self::FORCE_FLOW_SPC, enabled);
        self
    }
    /// Emit the key of a selected non-root node (enabled by default).
    pub fn emit_nonroot_key(mut self, enabled: bool) -> Self {
        self.set_flag(Self::NONROOT_KEY, enabled);
        self
    }
    /// Emit a leading dash for a selected non-root sequence entry.
    pub fn emit_nonroot_dash(mut self, enabled: bool) -> Self {
        self.set_flag(Self::NONROOT_DASH, enabled);
        self
    }
    /// Reject streams in JSON mode instead of emitting them as sequences.
    pub fn json_err_on_stream(mut self, enabled: bool) -> Self {
        self.set_flag(Self::JSON_STREAM, enabled);
        self
    }
    /// Reject tags in JSON mode instead of ignoring them.
    pub fn json_err_on_tag(mut self, enabled: bool) -> Self {
        self.set_flag(Self::JSON_TAG, enabled);
        self
    }
    /// Reject anchors and aliases in JSON mode instead of ignoring them.
    pub fn json_err_on_anchor(mut self, enabled: bool) -> Self {
        self.set_flag(Self::JSON_ANCHOR, enabled);
        self
    }
    /// Set the column limit for wrapped multiline flow output.
    pub fn max_cols(mut self, cols: u32) -> Self {
        self.max_cols = cols;
        self
    }
    /// Set the maximum container depth.
    pub fn max_depth(mut self, depth: u32) -> Self {
        self.max_depth = depth;
        self
    }

    pub(crate) fn has(self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    fn set_flag(&mut self, flag: u32, enabled: bool) {
        if enabled {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }
}

impl Default for EmitOptions {
    fn default() -> Self {
        EmitOptions {
            flags: Self::NONROOT_KEY | Self::INDENT_FLOW_ML,
            max_cols: 80,
            max_depth: 64,
        }
    }
}

/// An emission failure.
#[derive(Debug)]
pub enum EmitError {
    /// Output allocation failed.
    Capacity(CapacityError),
    /// The selected node id does not exist in the tree.
    InvalidNode {
        /// The invalid id.
        node: NodeId,
    },
    /// The container exceeds [`EmitOptions::max_depth`].
    MaxDepth {
        /// The node at which the limit was detected.
        node: NodeId,
    },
    /// JSON was asked to reject a stream.
    JsonStream {
        /// The stream node.
        node: NodeId,
    },
    /// JSON was asked to reject a tag.
    JsonTag {
        /// The tagged node.
        node: NodeId,
    },
    /// JSON was asked to reject an anchor or alias.
    JsonAnchor {
        /// The anchored node or alias.
        node: NodeId,
    },
    /// A formatting sink failed or received non-UTF-8 bytes.
    Fmt,
    /// An I/O sink failed.
    #[cfg(feature = "std")]
    Io(std::io::Error),
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmitError::Capacity(err) => err.fmt(f),
            EmitError::InvalidNode { node } => write!(f, "invalid node {}", node.get()),
            EmitError::MaxDepth { node } => write!(f, "max depth exceeded at node {}", node.get()),
            EmitError::JsonStream { node } => {
                write!(f, "stream at node {} is not JSON", node.get())
            }
            EmitError::JsonTag { node } => write!(f, "tag at node {} is not JSON", node.get()),
            EmitError::JsonAnchor { node } => {
                write!(f, "anchor at node {} is not JSON", node.get())
            }
            EmitError::Fmt => f.write_str("formatting output failed"),
            #[cfg(feature = "std")]
            EmitError::Io(err) => err.fmt(f),
        }
    }
}

impl core::error::Error for EmitError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            EmitError::Capacity(err) => Some(err),
            #[cfg(feature = "std")]
            EmitError::Io(err) => Some(err),
            _ => None,
        }
    }
}

pub(crate) trait TreeRead {
    fn len(&self) -> u32;
    fn node(&self, id: NodeId) -> &Node;
    fn resolve(&self, span: Span) -> Option<&[u8]>;
    fn directives(&self) -> &[TagDirective];
}

#[cfg(feature = "alloc")]
impl TreeRead for Tree {
    fn len(&self) -> u32 {
        self.size()
    }
    fn node(&self, id: NodeId) -> &Node {
        self.node(id)
    }
    fn resolve(&self, span: Span) -> Option<&[u8]> {
        self.resolve(span)
    }
    fn directives(&self) -> &[TagDirective] {
        self.tag_directives()
    }
}

pub(crate) struct FixedRead<'a> {
    tree: &'a FixedTree<'a>,
    source: &'a [u8],
}

impl TreeRead for FixedRead<'_> {
    fn len(&self) -> u32 {
        self.tree.size()
    }
    fn node(&self, id: NodeId) -> &Node {
        self.tree.node(id)
    }
    fn resolve(&self, span: Span) -> Option<&[u8]> {
        self.tree.resolve(span, self.source)
    }
    fn directives(&self) -> &[TagDirective] {
        self.tree.tag_directives()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ScalarView<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) present: bool,
}

fn scalar<'a, T: TreeRead>(tree: &'a T, scalar: &Scalar) -> ScalarView<'a> {
    match scalar.get() {
        Some(span) => ScalarView {
            bytes: tree.resolve(span).unwrap_or(&[]),
            present: true,
        },
        None => ScalarView {
            bytes: &[],
            present: false,
        },
    }
}

fn span_bytes<T: TreeRead>(tree: &T, span: Option<Span>) -> &[u8] {
    span.and_then(|sp| tree.resolve(sp)).unwrap_or(&[])
}

pub(crate) struct Emitter<W> {
    pub(crate) writer: W,
    pub(crate) opts: EmitOptions,
    pub(crate) col: usize,
    pub(crate) depth: u32,
    pub(crate) ilevel: u32,
    pub(crate) pws: Pws,
    pub(crate) flow_pws: FlowPws,
}

impl<W: Writer> Emitter<W> {
    fn new(writer: W, opts: EmitOptions) -> Self {
        Emitter {
            writer,
            opts,
            col: 0,
            depth: 0,
            ilevel: 0,
            pws: Pws::None,
            flow_pws: FlowPws::default(),
        }
    }

    #[inline]
    pub(crate) fn write(&mut self, bytes: &[u8]) -> Result<(), EmitError> {
        self.writer.append(bytes)?;
        self.col = self.col.saturating_add(bytes.len());
        Ok(())
    }

    #[inline]
    pub(crate) fn byte(&mut self, byte: u8) -> Result<(), EmitError> {
        self.writer.append(&[byte])?;
        self.col = self.col.saturating_add(1);
        Ok(())
    }

    #[inline]
    pub(crate) fn indent(&mut self, level: u32) -> Result<(), EmitError> {
        let count = (level as usize).saturating_mul(2);
        self.writer.repeat(b' ', count)?;
        self.col = self.col.saturating_add(count);
        Ok(())
    }

    #[inline]
    pub(crate) fn newl(&mut self) -> Result<(), EmitError> {
        self.writer.append(b"\n")?;
        self.col = 0;
        Ok(())
    }

    pub(crate) fn pend(&mut self, next: Pws) {
        self.pws = next;
    }

    #[inline]
    pub(crate) fn write_pws(&mut self, next: Pws) -> Result<(), EmitError> {
        match self.pws {
            Pws::None => {}
            Pws::Space => self.byte(b' ')?,
            Pws::Newl => {
                self.newl()?;
                self.indent(self.ilevel)?;
            }
        }
        self.pws = next;
        Ok(())
    }

    pub(crate) fn write_tag(&mut self, tag: &[u8]) -> Result<(), EmitError> {
        if !tag.starts_with(b"!") {
            self.byte(b'!')?;
        }
        self.write(tag)
    }

    pub(crate) fn write_ref(&mut self, reference: &[u8]) -> Result<(), EmitError> {
        if reference != b"<<" {
            if !reference.starts_with(b"*") {
                self.byte(b'*')?;
            }
            self.write(reference)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Pws {
    #[default]
    None,
    Space,
    Newl,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FlowPws {
    max_cols: usize,
    pend_after: Pws,
    active: bool,
}

impl FlowPws {
    pub(crate) fn start(&mut self, ty: crate::NodeType, max_cols: u32) {
        self.max_cols = 0;
        self.pend_after = if ty.has_any(crate::NodeType::FLOW_SPC) {
            Pws::Space
        } else {
            Pws::None
        };
        if ty.has_any(crate::NodeType::FLOW_MLN) {
            let cols = (max_cols.max(2) as usize) - 1 - self.pend_after as usize;
            self.max_cols = cols;
            self.active = true;
        } else if ty.has_any(crate::NodeType::FLOW_ML1) {
            self.pend_after = Pws::Newl;
        }
    }

    pub(crate) fn next(self, col: usize) -> Pws {
        if self.active && col >= self.max_cols {
            Pws::Newl
        } else {
            self.pend_after
        }
    }

    pub(crate) fn stop(&mut self) {
        self.active = false;
    }
}

fn run<T: TreeRead, W: Writer>(
    tree: &T,
    id: NodeId,
    opts: EmitOptions,
    writer: W,
    json: bool,
) -> Result<W, EmitError> {
    if id.index() >= tree.len() as usize {
        return Err(EmitError::InvalidNode { node: id });
    }
    let mut emitter = Emitter::new(writer, opts);
    if json {
        json::emit(tree, id, &mut emitter)?;
    } else {
        yaml::emit(tree, id, &mut emitter)?;
    }
    Ok(emitter.writer)
}

#[cfg(feature = "alloc")]
fn emit_slice<'a>(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
    json: bool,
) -> Result<EmitOutcome<'a>, EmitError> {
    let writer = run(tree, id, opts, SliceWriter::new(out), json)?;
    let (bytes, required) = writer.finish();
    Ok(EmitOutcome { bytes, required })
}

fn emit_fixed_slice<'a>(
    tree: &FixedTree<'_>,
    source: &[u8],
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
    json: bool,
) -> Result<EmitOutcome<'a>, EmitError> {
    let reader = FixedRead { tree, source };
    let writer = run(&reader, id, opts, SliceWriter::new(out), json)?;
    let (bytes, required) = writer.finish();
    Ok(EmitOutcome { bytes, required })
}

/// Emit YAML from an owning tree into a counting fixed buffer.
#[cfg(feature = "alloc")]
pub fn emit_yaml<'a>(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
) -> Result<EmitOutcome<'a>, EmitError> {
    emit_slice(tree, id, opts, out, false)
}

/// Emit JSON from an owning tree into a counting fixed buffer.
#[cfg(feature = "alloc")]
pub fn emit_json<'a>(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
) -> Result<EmitOutcome<'a>, EmitError> {
    emit_slice(tree, id, opts, out, true)
}

/// Emit YAML from a fixed tree and its source buffer.
pub fn emit_fixed_yaml<'a>(
    tree: &FixedTree<'_>,
    source: &[u8],
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
) -> Result<EmitOutcome<'a>, EmitError> {
    emit_fixed_slice(tree, source, id, opts, out, false)
}

/// Emit JSON from a fixed tree and its source buffer.
pub fn emit_fixed_json<'a>(
    tree: &FixedTree<'_>,
    source: &[u8],
    id: NodeId,
    opts: EmitOptions,
    out: &'a mut [u8],
) -> Result<EmitOutcome<'a>, EmitError> {
    emit_fixed_slice(tree, source, id, opts, out, true)
}

/// Emit YAML into an arbitrary writer.
#[cfg(feature = "alloc")]
pub fn emit_yaml_to<W: Writer>(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    writer: &mut W,
) -> Result<(), EmitError> {
    run(tree, id, opts, writer, false).map(|_| ())
}

/// Emit JSON into an arbitrary writer.
#[cfg(feature = "alloc")]
pub fn emit_json_to<W: Writer>(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    writer: &mut W,
) -> Result<(), EmitError> {
    run(tree, id, opts, writer, true).map(|_| ())
}

#[cfg(feature = "alloc")]
fn emit_vec(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &mut alloc::vec::Vec<u8>,
    append: bool,
    json: bool,
) -> Result<usize, EmitError> {
    let start = if append { out.len() } else { 0 };
    let required = {
        let mut empty = [];
        emit_slice(tree, id, opts, &mut empty, json)?.required
    };
    out.try_reserve(start.saturating_add(required).saturating_sub(out.len()))
        .map_err(|_| {
            EmitError::Capacity(CapacityError {
                resource: Resource::Output,
                required: Some(start.saturating_add(required)),
            })
        })?;
    out.resize(start.saturating_add(required), 0);
    let result = emit_slice(tree, id, opts, &mut out[start..], json)?;
    if !result.is_complete() {
        return Err(EmitError::Capacity(CapacityError {
            resource: Resource::Output,
            required: Some(result.required),
        }));
    }
    Ok(required)
}

/// Emit YAML to a new vector, using a sizing pass before the writing pass.
#[cfg(feature = "alloc")]
pub fn emit_yaml_vec(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
) -> Result<alloc::vec::Vec<u8>, EmitError> {
    let mut out = alloc::vec::Vec::new();
    emit_vec(tree, id, opts, &mut out, false, false)?;
    Ok(out)
}

/// Emit JSON to a new vector, using a sizing pass before the writing pass.
#[cfg(feature = "alloc")]
pub fn emit_json_vec(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
) -> Result<alloc::vec::Vec<u8>, EmitError> {
    let mut out = alloc::vec::Vec::new();
    emit_vec(tree, id, opts, &mut out, false, true)?;
    Ok(out)
}

/// Append YAML to a vector without changing its existing prefix.
#[cfg(feature = "alloc")]
pub fn append_yaml(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &mut alloc::vec::Vec<u8>,
) -> Result<usize, EmitError> {
    emit_vec(tree, id, opts, out, true, false)
}

/// Append JSON to a vector without changing its existing prefix.
#[cfg(feature = "alloc")]
pub fn append_json(
    tree: &Tree,
    id: NodeId,
    opts: EmitOptions,
    out: &mut alloc::vec::Vec<u8>,
) -> Result<usize, EmitError> {
    emit_vec(tree, id, opts, out, true, true)
}
