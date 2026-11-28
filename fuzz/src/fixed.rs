use ryml::parse::{self, FixedParserScratch, ParseError, ParserOptions, State, TagCacheEntry};
use ryml::{
    Anchor, CapacityError, DuplicateFrame, FixedReferenceResolver, FixedResolverBuffers, FixedTree,
    FixedTreeScratch, GatherFrame, KnownEntry, Node, NodeId, Work, emit_fixed_json,
    emit_fixed_yaml,
};

use crate::trees::resolve_options;
use crate::{MAX_FIXED_NODES, MAX_OUTPUT, document, within_depth};

#[derive(Debug)]
enum FixedAttemptError {
    Tree(CapacityError),
    Parse(ParseError),
}

struct FixedTreeSummary {
    size: u32,
    source: Vec<u8>,
    arena: Vec<u8>,
}

#[allow(clippy::too_many_arguments)]
fn fixed_tree_attempt(
    src: &[u8],
    json: bool,
    opts: ParserOptions,
    node_cap: usize,
    arena_cap: usize,
    state_cap: usize,
    tag_cap: usize,
    location_cap: usize,
) -> Result<FixedTreeSummary, FixedAttemptError> {
    let mut source = src.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); state_cap];
    let mut tags = vec![TagCacheEntry::default(); tag_cap];
    let mut locations = vec![0; location_cap];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = FixedTree::with_locations(&mut nodes, &mut arena, &mut locations)
        .map_err(FixedAttemptError::Tree)?;
    let tree = if json {
        parse::parse_fixedjson_tree_with(tree, &mut source, &mut scratch, opts)
    } else {
        parse::parse_fixed_tree_with(tree, &mut source, &mut scratch, opts)
    }
    .map_err(FixedAttemptError::Parse)?;

    // Exercise the fixed emitters with both a counting and an exact buffer.
    let opts = ryml::EmitOptions::default().max_depth(crate::MAX_DEPTH);
    let mut empty = [];
    let sizing = if json {
        emit_fixed_json(&tree, &source, tree.root(), opts, &mut empty)
    } else {
        emit_fixed_yaml(&tree, &source, tree.root(), opts, &mut empty)
    };
    if let Ok(sizing) = sizing
        && sizing.required <= MAX_OUTPUT
    {
        let required = sizing.required;
        let mut out = vec![0; required];
        let emitted = if json {
            emit_fixed_json(&tree, &source, tree.root(), opts, &mut out)
        } else {
            emit_fixed_yaml(&tree, &source, tree.root(), opts, &mut out)
        };
        if let Ok(emitted) = emitted {
            assert!(emitted.is_complete());
            std::hint::black_box(emitted.bytes);
        }
    }

    Ok(FixedTreeSummary {
        size: tree.size(),
        source,
        arena: tree.arena().to_vec(),
    })
}

fn location_capacity(src: &[u8], opts: ParserOptions) -> usize {
    if opts.locations_enabled() {
        (1 + src.iter().filter(|&&byte| byte == b'\n').count()).max(16)
    } else {
        0
    }
}

fn check_fixed_parser(src: &[u8], json: bool) {
    let opts = ParserOptions::default()
        .locations(true)
        .resolve_tags(true)
        .resolve_tags_all(true);
    let owning = if json {
        parse::parse_json_tree_with(src, opts)
    } else {
        parse::parse_tree_with(src, opts)
    };
    let state_cap = src.len() + 16;
    let tag_cap = src.len() + 16;
    let location_cap = location_capacity(src, opts);
    let arena_cap = src.len().saturating_mul(4).saturating_add(64);

    match owning {
        Err(expected) => {
            if src.len() + 16 > MAX_FIXED_NODES {
                return;
            }
            match fixed_tree_attempt(
                src,
                json,
                opts,
                src.len() + 16,
                arena_cap,
                state_cap,
                tag_cap,
                location_cap,
            ) {
                Err(FixedAttemptError::Parse(actual)) => {
                    assert_eq!(actual.pos, expected.pos)
                }
                Err(FixedAttemptError::Tree(err)) => {
                    panic!("generous fixed tree construction failed: {err}")
                }
                Ok(_) => panic!("fixed tree parser accepted input rejected by growable parser"),
            }
        }
        Ok(owned) => {
            // The owning high-water capacity also covers transient nodes that
            // are later released while empty containers are cleaned up.
            let node_cap = owned.node_capacity().max(owned.size() as usize);
            let arena_cap = owned.arena().len();
            if node_cap > MAX_FIXED_NODES || arena_cap > MAX_OUTPUT {
                return;
            }
            // Undersized tree/arena buffers may fail fast, but must not panic.
            let _ = std::hint::black_box(fixed_tree_attempt(
                src,
                json,
                opts,
                node_cap / 2,
                arena_cap / 2,
                state_cap,
                tag_cap,
                location_cap,
            ));
            let exact = fixed_tree_attempt(
                src,
                json,
                opts,
                node_cap,
                arena_cap,
                state_cap,
                tag_cap,
                location_cap,
            );
            match exact {
                Ok(actual) => {
                    assert_eq!(actual.size, owned.size());
                    assert_eq!(actual.arena, owned.arena());
                    assert_eq!(actual.source, owned.source().unwrap_or(&[]));
                }
                Err(err) => panic!("sufficient fixed tree buffers failed: {err:?}"),
            }
        }
    }
}

