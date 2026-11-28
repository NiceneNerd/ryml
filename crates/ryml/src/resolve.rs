//! Anchor, alias, merge-key and repeated-key resolution.
//!
//! Resolve `*anchor` references, clear anchors, and merge `<<` keys.

use core::cmp::Ordering;
use core::fmt;

use crate::buf::{Buf, Scratch};
use crate::error::{CapacityError, Resource};
use crate::id::NodeId;
use crate::node::Node;
use crate::node_type::NodeType;
use crate::span::Span;
#[cfg(feature = "alloc")]
use crate::tree::Tree;
use crate::tree::{DuplicateFrame, FixedTree};

const ORIGINAL: u32 = 1;
const MERGEDIN: u32 = 2;
const CONFLICT: u32 = 4;

/// Options controlling reference resolution and map-key merging.
///
/// Defaults: anchors are cleared, original map entries have priority over
/// merged-in entries, expansion is limited to 50 times the original node
/// count. A zero multiplier disables the expansion limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveOptions {
    flags: u32,
    multiplier: u32,
}

impl ResolveOptions {
    const CLEAR: u32 = 1 << 0;
    const WHOLE: u32 = 1 << 1;
    const IGNORE: u32 = 1 << 2;
    const MULTIPLE: u32 = 1 << 3;
    const LAST: u32 = 1 << 4;
    const MERGED: u32 = 1 << 5;
    const ORIGINAL_PRIO: u32 = 1 << 6;
    const KEEP: u32 = 1 << 7;
    const ALWAYS: u32 = 1 << 8;
    const ERR_ORIGINAL: u32 = 1 << 9;
    const ERR_MERGED: u32 = 1 << 10;

    /// Clear key and value anchors after successful resolution.
    pub fn clear_anchors(mut self, enabled: bool) -> Self {
        self.set_flag(Self::CLEAR, enabled);
        self
    }
    /// Make anchors visible before their serialization position.
    pub fn whole_scope(mut self, enabled: bool) -> Self {
        self.set_flag(Self::WHOLE, enabled);
        self
    }
    /// Keep unresolved aliases instead of reporting missing anchors.
    pub fn ignore_missing_anchors(mut self, enabled: bool) -> Self {
        self.set_flag(Self::IGNORE, enabled);
        self
    }
    /// Accept repeated anchor names and select the closest visible anchor.
    pub fn accept_multiple_anchors(mut self, enabled: bool) -> Self {
        self.set_flag(Self::MULTIPLE, enabled);
        self
    }
    /// Select the last repeated-key candidate instead of the first.
    pub fn pick_last(mut self, enabled: bool) -> Self {
        self.set_flag(Self::LAST, enabled);
        self
    }
    /// Give merged-in entries priority over original map entries.
    pub fn priority_mergedin(mut self, enabled: bool) -> Self {
        self.set_flag(Self::MERGED, enabled);
        self
    }
    /// Give original map entries priority over merged-in entries.
    pub fn priority_original(mut self, enabled: bool) -> Self {
        self.set_flag(Self::ORIGINAL_PRIO, enabled);
        self
    }
    /// Keep repeated keys, expanding merge elements without deduplication.
    pub fn keep_repeated_keys(mut self, enabled: bool) -> Self {
        self.set_flag(Self::KEEP, enabled);
        self
    }
    /// Merge repeated keys even in maps without a `<<` merge element.
    pub fn merge_always(mut self, enabled: bool) -> Self {
        self.set_flag(Self::ALWAYS, enabled);
        self
    }
    /// Report repeated keys originally present in the same map.
    pub fn err_repeated_original(mut self, enabled: bool) -> Self {
        self.set_flag(Self::ERR_ORIGINAL | Self::ALWAYS, enabled);
        self
    }
    /// Report conflicts involving merged-in keys.
    pub fn err_repeated_mergedin(mut self, enabled: bool) -> Self {
        self.set_flag(Self::ERR_MERGED, enabled);
        self
    }
    /// Set the maximum resolved-size multiplier; zero disables the limit.
    pub fn max_size_multiplier(mut self, multiplier: u32) -> Self {
        self.multiplier = multiplier;
        self
    }

    fn set_flag(&mut self, flag: u32, enabled: bool) {
        if enabled {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    fn has(self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    fn err_original(self) -> bool {
        self.flags & (Self::ERR_ORIGINAL | Self::ALWAYS) == (Self::ERR_ORIGINAL | Self::ALWAYS)
    }
}

impl Default for ResolveOptions {
    fn default() -> Self {
        ResolveOptions {
            flags: Self::CLEAR | Self::ORIGINAL_PRIO,
            multiplier: 50,
        }
    }
}

/// The category of a reference-resolution failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveErrorKind {
    /// An alias names no visible anchor.
    MissingAnchor,
    /// An anchor name is ambiguous and multiple anchors were not accepted.
    MultipleAnchors,
    /// An alias refers to one of its ancestors.
    CyclicReference,
    /// A key alias refers to a container or to the missing side of a node.
    KeyTargetNotScalar,
    /// A `<<` merge target is not a map.
    MergeTargetNotMap,
    /// A merge sequence contains a non-alias after its first alias.
    MalformedMergeSequence,
    /// The selected repeated-key policy rejects a conflict.
    RepeatedKeys,
    /// Resolving the alias would exceed the configured expansion limit.
    SizeLimitExceeded,
    /// Tree or resolver scratch allocation failed.
    Capacity(CapacityError),
    /// The tree violated a resolver traversal invariant.
    InvalidState,
}

/// A reference-resolution failure and the node at which it was detected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveError {
    /// The failure category.
    pub kind: ResolveErrorKind,
    /// The relevant alias, merge target, or map node.
    pub node: NodeId,
}

impl ResolveError {
    fn new(kind: ResolveErrorKind, node: NodeId) -> Self {
        ResolveError { kind, node }
    }

