//! Harness bodies shared by the cargo-fuzz binaries.
//!
//! Input and output limits keep a single libFuzzer iteration from exhausting
//! the fuzzing process. They are harness limits, not `catch_unwind` wrappers:
//! parser and library panics still abort the fuzzer and produce a reproducer.

mod events;
mod fixed;
mod mutations;
mod scalars;
mod trees;

pub use events::{json_ints_noresize, json_ints_resize, yaml_ints_noresize, yaml_ints_resize};
pub use fixed::fixed_capacity;
pub use mutations::tree_mutations;
pub use scalars::scalar_filters_conversions;
pub use trees::{json_tree, parse_emit_parse, resolve, yaml_tree};

use ryml::{EmitOptions, NodeId, Tree, emit_json, emit_yaml};

pub(crate) const MAX_INPUT: usize = 32 * 1024;
pub(crate) const MAX_OUTPUT: usize = 1024 * 1024;
pub(crate) const MAX_DEPTH: u32 = 64;
pub(crate) const MAX_FIXED_NODES: usize = 8192;

pub(crate) fn document(data: &[u8]) -> Option<&[u8]> {
    (data.len() <= MAX_INPUT).then_some(data)
}

pub(crate) fn emit_yaml_bounded(tree: &Tree, id: NodeId) -> Option<Vec<u8>> {
    let opts = EmitOptions::default().max_depth(MAX_DEPTH);
    let mut empty = [];
    let required = emit_yaml(tree, id, opts, &mut empty).ok()?.required;
    if required > MAX_OUTPUT {
        return None;
    }
    let mut out = vec![0; required];
    let result = emit_yaml(tree, id, opts, &mut out).ok()?;
    result.is_complete().then_some(out)
}

pub(crate) fn emit_json_bounded(tree: &Tree, id: NodeId) -> Option<Vec<u8>> {
    let opts = EmitOptions::default().max_depth(MAX_DEPTH);
    let mut empty = [];
    let required = emit_json(tree, id, opts, &mut empty).ok()?.required;
    if required > MAX_OUTPUT {
        return None;
    }
    let mut out = vec![0; required];
    let result = emit_json(tree, id, opts, &mut out).ok()?;
    result.is_complete().then_some(out)
}

pub(crate) fn inspect_tree(tree: &Tree) {
    for index in 0..tree.size() {
        let id = NodeId::new(index);
        std::hint::black_box((
            tree.key(id),
            tree.val(id),
            tree.key_tag(id),
            tree.val_tag(id),
            tree.key_anchor(id),
            tree.val_anchor(id),
            tree.key_ref(id),
            tree.val_ref(id),
            tree.num_children(id),
        ));
        let _ = std::hint::black_box(tree.read_key::<i64>(id));
        let _ = std::hint::black_box(tree.read_val::<i64>(id));
        let _ = std::hint::black_box(tree.read_val::<f64>(id));
    }
}

/// Recursive tree operations (notably merge and reorder) get a conservative
/// depth budget. Parsing, event recording and reference resolution are
/// iterative and do not use this filter.
pub(crate) fn within_depth(tree: &Tree) -> bool {
    let mut stack = vec![(tree.root(), 0u32)];
    while let Some((id, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return false;
        }
        for child in tree.children(id) {
            stack.push((child, depth + 1));
        }
    }
    true
}
