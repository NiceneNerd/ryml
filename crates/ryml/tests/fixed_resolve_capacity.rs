//! Exhaustive capacity boundaries for every fixed-resolver scratch buffer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::parse::{self, FixedParserScratch, ParseError, State, TagCacheEntry};
use ryml::{
    Anchor, CapacityError, DuplicateFrame, FixedReferenceResolver, FixedResolverBuffers, FixedTree,
    GatherFrame, KnownEntry, Node, NodeId, ResolveError, ResolveErrorKind, ResolveOptions,
    Resource, Work,
};

const SUBJECT: &[u8] = br#"base: &base {a: 1, nested: [x, {deep: y}], shared: first}
other: &other {a: 9, extra: 4}
out:
  <<: [*base, *other]
  a: 2
  copy: *base
last: *base
"#;

#[derive(Clone, Copy, Debug)]
enum ScratchBuffer {
    Anchors,
    Branch,
    KeyEntries,
    KeyOrder,
    KeyUnique,
    Gather,
    Work,
    Clear,
    Duplicate,
}

impl ScratchBuffer {
    const ALL: [Self; 9] = [
        Self::Anchors,
        Self::Branch,
        Self::KeyEntries,
        Self::KeyOrder,
        Self::KeyUnique,
        Self::Gather,
        Self::Work,
        Self::Clear,
        Self::Duplicate,
    ];

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug)]
struct Outcome {
    initial_nodes: usize,
    final_nodes: usize,
    initial_arena: usize,
    final_arena: usize,
}

#[derive(Debug)]
enum AttemptError {
    Tree(CapacityError),
    Parse(ParseError),
    Resolve(ResolveError),
}

fn attempt(
    yaml: &[u8],
    opts: ResolveOptions,
    node_cap: usize,
    arena_cap: usize,
    scratch_caps: [usize; 9],
) -> Result<Outcome, AttemptError> {
    let mut source = yaml.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); yaml.len() + 4];
    let mut tags = vec![TagCacheEntry::default(); yaml.len() + 4];
    let mut parser_scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree = FixedTree::new(&mut nodes, &mut arena).map_err(AttemptError::Tree)?;
    let mut tree = parse::parse_fixed_tree(tree, &mut source, &mut parser_scratch)
        .map_err(AttemptError::Parse)?;
    let initial_nodes = tree.size() as usize;
    let initial_arena = tree.arena().len();

    let mut anchors = vec![Anchor::default(); scratch_caps[ScratchBuffer::Anchors.index()]];
    let mut branch = vec![0; scratch_caps[ScratchBuffer::Branch.index()]];
    let mut key_entries =
        vec![KnownEntry::default(); scratch_caps[ScratchBuffer::KeyEntries.index()]];
    let mut key_order = vec![None; scratch_caps[ScratchBuffer::KeyOrder.index()]];
    let mut key_unique = vec![None; scratch_caps[ScratchBuffer::KeyUnique.index()]];
    let mut gather = vec![GatherFrame::default(); scratch_caps[ScratchBuffer::Gather.index()]];
    let mut work = vec![Work::default(); scratch_caps[ScratchBuffer::Work.index()]];
    let mut clear = vec![NodeId::default(); scratch_caps[ScratchBuffer::Clear.index()]];
    let mut duplicate =
        vec![DuplicateFrame::default(); scratch_caps[ScratchBuffer::Duplicate.index()]];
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
    resolver
        .resolve_fixed(&mut tree, &source, opts)
        .map_err(AttemptError::Resolve)?;
    Ok(Outcome {
        initial_nodes,
        final_nodes: tree.size() as usize,
        initial_arena,
        final_arena: tree.arena().len(),
    })
}

fn generous_caps(yaml: &[u8], node_cap: usize) -> [usize; 9] {
    [yaml.len() + 2 * node_cap + 64; 9]
}

fn scratch_capacity(err: ResolveError, buffer: ScratchBuffer, cap: usize) -> usize {
    let ResolveErrorKind::Capacity(capacity) = err.kind else {
        panic!("{buffer:?} cap={cap} produced a non-capacity error: {err}");
    };
    assert_eq!(capacity.resource, Resource::Scratch, "{buffer:?} cap={cap}");
    let required = capacity
        .required
        .unwrap_or_else(|| panic!("{buffer:?} cap={cap} did not report a requirement"));
    assert!(
        required > cap,
        "{buffer:?} cap={cap} reported required={required}"
    );
    if !matches!(buffer, ScratchBuffer::Branch) {
        assert_eq!(
            required,
            cap + 1,
            "{buffer:?} must grow one frame or entry at a time"
        );
    }
    required
}