    fn capacity(node: NodeId, err: CapacityError) -> Self {
        ResolveError::new(ResolveErrorKind::Capacity(err), node)
    }
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self.kind {
            ResolveErrorKind::MissingAnchor => "missing anchor",
            ResolveErrorKind::MultipleAnchors => "multiple anchors",
            ResolveErrorKind::CyclicReference => "cyclic reference",
            ResolveErrorKind::KeyTargetNotScalar => "key references must be to scalars",
            ResolveErrorKind::MergeTargetNotMap => "merge elements must be maps",
            ResolveErrorKind::MalformedMergeSequence => "malformed ref in inheriting seq",
            ResolveErrorKind::RepeatedKeys => "repeated keys",
            ResolveErrorKind::SizeLimitExceeded => "aliasing would exceed max size limit",
            ResolveErrorKind::Capacity(err) => {
                return write!(f, "{err} at node {}", self.node.get());
            }
            ResolveErrorKind::InvalidState => "invalid resolver state",
        };
        write!(f, "{message} at node {}", self.node.get())
    }
}

impl core::error::Error for ResolveError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self.kind {
            ResolveErrorKind::Capacity(ref err) => Some(err),
            _ => None,
        }
    }
}

trait ResolveTree {
    fn size(&self) -> u32;
    fn node_capacity(&self) -> usize;
    fn node(&self, id: NodeId) -> &Node;
    fn node_mut(&mut self, id: NodeId) -> &mut Node;
    fn resolve_span(&self, span: Span) -> Option<&[u8]>;
    fn remove(&mut self, id: NodeId);
    fn remove_children(&mut self, id: NodeId);
    fn move_after(&mut self, id: NodeId, after: Option<NodeId>);
    fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool;
    fn clear_node_anchors(&mut self, id: NodeId);
    fn duplicate_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError>;
    fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError>;
    fn duplicate_children_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError>;

    fn root(&self) -> NodeId {
        NodeId::ROOT
    }

    fn key(&self, id: NodeId) -> Option<&[u8]> {
        let span = self.node(id).key().get()?;
        Some(self.resolve_span(span).unwrap_or(&[]))
    }
}

#[cfg(feature = "alloc")]
impl ResolveTree for Tree {
    fn size(&self) -> u32 {
        Tree::size(self)
    }
    fn node_capacity(&self) -> usize {
        Tree::node_capacity(self)
    }
    fn node(&self, id: NodeId) -> &Node {
        Tree::node(self, id)
    }
    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        Tree::node_mut(self, id)
    }
    fn resolve_span(&self, span: Span) -> Option<&[u8]> {
        Tree::resolve(self, span)
    }
    fn remove(&mut self, id: NodeId) {
        Tree::remove(self, id);
    }
    fn remove_children(&mut self, id: NodeId) {
        Tree::remove_children(self, id);
    }
    fn move_after(&mut self, id: NodeId, after: Option<NodeId>) {
        Tree::move_after(self, id, after);
    }
    fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool {
        Tree::is_ancestor(self, node, ancestor)
    }
    fn clear_node_anchors(&mut self, id: NodeId) {
        Tree::clear_node_anchors(self, id);
    }
    fn duplicate_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.duplicate_using(src, parent, after, stack)
    }
    fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError> {
        Tree::duplicate_contents_with(self, src, dst, stack)
    }
    fn duplicate_children_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.duplicate_children_using(src, parent, after, stack)
    }
}

struct FixedResolveTree<'t, 's> {
    tree: &'t mut FixedTree<'s>,
    source: &'t [u8],
}

impl ResolveTree for FixedResolveTree<'_, '_> {
    fn size(&self) -> u32 {
        self.tree.size()
    }
    fn node_capacity(&self) -> usize {
        self.tree.node_capacity()
    }
    fn node(&self, id: NodeId) -> &Node {
        self.tree.node(id)
    }
    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.tree.node_mut(id)
    }
    fn resolve_span(&self, span: Span) -> Option<&[u8]> {
        self.tree.resolve(span, self.source)
    }
    fn remove(&mut self, id: NodeId) {
        self.tree.remove(id);
    }
    fn remove_children(&mut self, id: NodeId) {
        self.tree.remove_children(id);
    }
    fn move_after(&mut self, id: NodeId, after: Option<NodeId>) {
        self.tree.move_after(id, after);
    }
    fn is_ancestor(&self, node: NodeId, ancestor: NodeId) -> bool {
        self.tree.is_ancestor(node, ancestor)
    }
    fn clear_node_anchors(&mut self, id: NodeId) {
        self.tree.clear_node_anchors(id);
    }
    fn duplicate_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.tree.duplicate_using(src, parent, after, stack)
    }
    fn duplicate_contents_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        dst: NodeId,
        stack: &mut S,
    ) -> Result<(), CapacityError> {
        self.tree.duplicate_contents_with(src, dst, stack)
    }
    fn duplicate_children_with<S: Buf<DuplicateFrame>>(
        &mut self,
        src: NodeId,
        parent: NodeId,
        after: Option<NodeId>,
        stack: &mut S,
    ) -> Result<NodeId, CapacityError> {
        self.tree
            .duplicate_children_using(src, parent, after, stack)
    }
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Anchor {
    name: Option<Span>,
    node: NodeId,
    visit: u32,
    val_anchor: bool,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KnownEntry {
    key: Option<Span>,
    id: NodeId,
    count: u32,
    unique: u32,
    status: u32,
}

struct KnownKeys<'a> {
    entries: Scratch<'a, KnownEntry>,
    order: Scratch<'a, Option<Span>>,
    unique: Scratch<'a, Option<Span>>,
    all: u32,
}