fn fixed_mutations(src: &[u8]) {
    let Ok(owned) = parse::parse_tree(src) else {
        return;
    };
    if !within_depth(&owned) {
        return;
    }
    let initial_cap = owned.node_capacity().max(owned.size() as usize);
    let Some(node_cap) = initial_cap.checked_mul(2).and_then(|n| n.checked_add(16)) else {
        return;
    };
    if node_cap > MAX_FIXED_NODES {
        return;
    }
    let arena_cap = owned.arena().len().saturating_add(64);
    if arena_cap > MAX_OUTPUT {
        return;
    }

    let mut source = src.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); src.len() + 16];
    let mut tags = vec![TagCacheEntry::default(); src.len() + 16];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = match FixedTree::new(&mut nodes, &mut arena) {
        Ok(tree) => tree,
        Err(_) => return,
    };
    let mut tree = match parse::parse_fixed_tree(tree, &mut source, &mut parser_scratch) {
        Ok(tree) => tree,
        Err(err) => panic!("fixed mutation setup failed: {err}"),
    };
    let root = tree.root();
    let first = tree.node(root).first_child();
    let second = first.and_then(|id| tree.node(id).next_sibling());
    let appended = tree.append_child(root).ok();
    if let Some(second) = second {
        tree.move_after(second, None);
    }
    if let Some(first) = first {
        let mut frames = vec![DuplicateFrame::default(); src.len() + 16];
        let mut scratch = FixedTreeScratch::new(&mut frames);
        let _ = std::hint::black_box(tree.duplicate_with(first, root, None, &mut scratch));
    }
    if let Some(appended) = appended {
        tree.remove(appended);
    }
    std::hint::black_box((tree.size(), tree.arena()));
}

fn fixed_resolver(src: &[u8]) {
    let opts = resolve_options(src);
    let Ok(mut owned) = parse::parse_tree(src) else {
        return;
    };
    let initial_arena = owned.arena().len();
    if owned.resolve_refs(opts).is_err() {
        return;
    }
    let final_arena = owned.arena().to_vec();
    let final_size = owned.size();
    let node_cap = owned.node_capacity().max(final_size as usize);
    if node_cap > MAX_FIXED_NODES || initial_arena > MAX_OUTPUT {
        return;
    }

    let mut source = src.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; initial_arena];
    let mut states = vec![State::default(); src.len() + 16];
    let mut tags = vec![TagCacheEntry::default(); src.len() + 16];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = match FixedTree::new(&mut nodes, &mut arena) {
        Ok(tree) => tree,
        Err(_) => return,
    };
    let mut tree = match parse::parse_fixed_tree(tree, &mut source, &mut parser_scratch) {
        Ok(tree) => tree,
        Err(err) => panic!("fixed resolver parse setup failed: {err}"),
    };

    let scratch_len = src.len() + 2 * node_cap + 64;
    let mut anchors = vec![Anchor::default(); scratch_len];
    let mut branch = vec![0; node_cap];
    let mut key_entries = vec![KnownEntry::default(); scratch_len];
    let mut key_order = vec![None; scratch_len];
    let mut key_unique = vec![None; scratch_len];
    let mut gather = vec![GatherFrame::default(); scratch_len];
    let mut work = vec![Work::default(); scratch_len];
    let mut clear = vec![NodeId::default(); scratch_len];
    let mut duplicate = vec![DuplicateFrame::default(); scratch_len];
    let mut resolver = FixedReferenceResolver::fixed(FixedResolverBuffers {
        anchors: &mut anchors,
        branch: &mut branch,
        key_entries: &mut key_entries,
        key_order: &mut key_order,
        key_unique: &mut key_unique,
        gather: &mut gather,
        work: &mut work,
        clear: &mut clear,
        duplicate: &mut duplicate,
    });
    match resolver.resolve_fixed(&mut tree, &source, opts) {
        Ok(()) => {
            assert_eq!(tree.size(), final_size);
            assert_eq!(tree.arena(), final_arena);
        }
        Err(err) => panic!("sufficient fixed resolver buffers failed: {err}"),
    }
}

pub fn fixed_capacity(data: &[u8]) {
    let Some(src) = document(data) else {
        return;
    };
    check_fixed_parser(src, false);
    check_fixed_parser(src, true);
    fixed_mutations(src);
    fixed_resolver(src);
}
