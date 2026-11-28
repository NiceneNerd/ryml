use ryml::{ReferenceResolver, ResolveOptions, parse};

use crate::{document, emit_json_bounded, emit_yaml_bounded, inspect_tree};

pub fn yaml_tree(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let Ok(tree) = parse::parse_tree(src) else {
        return;
    };
    inspect_tree(&tree);
    std::hint::black_box(emit_yaml_bounded(&tree, tree.root()));
    std::hint::black_box(emit_json_bounded(&tree, tree.root()));
}

pub fn json_tree(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let Ok(tree) = parse::parse_json_tree(src) else {
        return;
    };
    inspect_tree(&tree);
    std::hint::black_box(emit_json_bounded(&tree, tree.root()));
    std::hint::black_box(emit_yaml_bounded(&tree, tree.root()));
}

pub fn parse_emit_parse(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };

    if let Ok(tree) = parse::parse_tree(src) {
        let root = tree.root();
        if let Some(emitted) = emit_yaml_bounded(&tree, root)
            && let Ok(reparsed) = parse::parse_tree(&emitted)
        {
            std::hint::black_box(emit_yaml_bounded(&reparsed, reparsed.root()));
        }
        if let Some(emitted) = emit_json_bounded(&tree, root)
            && let Ok(reparsed) = parse::parse_json_tree(&emitted)
        {
            std::hint::black_box(emit_json_bounded(&reparsed, reparsed.root()));
        }
    }

    if let Ok(tree) = parse::parse_json_tree(src)
        && let Some(emitted) = emit_json_bounded(&tree, tree.root())
    {
        if let Ok(reparsed) = parse::parse_json_tree(&emitted) {
            std::hint::black_box(emit_json_bounded(&reparsed, reparsed.root()));
        }
    }
}

pub(crate) fn resolve_options(src: &[u8]) -> ResolveOptions {
    let flags = src.first().copied().unwrap_or(0);
    ResolveOptions::default()
        .clear_anchors(flags & 1 == 0)
        .whole_scope(flags & 2 != 0)
        .ignore_missing_anchors(flags & 4 != 0)
        .accept_multiple_anchors(flags & 8 != 0)
        .pick_last(flags & 16 != 0)
        .keep_repeated_keys(flags & 32 != 0)
        // Alias expansion is capped independently of the input-size limit.
        .max_size_multiplier(4)
}

pub fn resolve(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    let Ok(mut tree) = parse::parse_tree(src) else {
        return;
    };
    let mut resolver = ReferenceResolver::new();
    let _ = std::hint::black_box(resolver.resolve(&mut tree, resolve_options(src)));
    inspect_tree(&tree);
}