#[test]
fn sweep_every_scratch_buffer() {
    let opts = ResolveOptions::default();
    let probe_node_cap = SUBJECT.len() + 16;
    let probe = attempt(
        SUBJECT,
        opts,
        probe_node_cap,
        SUBJECT.len() * 4 + 64,
        generous_caps(SUBJECT, probe_node_cap),
    )
    .unwrap();
    assert!(probe.final_nodes > probe.initial_nodes);
    assert_eq!(probe.final_arena, probe.initial_arena);
    let node_cap = probe.final_nodes;
    let arena_cap = probe.initial_arena;
    let generous = generous_caps(SUBJECT, node_cap);

    for buffer in ScratchBuffer::ALL {
        let mut previous_required = None;
        let mut boundary = None;
        for cap in 0..=generous[buffer.index()] {
            let mut caps = generous;
            caps[buffer.index()] = cap;
            match attempt(SUBJECT, opts, node_cap, arena_cap, caps) {
                Ok(outcome) => {
                    assert_eq!(outcome.final_nodes, node_cap);
                    assert_eq!(outcome.final_arena, arena_cap);
                    boundary = Some(cap);
                    break;
                }
                Err(AttemptError::Resolve(err)) => {
                    previous_required = Some(scratch_capacity(err, buffer, cap));
                }
                Err(AttemptError::Tree(err)) => {
                    panic!("{buffer:?} cap={cap} failed to construct the tree: {err}")
                }
                Err(AttemptError::Parse(err)) => {
                    panic!("{buffer:?} cap={cap} failed to parse: {err}")
                }
            }
        }
        let boundary = boundary.unwrap_or_else(|| panic!("{buffer:?} never succeeded"));
        assert!(boundary > 0, "{buffer:?} was not exercised");
        assert_eq!(
            previous_required,
            Some(boundary),
            "{buffer:?} did not stop at its exact success boundary"
        );
    }
}

#[test]
fn sweep_resolver_node_capacity() {
    let opts = ResolveOptions::default();
    let probe_node_cap = SUBJECT.len() + 16;
    let probe = attempt(
        SUBJECT,
        opts,
        probe_node_cap,
        SUBJECT.len() * 4 + 64,
        generous_caps(SUBJECT, probe_node_cap),
    )
    .unwrap();
    let mut boundary = None;
    for node_cap in probe.initial_nodes..=probe.final_nodes {
        match attempt(
            SUBJECT,
            opts,
            node_cap,
            probe.initial_arena,
            generous_caps(SUBJECT, node_cap),
        ) {
            Ok(_) => {
                boundary = Some(node_cap);
                break;
            }
            Err(AttemptError::Resolve(err)) => {
                let ResolveErrorKind::Capacity(capacity) = err.kind else {
                    panic!("node_cap={node_cap} produced a non-capacity error: {err}");
                };
                assert_eq!(capacity.resource, Resource::Nodes, "node_cap={node_cap}");
                assert!(
                    capacity
                        .required
                        .is_some_and(|required| required > node_cap),
                    "node_cap={node_cap} reported {:?}",
                    capacity.required
                );
            }
            Err(AttemptError::Tree(err)) => {
                panic!("node_cap={node_cap} failed to construct the tree: {err}")
            }
            Err(AttemptError::Parse(err)) => {
                panic!("node_cap={node_cap} failed to parse: {err}")
            }
        }
    }
    assert_eq!(boundary, Some(probe.final_nodes));
}

#[test]
fn deep_fixed_resolve() {
    const DEPTH: usize = 2048;
    let mut yaml = String::from("[&a ");
    yaml.push_str(&"[".repeat(DEPTH));
    yaml.push('x');
    yaml.push_str(&"]".repeat(DEPTH));
    yaml.push_str(", *a]");
    let yaml = yaml.as_bytes();
    let node_cap = yaml.len() + 16;
    let outcome = attempt(
        yaml,
        ResolveOptions::default(),
        node_cap,
        yaml.len() * 4 + 64,
        generous_caps(yaml, node_cap),
    )
    .unwrap();
    assert_eq!(outcome.final_nodes, 2 * outcome.initial_nodes - 3);
    assert_eq!(outcome.final_arena, outcome.initial_arena);
}