impl KnownKeys<'_> {
    fn start(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.unique.clear();
        self.all = 0;
    }

    fn add(&mut self, key: Option<Span>, id: NodeId, status: u32) -> Result<(), ResolveError> {
        let count = self.entries.len() as u32;
        self.entries
            .push(KnownEntry {
                key,
                id,
                count,
                unique: u32::MAX,
                status,
            })
            .map_err(|err| ResolveError::capacity(id, err.for_resource(Resource::Scratch)))?;
        self.order
            .push(key)
            .map_err(|err| ResolveError::capacity(id, err.for_resource(Resource::Scratch)))?;
        self.all |= status;
        Ok(())
    }

    fn finish<T: ResolveTree>(&mut self, tree: &T) -> Result<(), ResolveError> {
        heap_sort(&mut self.entries, |a, b| {
            compare_spans(tree, a.key, b.key).then(a.count.cmp(&b.count))
        });
        for pos in 0..self.order.len() {
            let key = self.order[pos];
            let Some((lo, hi)) = self.range(tree, key) else {
                continue;
            };
            if self.entries[lo].unique != u32::MAX {
                continue;
            }
            let unique = self.unique.len() as u32;
            self.unique.push(key).map_err(|err| {
                ResolveError::capacity(NodeId::ROOT, err.for_resource(Resource::Scratch))
            })?;
            let status = if hi - lo > 1 { CONFLICT } else { 0 };
            self.all |= status;
            for entry in &mut self.entries[lo..hi] {
                entry.unique = unique;
                entry.status |= status;
            }
        }
        Ok(())
    }

    fn range<T: ResolveTree>(&self, tree: &T, key: Option<Span>) -> Option<(usize, usize)> {
        let lo = self
            .entries
            .partition_point(|entry| compare_spans(tree, entry.key, key) == Ordering::Less);
        let hi = self
            .entries
            .partition_point(|entry| compare_spans(tree, entry.key, key) != Ordering::Greater);
        if lo == hi { None } else { Some((lo, hi)) }
    }

    fn group(&self, unique: usize) -> Option<(usize, usize)> {
        let lo = self
            .entries
            .partition_point(|entry| entry.unique < unique as u32);
        let hi = self
            .entries
            .partition_point(|entry| entry.unique <= unique as u32);
        if lo == hi { None } else { Some((lo, hi)) }
    }

    fn requires_merge(&self) -> bool {
        self.all & MERGEDIN != 0 || self.all & CONFLICT != 0
    }

    fn first_bad_key(&self, opts: ResolveOptions) -> bool {
        for unique in 0..self.unique.len() {
            let Some((lo, hi)) = self.group(unique) else {
                continue;
            };
            let mut originals = 0u32;
            let mut merged = 0u32;
            for entry in &self.entries[lo..hi] {
                if entry.status & CONFLICT == 0 {
                    continue;
                }
                originals += u32::from(entry.status & ORIGINAL != 0);
                merged += u32::from(entry.status & MERGEDIN != 0);
                if (originals > 1 && opts.err_original())
                    || ((merged > 1 || (merged != 0 && originals != 0))
                        && opts.has(ResolveOptions::ERR_MERGED))
                {
                    return true;
                }
            }
        }
        false
    }

    fn select(&self, lo: usize, hi: usize, opts: ResolveOptions) -> usize {
        let mut original: Option<usize> = None;
        let mut merged: Option<usize> = None;
        for idx in lo..hi {
            let entry = self.entries[idx];
            let slot = if entry.status & ORIGINAL != 0 {
                &mut original
            } else {
                &mut merged
            };
            let replace = match *slot {
                None => true,
                Some(previous) => {
                    let previous = self.entries[previous].count;
                    if opts.has(ResolveOptions::LAST) {
                        entry.count > previous
                    } else {
                        entry.count < previous
                    }
                }
            };
            if replace {
                *slot = Some(idx);
            }
        }
        let prio_original = opts.has(ResolveOptions::ORIGINAL_PRIO);
        let prio_merged = opts.has(ResolveOptions::MERGED);
        if prio_original != prio_merged {
            if prio_original {
                original.or(merged)
            } else {
                merged.or(original)
            }
            .unwrap_or(lo)
        } else {
            match (original, merged) {
                (Some(original), Some(merged)) => {
                    let oc = self.entries[original].count;
                    let mc = self.entries[merged].count;
                    if (opts.has(ResolveOptions::LAST) && oc > mc)
                        || (!opts.has(ResolveOptions::LAST) && oc < mc)
                    {
                        original
                    } else {
                        merged
                    }
                }
                (Some(original), None) => original,
                (None, Some(merged)) => merged,
                (None, None) => lo,
            }
        }
    }
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GatherFrame {
    node: NodeId,
    count: u32,
    child: NodeId,
    entered: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ResolveStage {
    #[default]
    Enter,
    Children,
    AfterMerge,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ResolveFrame {
    node: NodeId,
    count: u32,
    child: NodeId,
    stage: ResolveStage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MergeStage {
    #[default]
    Prepare,
    Select,
    WaitSelected,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MergeFrame {
    node: NodeId,
    count: u32,
    index: usize,
    after: NodeId,
    stage: MergeStage,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InsertFrame {
    node: NodeId,
    count: u32,
    child: NodeId,
    after: NodeId,
    changed: bool,
    started: bool,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum Work {
    Resolve(ResolveFrame),
    Merge(MergeFrame),
    Insert(InsertFrame),
}

impl Default for Work {
    fn default() -> Self {
        Work::Resolve(ResolveFrame::default())
    }
}

/// Shared growable/fixed resolver implementation.
#[doc(hidden)]
pub struct Resolver<'a> {
    opts: ResolveOptions,
    anchors: Scratch<'a, Anchor>,
    branch: Scratch<'a, u32>,
    keys: KnownKeys<'a>,
    gather: Scratch<'a, GatherFrame>,
    work: Scratch<'a, Work>,
    clear: Scratch<'a, NodeId>,
    duplicate: Scratch<'a, DuplicateFrame>,
    size_limit: u64,
    has_refs: bool,
}

/// Reusable growable anchor/reference resolver. Scratch allocations are
/// retained between calls. Use [`Tree::resolve_refs`] for one-shot resolution.
#[cfg(feature = "alloc")]
pub type ReferenceResolver = Resolver<'static>;

/// Reusable allocation-free resolver over caller-provided scratch buffers.
pub type FixedReferenceResolver<'a> = Resolver<'a>;

/// Typed buffers borrowed by a [`FixedReferenceResolver`]. Each buffer is an
/// initialized slice; only its logical length is reset between resolutions.
pub struct FixedResolverBuffers<'a> {
    /// Visible anchor lookup entries.
    pub anchors: &'a mut [Anchor],
    /// Per-node branch-size memoization.
    pub branch: &'a mut [u32],
    /// Repeated-key lookup entries.
    pub key_entries: &'a mut [KnownEntry],
    /// Insertion-order repeated-key lookup.
    pub key_order: &'a mut [Option<Span>],
    /// Unique-key lookup.
    pub key_unique: &'a mut [Option<Span>],
    /// Anchor-gathering traversal frames.
    pub gather: &'a mut [GatherFrame],
    /// Resolver work frames.
    pub work: &'a mut [Work],
    /// Anchor-clearing traversal nodes.
    pub clear: &'a mut [NodeId],
    /// Subtree-duplication frames.
    pub duplicate: &'a mut [DuplicateFrame],
}

#[cfg(feature = "alloc")]
impl Default for Resolver<'static> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl Resolver<'static> {
    /// Construct an empty reusable growable resolver.
    pub fn new() -> Self {
        Resolver {
            opts: ResolveOptions::default(),
            anchors: Scratch::growable(),
            branch: Scratch::growable(),
            keys: KnownKeys {
                entries: Scratch::growable(),
                order: Scratch::growable(),
                unique: Scratch::growable(),
                all: 0,
            },
            gather: Scratch::growable(),
            work: Scratch::growable(),
            clear: Scratch::growable(),
            duplicate: Scratch::growable(),
            size_limit: 0,
            has_refs: false,
        }
    }

    /// Resolve aliases and apply the configured map-key policies.
    pub fn resolve(&mut self, tree: &mut Tree, opts: ResolveOptions) -> Result<(), ResolveError> {
        self.resolve_impl(tree, opts)
    }
}

impl<'a> Resolver<'a> {
    /// Construct a fixed resolver borrowing every scratch/lookup buffer.
    pub fn fixed(buffers: FixedResolverBuffers<'a>) -> Self {
        Resolver {
            opts: ResolveOptions::default(),
            anchors: Scratch::fixed(buffers.anchors),
            branch: Scratch::fixed(buffers.branch),
            keys: KnownKeys {
                entries: Scratch::fixed(buffers.key_entries),
                order: Scratch::fixed(buffers.key_order),
                unique: Scratch::fixed(buffers.key_unique),
                all: 0,
            },
            gather: Scratch::fixed(buffers.gather),
            work: Scratch::fixed(buffers.work),
            clear: Scratch::fixed(buffers.clear),
            duplicate: Scratch::fixed(buffers.duplicate),
            size_limit: 0,
            has_refs: false,
        }
    }

    /// Resolve a fixed tree against its caller-owned source without
    /// allocating. Exhaustion reports `ResolveErrorKind::Capacity`.
    pub fn resolve_fixed(
        &mut self,
        tree: &mut FixedTree<'_>,
        source: &[u8],
        opts: ResolveOptions,
    ) -> Result<(), ResolveError> {
        let mut tree = FixedResolveTree { tree, source };
        self.resolve_impl(&mut tree, opts)
    }

    fn resolve_impl<T: ResolveTree>(
        &mut self,
        tree: &mut T,
        opts: ResolveOptions,
    ) -> Result<(), ResolveError> {
        self.opts = opts;
        self.anchors.clear();
        self.keys.start();
        self.has_refs = false;
        self.size_limit = u64::from(tree.size()) * u64::from(opts.multiplier);
        let capacity = tree.node_capacity();
        self.branch.clear();
        self.branch.resize(capacity, 0).map_err(|err| {
            ResolveError::capacity(tree.root(), err.for_resource(Resource::Scratch))
        })?;
        self.gather_anchors(tree)?;
        if self.has_refs || !opts.has(ResolveOptions::KEEP) {
            heap_sort(&mut self.anchors, |a, b| {
                compare_spans(tree, a.name, b.name).then(a.visit.cmp(&b.visit))
            });
            self.resolve_tree(tree)?;
        }
        if opts.has(ResolveOptions::CLEAR) && !self.anchors.is_empty() {
            self.clear_anchors(tree)?;
        }
        Ok(())
    }

    fn push_gather(&mut self, node: NodeId, frame: GatherFrame) -> Result<(), ResolveError> {
        self.gather
            .push(frame)
            .map_err(|err| ResolveError::capacity(node, err.for_resource(Resource::Scratch)))
    }

    fn gather_anchors<T: ResolveTree>(&mut self, tree: &T) -> Result<(), ResolveError> {
        self.gather.clear();
        self.push_gather(
            tree.root(),
            GatherFrame {
                node: tree.root(),
                count: 0,
                child: NodeId::NONE,
                entered: false,
            },
        )?;
        let mut returned = None;
        while !self.gather.is_empty() {
            if let Some(count) = returned.take() {
                let idx = self.gather.len() - 1;
                let mut frame = self.gather[idx];
                frame.count = count;
                frame.child = tree.node(frame.child).raw_next_sibling();
                self.gather[idx] = frame;
                continue;
            }
            let idx = self.gather.len() - 1;
            let mut frame = self.gather[idx];
            if !frame.entered {
                let ty = tree.node(frame.node).ty();
                if ty.has_key_anchor() {
                    self.add_anchor(tree, frame.node, frame.count, false)?;
                } else if ty.is_key_ref() {
                    self.has_refs = true;
                }
                if ty.has_val_anchor() {
                    self.add_anchor(tree, frame.node, frame.count, true)?;
                } else if ty.is_val_ref() {
                    self.has_refs = true;
                }
                frame.entered = true;
                frame.count = frame.count.wrapping_add(1);
                frame.child = tree.node(frame.node).raw_first_child();
                self.gather[idx] = frame;
                continue;
            }
            if frame.child.is_some() {
                self.push_gather(
                    frame.node,
                    GatherFrame {
                        node: frame.child,
                        count: frame.count,
                        child: NodeId::NONE,
                        entered: false,
                    },
                )?;
            } else {
                returned = Some(frame.count);
                self.gather.pop();
            }
        }
        Ok(())
    }

    fn add_anchor<T: ResolveTree>(
        &mut self,
        tree: &T,
        node: NodeId,
        visit: u32,
        val_anchor: bool,
    ) -> Result<(), ResolveError> {
        let name = if val_anchor {
            tree.node(node).val().anchor()
        } else {
            tree.node(node).key().anchor()
        };
        self.anchors
            .push(Anchor {
                name,
                node,
                visit,
                val_anchor,
            })
            .map_err(|err| ResolveError::capacity(node, err.for_resource(Resource::Scratch)))
    }

    fn push_work(&mut self, node: NodeId, work: Work) -> Result<(), ResolveError> {
        self.work
            .push(work)
            .map_err(|err| ResolveError::capacity(node, err.for_resource(Resource::Scratch)))
    }

    fn resolve_tree<T: ResolveTree>(&mut self, tree: &mut T) -> Result<(), ResolveError> {
        self.work.clear();
        self.push_work(
            tree.root(),
            Work::Resolve(ResolveFrame {
                node: tree.root(),
                count: 0,
                child: NodeId::NONE,
                stage: ResolveStage::Enter,
            }),
        )?;
        let mut returned = None;
        let mut merged = None;
        while !self.work.is_empty() {
            if let Some(count) = returned.take() {
                let idx = self.work.len() - 1;
                match self.work[idx] {
                    Work::Resolve(mut frame) if frame.stage == ResolveStage::Children => {
                        frame.count = count;
                        frame.child = tree.node(frame.child).raw_next_sibling();
                        self.work[idx] = Work::Resolve(frame);
                    }
                    Work::Merge(mut frame) if frame.stage == MergeStage::WaitSelected => {
                        frame.count = count.wrapping_add(1);
                        frame.index = frame.index.saturating_add(1);
                        frame.stage = MergeStage::Select;
                        self.work[idx] = Work::Merge(frame);
                    }
                    _ => {
                        return Err(ResolveError::new(
                            ResolveErrorKind::InvalidState,
                            tree.root(),
                        ));
                    }
                }
                continue;
            }
            if let Some(changed) = merged.take() {
                let idx = self.work.len() - 1;
                let Work::Resolve(mut frame) = self.work[idx] else {
                    return Err(ResolveError::new(
                        ResolveErrorKind::InvalidState,
                        tree.root(),
                    ));
                };
                if changed {
                    self.work.pop();
                    returned = Some(frame.count.wrapping_add(1));
                } else {
                    frame.count = frame.count.wrapping_add(1);
                    frame.child = tree.node(frame.node).raw_first_child();
                    frame.stage = ResolveStage::Children;
                    self.work[idx] = Work::Resolve(frame);
                }
                continue;
            }
            let idx = self.work.len() - 1;
            match self.work[idx] {
                Work::Resolve(mut frame) => match frame.stage {
                    ResolveStage::Enter => {
                        let ty = tree.node(frame.node).ty();
                        if ty.is_key_ref() {
                            if let Some(anchor) =
                                self.lookup_anchor(tree, frame.node, frame.count, false)?
                            {
                                self.handle_key_ref(tree, frame.node, anchor)?;
                            }
                        }
                        if ty.is_val_ref() {
                            if let Some(anchor) =
                                self.lookup_anchor(tree, frame.node, frame.count, true)?
                            {
                                self.handle_val_ref(tree, frame.node, anchor)?;
                            }
                        } else if ty.is_map() {
                            frame.stage = ResolveStage::AfterMerge;
                            self.work[idx] = Work::Resolve(frame);
                            if self.opts.has(ResolveOptions::KEEP) {
                                self.push_work(
                                    frame.node,
                                    Work::Insert(InsertFrame {
                                        node: frame.node,
                                        count: frame.count,
                                        child: NodeId::NONE,
                                        after: NodeId::NONE,
                                        changed: false,
                                        started: false,
                                    }),
                                )?;
                            } else {
                                self.push_work(
                                    frame.node,
                                    Work::Merge(MergeFrame {
                                        node: frame.node,
                                        count: frame.count,
                                        index: 0,
                                        after: NodeId::NONE,
                                        stage: MergeStage::Prepare,
                                    }),
                                )?;
                            }
                            continue;
                        }
                        frame.count = frame.count.wrapping_add(1);
                        frame.child = tree.node(frame.node).raw_first_child();
                        frame.stage = ResolveStage::Children;
                        self.work[idx] = Work::Resolve(frame);
                    }
                    ResolveStage::Children => {
                        if frame.child.is_some() {
                            self.push_work(
                                frame.node,
                                Work::Resolve(ResolveFrame {
                                    node: frame.child,
                                    count: frame.count,
                                    child: NodeId::NONE,
                                    stage: ResolveStage::Enter,
                                }),
                            )?;
                        } else {
                            self.work.pop();
                            returned = Some(frame.count);
                        }
                    }
                    ResolveStage::AfterMerge => {
                        return Err(ResolveError::new(
                            ResolveErrorKind::InvalidState,
                            frame.node,
                        ));
                    }
                },
                Work::Merge(mut frame) => match frame.stage {
                    MergeStage::Prepare => {
                        if !self.requires_merge(tree, frame.node, frame.count)? {
                            self.work.pop();
                            merged = Some(false);
                        } else {
                            frame.stage = MergeStage::Select;
                            self.work[idx] = Work::Merge(frame);
                        }
                    }
                    MergeStage::Select => {
                        if frame.index >= self.keys.unique.len() {
                            self.work.pop();
                            merged = Some(true);
                            continue;
                        }
                        let Some((lo, hi)) = self.keys.group(frame.index) else {
                            self.work.pop();
                            merged = Some(true);
                            continue;
                        };
                        let selected_idx = self.keys.select(lo, hi, self.opts);
                        let selected = self.entries_copy(selected_idx);
                        let mut done = false;
                        for entry_idx in lo..hi {
                            let entry = self.entries_copy(entry_idx);
                            if entry.status & ORIGINAL == 0 {
                                continue;
                            }
                            if entry_idx != selected_idx {
                                if !done {
                                    done = true;
                                    let dst = entry.id;
                                    if selected.status & ORIGINAL != 0 {
                                        let prev = tree.node(dst).raw_prev_sibling();
                                        tree.move_after(selected.id, prev.into_option());
                                        tree.remove(dst);
                                        frame.after = dst;
                                    } else {
                                        tree.remove_children(dst);
                                        self.check_size_limit(tree, selected.id)?;
                                        tree.duplicate_contents_with(
                                            selected.id,
                                            dst,
                                            &mut self.duplicate,
                                        )
                                        .map_err(|err| ResolveError::capacity(selected.id, err))?;
                                        self.grow_branch(tree, selected.id)?;
                                        frame.after = dst;
                                    }
                                } else {
                                    tree.remove(entry.id);
                                }
                            } else if !done {
                                done = true;
                                frame.after = selected.id;
                            }
                        }
                        if !done {
                            self.check_size_limit(tree, selected.id)?;
                            frame.after = tree
                                .duplicate_with(
                                    selected.id,
                                    frame.node,
                                    frame.after.into_option(),
                                    &mut self.duplicate,
                                )
                                .map_err(|err| ResolveError::capacity(selected.id, err))?;
                            self.grow_branch(tree, selected.id)?;
                        }
                        if selected.status & ORIGINAL != 0 {
                            frame.stage = MergeStage::WaitSelected;
                            self.work[idx] = Work::Merge(frame);
                            self.push_work(
                                selected.id,
                                Work::Resolve(ResolveFrame {
                                    node: selected.id,
                                    count: frame.count,
                                    child: NodeId::NONE,
                                    stage: ResolveStage::Enter,
                                }),
                            )?;
                        } else {
                            frame.count = frame.count.wrapping_add(1);
                            frame.index = frame.index.saturating_add(1);
                            self.work[idx] = Work::Merge(frame);
                        }
                    }
                    MergeStage::WaitSelected => {
                        return Err(ResolveError::new(
                            ResolveErrorKind::InvalidState,
                            frame.node,
                        ));
                    }
                },
                Work::Insert(mut frame) => {
                    if !frame.started {
                        frame.started = true;
                        frame.child = tree.node(frame.node).raw_first_child();
                    }
                    if frame.child.is_none() {
                        self.work.pop();
                        merged = Some(frame.changed);
                        continue;
                    }
                    let child = frame.child;
                    if !self.is_merge_elm(tree, child)? {
                        frame.count = frame.count.wrapping_add(self.branch_size(tree, child)?);
                        frame.child = tree.node(child).raw_next_sibling();
                    } else {
                        frame.changed = true;
                        frame.after = child;
                        if tree.node(child).ty().has_val() {
                            frame.after = self.insert_merge_node(
                                tree,
                                frame.node,
                                child,
                                frame.after,
                                frame.count,
                            )?;
                        } else {
                            let mut grandchild = tree.node(child).raw_first_child();
                            while grandchild.is_some() {
                                if !tree.node(grandchild).ty().is_val_ref() {
                                    return Err(ResolveError::new(
                                        ResolveErrorKind::MalformedMergeSequence,
                                        grandchild,
                                    ));
                                }
                                frame.after = self.insert_merge_node(
                                    tree,
                                    frame.node,
                                    grandchild,
                                    frame.after,
                                    frame.count,
                                )?;
                                grandchild = tree.node(grandchild).raw_next_sibling();
                            }
                        }
                        frame.child = tree.node(child).raw_next_sibling();
                        tree.remove(child);
                    }
                    frame.count = frame.count.wrapping_add(1);
                    self.work[idx] = Work::Insert(frame);
                }
            }
        }
        Ok(())
    }

    fn entries_copy(&self, idx: usize) -> KnownEntry {
        self.keys.entries[idx]
    }

    fn grow_branch<T: ResolveTree>(&mut self, tree: &T, node: NodeId) -> Result<(), ResolveError> {
        let capacity = tree.node_capacity();
        if self.branch.len() < capacity {
            self.branch
                .resize(capacity, 0)
                .map_err(|err| ResolveError::capacity(node, err.for_resource(Resource::Scratch)))?;
        }
        Ok(())
    }

    fn branch_size<T: ResolveTree>(&mut self, tree: &T, node: NodeId) -> Result<u32, ResolveError> {
        if self.branch.get(node.index()).copied().unwrap_or(0) != 0 {
            return Ok(self.branch[node.index()]);
        }
        self.gather.clear();
        self.push_gather(
            node,
            GatherFrame {
                node,
                count: 0,
                child: NodeId::NONE,
                entered: false,
            },
        )?;
        while let Some(stage) = self.gather.pop() {
            let current = stage.node;
            if !stage.entered {
                if self.branch.get(current.index()).copied().unwrap_or(0) != 0 {
                    continue;
                }
                self.push_gather(
                    current,
                    GatherFrame {
                        node: current,
                        count: 0,
                        child: NodeId::NONE,
                        entered: true,
                    },
                )?;
                let mut child = tree.node(current).raw_first_child();
                while child.is_some() {
                    self.push_gather(
                        child,
                        GatherFrame {
                            node: child,
                            count: 0,
                            child: NodeId::NONE,
                            entered: false,
                        },
                    )?;
                    child = tree.node(child).raw_next_sibling();
                }
            } else {
                let mut size = 1u32;
                let mut child = tree.node(current).raw_first_child();
                while child.is_some() {
                    size = size.wrapping_add(self.branch.get(child.index()).copied().unwrap_or(0));
                    child = tree.node(child).raw_next_sibling();
                }
                if let Some(slot) = self.branch.get_mut(current.index()) {
                    *slot = size;
                }
            }
        }
        Ok(self.branch.get(node.index()).copied().unwrap_or(1))
    }

    fn check_size_limit<T: ResolveTree>(
        &mut self,
        tree: &mut T,
        node: NodeId,
    ) -> Result<(), ResolveError> {
        if self.size_limit == 0 {
            return Ok(());
        }
        let branch = self.branch_size(tree, node)?;
        let next = u64::from(tree.size()) + u64::from(branch);
        if next > self.size_limit {
            return Err(ResolveError::new(ResolveErrorKind::SizeLimitExceeded, node));
        }
        Ok(())
    }

    fn lookup_anchor<T: ResolveTree>(
        &self,
        tree: &T,
        ref_node: NodeId,
        visit: u32,
        val_ref: bool,
    ) -> Result<Option<Anchor>, ResolveError> {
        let name = if val_ref {
            tree.node(ref_node).val().anchor()
        } else {
            tree.node(ref_node).key().anchor()
        };
        let lo = self
            .anchors
            .partition_point(|anchor| compare_spans(tree, anchor.name, name) == Ordering::Less);
        let hi = self
            .anchors
            .partition_point(|anchor| compare_spans(tree, anchor.name, name) != Ordering::Greater);
        let count = hi - lo;
        let mut found = None;
        match count.cmp(&1) {
            Ordering::Equal => {
                let anchor = self.anchors[lo];
                if visit >= anchor.visit || self.opts.has(ResolveOptions::WHOLE) {
                    found = Some(anchor);
                }
            }
            Ordering::Greater => {
                if !self.opts.has(ResolveOptions::MULTIPLE) {
                    return Err(ResolveError::new(
                        ResolveErrorKind::MultipleAnchors,
                        ref_node,
                    ));
                }
                for idx in (lo..hi).rev() {
                    if self.anchors[idx].visit <= visit {
                        found = Some(self.anchors[idx]);
                        break;
                    }
                }
                if found.is_none() && self.opts.has(ResolveOptions::WHOLE) {
                    let mut closest = None;
                    let mut delta = u32::MAX;
                    for &anchor in &self.anchors[lo..hi] {
                        let distance = anchor.visit.abs_diff(visit);
                        if distance < delta {
                            delta = distance;
                            closest = Some(anchor);
                        }
                    }
                    found = closest;
                }
            }
            Ordering::Less => {}
        }
        if let Some(anchor) = found {
            if tree.is_ancestor(ref_node, anchor.node) {
                return Err(ResolveError::new(
                    ResolveErrorKind::CyclicReference,
                    ref_node,
                ));
            }
            return Ok(Some(anchor));
        }
        if self.opts.has(ResolveOptions::IGNORE) {
            Ok(None)
        } else {
            Err(ResolveError::new(ResolveErrorKind::MissingAnchor, ref_node))
        }
    }

    fn handle_key_ref<T: ResolveTree>(
        &self,
        tree: &mut T,
        ref_node: NodeId,
        anchor: Anchor,
    ) -> Result<(), ResolveError> {
        let target_ty = tree.node(anchor.node).ty();
        let has_scalar = if anchor.val_anchor {
            target_ty.has_val()
        } else {
            target_ty.has_key()
        };
        if !has_scalar {
            return Err(ResolveError::new(
                ResolveErrorKind::KeyTargetNotScalar,
                ref_node,
            ));
        }
        let source = tree.node(anchor.node);
        let (scalar, style) = if anchor.val_anchor {
            (source.val().get(), target_ty.val_style().bits() >> 1)
        } else {
            (source.key().get(), target_ty.key_style().bits())
        };
        let target = tree.node_mut(ref_node);
        target.key_mut().set(scalar);
        target.ty_mut().add(NodeType::KEY);
        target.ty_mut().add(NodeType::from_bits(style));
        target.ty_mut().rem(NodeType::KEYREF);
        Ok(())
    }

    fn handle_val_ref<T: ResolveTree>(
        &mut self,
        tree: &mut T,
        ref_node: NodeId,
        anchor: Anchor,
    ) -> Result<(), ResolveError> {
        let target_ty = tree.node(anchor.node).ty();
        if anchor.val_anchor {
            self.check_size_limit(tree, anchor.node)?;
            let old = tree.node(ref_node).ty();
            tree.duplicate_contents_with(anchor.node, ref_node, &mut self.duplicate)
                .map_err(|err| ResolveError::capacity(anchor.node, err))?;
            self.grow_branch(tree, anchor.node)?;
            let remove =
                NodeType::VAL_STYLE | NodeType::CONTAINER_STYLE | NodeType::VAL | NodeType::VALREF;
            let inherit = NodeType::VAL_STYLE
                | NodeType::CONTAINER_STYLE
                | NodeType::VAL
                | NodeType::SEQ
                | NodeType::MAP;
            let next = (old & !remove) | (target_ty & inherit);
            tree.node_mut(ref_node).ty_mut().set(next);
        } else {
            let source = tree.node(anchor.node);
            let scalar = source.key().get();
            let style = target_ty.key_style().bits() << 1;
            let target = tree.node_mut(ref_node);
            target.val_mut().set(scalar);
            target.ty_mut().add(NodeType::VAL);
            target.ty_mut().add(NodeType::from_bits(style));
        }
        tree.node_mut(ref_node).ty_mut().rem(NodeType::VALREF);
        Ok(())
    }

    fn is_merge_elm<T: ResolveTree>(&self, tree: &T, child: NodeId) -> Result<bool, ResolveError> {
        let ty = tree.node(child).ty();
        if ty.is_key_quoted() || tree.key(child) != Some(b"<<") {
            return Ok(false);
        }
        if ty.is_val_ref() {
            return Ok(true);
        }
        if ty.is_seq() {
            let mut found = false;
            let mut grandchild = tree.node(child).raw_first_child();
            while grandchild.is_some() {
                if tree.node(grandchild).ty().is_val_ref() {
                    found = true;
                } else if found {
                    return Err(ResolveError::new(
                        ResolveErrorKind::MalformedMergeSequence,
                        grandchild,
                    ));
                }
                grandchild = tree.node(grandchild).raw_next_sibling();
            }
            return Ok(found);
        }
        Ok(false)
    }

    fn has_merge_elms<T: ResolveTree>(&self, tree: &T, node: NodeId) -> Result<bool, ResolveError> {
        let mut child = tree.node(node).raw_first_child();
        while child.is_some() {
            if self.is_merge_elm(tree, child)? {
                return Ok(true);
            }
            child = tree.node(child).raw_next_sibling();
        }
        Ok(false)
    }

    fn add_keys_mergedin<T: ResolveTree>(
        &mut self,
        tree: &T,
        ref_node: NodeId,
        visit: u32,
    ) -> Result<bool, ResolveError> {
        let Some(anchor) = self.lookup_anchor(tree, ref_node, visit, true)? else {
            return Ok(false);
        };
        if !tree.node(anchor.node).ty().is_map() {
            return Err(ResolveError::new(
                ResolveErrorKind::MergeTargetNotMap,
                anchor.node,
            ));
        }
        let mut child = tree.node(anchor.node).raw_first_child();
        while child.is_some() {
            self.keys
                .add(tree.node(child).key().get(), child, MERGEDIN)?;
            child = tree.node(child).raw_next_sibling();
        }
        Ok(true)
    }

    fn requires_merge<T: ResolveTree>(
        &mut self,
        tree: &mut T,
        node: NodeId,
        mut visit: u32,
    ) -> Result<bool, ResolveError> {
        if !self.opts.has(ResolveOptions::ALWAYS) && !self.has_merge_elms(tree, node)? {
            return Ok(false);
        }
        self.keys.start();
        let mut child = tree.node(node).raw_first_child();
        while child.is_some() {
            if !self.is_merge_elm(tree, child)? {
                self.keys
                    .add(tree.node(child).key().get(), child, ORIGINAL)?;
                visit = visit.wrapping_add(self.branch_size(tree, child)?);
                child = tree.node(child).raw_next_sibling();
            } else {
                let ty = tree.node(child).ty();
                let mut all_anchors = true;
                if ty.has_val() {
                    all_anchors = self.add_keys_mergedin(tree, child, visit)?;
                } else {
                    let mut grandchild = tree.node(child).raw_first_child();
                    while grandchild.is_some() {
                        visit = visit.wrapping_add(1);
                        if !self.add_keys_mergedin(tree, grandchild, visit)? {
                            all_anchors = false;
                            break;
                        }
                        grandchild = tree.node(grandchild).raw_next_sibling();
                    }
                }
                let next = tree.node(child).raw_next_sibling();
                if all_anchors {
                    tree.remove(child);
                }
                child = next;
            }
            visit = visit.wrapping_add(1);
        }
        self.keys.finish(tree)?;
        if !self.keys.requires_merge() {
            return Ok(false);
        }
        if self.keys.first_bad_key(self.opts) {
            return Err(ResolveError::new(ResolveErrorKind::RepeatedKeys, node));
        }
        Ok(true)
    }

    fn insert_merge_node<T: ResolveTree>(
        &mut self,
        tree: &mut T,
        dst_map: NodeId,
        ref_node: NodeId,
        after: NodeId,
        visit: u32,
    ) -> Result<NodeId, ResolveError> {
        let Some(anchor) = self.lookup_anchor(tree, ref_node, visit, true)? else {
            return Err(ResolveError::new(ResolveErrorKind::MissingAnchor, ref_node));
        };
        if !tree.node(anchor.node).ty().is_map() {
            return Err(ResolveError::new(
                ResolveErrorKind::MergeTargetNotMap,
                anchor.node,
            ));
        }
        self.check_size_limit(tree, anchor.node)?;
        let last = tree
            .duplicate_children_with(
                anchor.node,
                dst_map,
                after.into_option(),
                &mut self.duplicate,
            )
            .map_err(|err| ResolveError::capacity(anchor.node, err))?;
        self.grow_branch(tree, anchor.node)?;
        Ok(last)
    }

    fn clear_anchors<T: ResolveTree>(&mut self, tree: &mut T) -> Result<(), ResolveError> {
        self.clear.clear();
        self.clear.push(tree.root()).map_err(|err| {
            ResolveError::capacity(tree.root(), err.for_resource(Resource::Scratch))
        })?;
        while let Some(node) = self.clear.pop() {
            tree.clear_node_anchors(node);
            let mut child = tree.node(node).raw_first_child();
            while child.is_some() {
                self.clear.push(child).map_err(|err| {
                    ResolveError::capacity(child, err.for_resource(Resource::Scratch))
                })?;
                child = tree.node(child).raw_next_sibling();
            }
        }
        Ok(())
    }
}

#[cfg(feature = "alloc")]
impl Tree {
    /// Resolve aliases, merge elements and repeated keys with a one-shot
    /// resolver. For repeated calls, retain a [`ReferenceResolver`] to reuse
    /// its scratch allocations.
    pub fn resolve_refs(&mut self, opts: ResolveOptions) -> Result<(), ResolveError> {
        ReferenceResolver::new().resolve(self, opts)
    }
}

fn span_bytes<T: ResolveTree>(tree: &T, span: Option<Span>) -> &[u8] {
    match span {
        Some(span) => tree.resolve_span(span).unwrap_or(&[]),
        None => &[],
    }
}

fn compare_spans<T: ResolveTree>(tree: &T, a: Option<Span>, b: Option<Span>) -> Ordering {
    span_bytes(tree, a).cmp(span_bytes(tree, b))
}

/// Sort `values` in place according to `less`.
fn heap_sort<T, F>(values: &mut [T], mut less: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    let mut count = values.len();
    let mut start = count / 2;
    while count > 1 {
        if start != 0 {
            start -= 1;
        } else {
            count -= 1;
            values.swap(0, count);
        }
        let mut root = start;
        let mut child = 2 * root + 1;
        while child < count {
            if child + 1 < count && less(&values[child], &values[child + 1]) == Ordering::Less {
                child += 1;
            }
            if less(&values[root], &values[child]) == Ordering::Less {
                values.swap(root, child);
                root = child;
            } else {
                break;
            }
            child = 2 * root + 1;
        }
    }
}
