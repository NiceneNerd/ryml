//! §8.4 capacity sweep over the fixed backends: at every buffer size from 0
//! to exactly-required, a build is either a clean `CapacityError` (below the
//! requirement) or a success (at and above), and never a panic.
//!
//! The required node and arena counts are measured by running the same build
//! once against generously sized buffers, so the sweep has no magic numbers
//! and fails if the workload drifts. Runs in all three build tiers: the
//! fixed tree needs no allocation, and the test harness links std anyway.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ryml::parse::{self, FixedParserScratch, ParserOptions, State, TagCacheEntry};
use ryml::{CapacityError, DuplicateFrame, FixedTree, FixedTreeScratch, Node, Resource};

const PARSE_SUBJECT: &[u8] = b"%TAG !e! tag:example.com,2026:\n---\nroot: !e!thing \"a\\nb\"\nseq: [!!str x, {nested: 'y'}]\n";

fn parse_with_caps(
    node_cap: usize,
    arena_cap: usize,
    state_cap: usize,
    tag_cap: usize,
    location_cap: usize,
) -> Result<(u32, usize), ryml::parse::ParseError> {
    let mut source = PARSE_SUBJECT.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0u8; arena_cap];
    let mut states = vec![State::default(); state_cap];
    let mut tags = vec![TagCacheEntry::default(); tag_cap];
    let mut locations = vec![0u32; location_cap];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree =
        FixedTree::with_locations(&mut nodes, &mut arena, &mut locations).map_err(|err| {
            ryml::parse::ParseError {
                pos: State::default().pos,
                msg: "fixed tree construction",
                capacity: Some(err),
            }
        })?;
    let opts = ParserOptions::default()
        .resolve_tags(true)
        .resolve_tags_all(true)
        .locations(true);
    let tree = parse::parse_fixed_tree_with(tree, &mut source, &mut scratch, opts)?;
    Ok((tree.size(), tree.arena().len()))
}

/// One workload step: append a child and bump-allocate arena bytes.
fn build(tree: &mut FixedTree<'_>) -> Result<(), CapacityError> {
    let root = tree.root();
    let first = tree.append_child(root)?;
    tree.append_child(root)?;
    tree.append_child(root)?;
    tree.append_child(first)?;
    tree.append_child(first)?;
    tree.arena_alloc(8)?;
    tree.arena_alloc(24)?;
    Ok(())
}

#[test]
fn sweep_reports_capacity_errors() {
    // Measure the requirement with generous buffers.
    let mut probe_nodes = vec![Node::default(); 64];
    let mut probe_arena = vec![0u8; 256];
    {
        let mut probe = FixedTree::new(&mut probe_nodes, &mut probe_arena).unwrap();
        build(&mut probe).unwrap();
        let need_nodes = probe.size() as usize;
        let need_arena = probe.arena().len();
        assert_eq!(need_nodes, 6, "root + five children");
        assert_eq!(need_arena, 32, "8 + 24 arena bytes");

        // Full sweep of both dimensions: nodes 0..=required, arena 0..=required.
        for node_cap in 0..=need_nodes {
            for arena_cap in 0..=need_arena {
                let mut nodes = vec![Node::default(); node_cap];
                let mut arena = vec![0u8; arena_cap];
                let result = FixedTree::new(&mut nodes, &mut arena).and_then(|mut t| build(&mut t));
                let sufficient = node_cap >= need_nodes && arena_cap >= need_arena;
                assert_eq!(
                    result.is_ok(),
                    sufficient,
                    "node_cap={node_cap} arena_cap={arena_cap} must be \
                     {} but was {:?}",
                    if sufficient { "ok" } else { "an error" },
                    result.err()
                );
            }
        }
    }

    // Boundary attributions: one short of each requirement fails on that
    // resource with the exact required count.
    {
        let mut nodes = vec![Node::default(); 5];
        let mut arena = vec![0u8; 32];
        let err = FixedTree::new(&mut nodes, &mut arena)
            .and_then(|mut t| build(&mut t))
            .unwrap_err();
        assert_eq!(err.resource, Resource::Nodes);
        assert_eq!(err.required, Some(6));
    }
    {
        let mut nodes = vec![Node::default(); 6];
        let mut arena = vec![0u8; 31];
        let err = FixedTree::new(&mut nodes, &mut arena)
            .and_then(|mut t| build(&mut t))
            .unwrap_err();
        assert_eq!(err.resource, Resource::Arena);
        assert_eq!(err.required, Some(32));
    }
    {
        // Below the first arena allocation: the requirement is that
        // allocation's end, not the total for the whole build.
        let mut nodes = vec![Node::default(); 6];
        let mut arena = vec![0u8; 7];
        let err = FixedTree::new(&mut nodes, &mut arena)
            .and_then(|mut t| build(&mut t))
            .unwrap_err();
        assert_eq!(err.resource, Resource::Arena);
        assert_eq!(err.required, Some(8));
    }
}

#[test]
fn sweep_fixed_parser_buffers() {
    let (need_nodes, need_arena) = parse_with_caps(128, 1024, 128, 128, 128).unwrap();
    assert!(need_nodes > 1);
    assert!(need_arena > 0);

    let dimensions = [
        (Resource::Nodes, need_nodes as usize),
        (Resource::Arena, need_arena),
        (Resource::ParserStack, 16),
        (Resource::TagCache, 8),
        (Resource::Locations, 24),
    ];
    for (resource, limit) in dimensions {
        let mut required = None;
        for cap in 0..=limit {
            let nodes = if resource == Resource::Nodes {
                cap
            } else {
                128
            };
            let arena = if resource == Resource::Arena {
                cap
            } else {
                1024
            };
            let states = if resource == Resource::ParserStack {
                cap
            } else {
                128
            };
            let tags = if resource == Resource::TagCache {
                cap
            } else {
                128
            };
            let locations = if resource == Resource::Locations {
                cap
            } else {
                128
            };
            match parse_with_caps(nodes, arena, states, tags, locations) {
                Ok(_) => {
                    required = Some(cap);
                    break;
                }
                Err(err) => {
                    let capacity = err.capacity.unwrap_or_else(|| {
                        panic!("{resource:?} cap={cap} was not a capacity error: {err}")
                    });
                    assert_eq!(capacity.resource, resource, "cap={cap}");
                    if matches!(resource, Resource::Arena | Resource::Locations) {
                        assert!(
                            capacity.required.is_some_and(|need| need > cap),
                            "cap={cap}"
                        );
                    } else {
                        assert_eq!(capacity.required, Some(cap + 1), "cap={cap}");
                    }
                }
            }
        }
        let required = required.unwrap_or_else(|| panic!("no sufficient {resource:?} capacity"));
        assert!(required > 0, "{resource:?} did not exercise a boundary");
    }
}

#[derive(Debug, PartialEq, Eq)]
struct EventAttempt {
    evts: Vec<i32>,
    source: Vec<u8>,
    arena: Vec<u8>,
    required_events: usize,
    required_arena: usize,
    fits: bool,
}

fn events_with_caps(
    yaml: &[u8],
    opts: ParserOptions,
    event_cap: usize,
    arena_cap: usize,
    state_cap: usize,
    tag_cap: usize,
) -> Result<EventAttempt, parse::ParseError> {
    let mut source = yaml.to_vec();
    let mut evts = vec![0; event_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); state_cap];
    let mut tags = vec![TagCacheEntry::default(); tag_cap];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let handler =
        parse::parse_fixed_events_with(&mut evts, &mut arena, &mut source, &mut scratch, opts)?;
    Ok(EventAttempt {
        evts: handler.evts().to_vec(),
        source,
        arena: handler.arena().to_vec(),
        required_events: handler.required_size_events(),
        required_arena: handler.required_size_arena(),
        fits: handler.fits_buffers(),
    })
}

#[test]
fn event_arena_sweep() {
    for (yaml, opts) in [
        (PARSE_SUBJECT, ParserOptions::default()),
        (
            PARSE_SUBJECT,
            ParserOptions::default()
                .resolve_tags(true)
                .resolve_tags_all(true),
        ),
        (
            &b"{a: \"\\u263A\", b: [\n  one, two,\n  {c: d}\n]}\n"[..],
            ParserOptions::default(),
        ),
    ] {
        let probe = events_with_caps(yaml, opts, 4096, 4096, 128, 128).unwrap();
        assert!(probe.required_events > 3);
        for event_cap in 0..=probe.required_events {
            for arena_cap in 0..=probe.required_arena {
                let actual = events_with_caps(yaml, opts, event_cap, arena_cap, 128, 128)
                    .unwrap_or_else(|err| {
                        panic!("event_cap={event_cap} arena_cap={arena_cap}: {err}")
                    });
                assert_eq!(actual.required_events, probe.required_events);
                assert_eq!(actual.required_arena, probe.required_arena);
                let sufficient =
                    event_cap >= probe.required_events && arena_cap >= probe.required_arena;
                assert_eq!(actual.fits, sufficient);
                if sufficient {
                    assert_eq!(actual, probe);
                }
            }
        }
    }
}

#[test]
fn event_overflow_failfast() {
    let opts = ParserOptions::default()
        .resolve_tags(true)
        .resolve_tags_all(true);
    let err = events_with_caps(PARSE_SUBJECT, opts, 0, 0, 0, 128).unwrap_err();
    let capacity = err.capacity.unwrap();
    assert_eq!(capacity.resource, Resource::ParserStack);
    assert_eq!(capacity.required, Some(1));

    let mut tag_boundary = None;
    for tag_cap in 0..16 {
        match events_with_caps(PARSE_SUBJECT, opts, 0, 0, 128, tag_cap) {
            Ok(result) => {
                assert!(!result.fits);
                tag_boundary = Some(tag_cap);
                break;
            }
            Err(err) => {
                let capacity = err.capacity.unwrap();
                assert_eq!(capacity.resource, Resource::TagCache);
                assert_eq!(capacity.required, Some(tag_cap + 1));
            }
        }
    }
    assert!(tag_boundary.is_some());
}

fn sample_caps(required: usize) -> Vec<usize> {
    let mut caps = vec![0, required / 2, required.saturating_sub(1), required];
    for step in 1..8 {
        caps.push(required * step / 8);
    }
    caps.sort_unstable();
    caps.dedup();
    caps
}

fn large_tree_with_caps(
    yaml: &[u8],
    node_cap: usize,
    arena_cap: usize,
    state_cap: usize,
    tag_cap: usize,
    location_cap: usize,
) -> Result<(u32, usize), parse::ParseError> {
    let mut source = yaml.to_vec();
    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); state_cap];
    let mut tags = vec![TagCacheEntry::default(); tag_cap];
    let mut locations = vec![0; location_cap];
    let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
    let tree =
        FixedTree::with_locations(&mut nodes, &mut arena, &mut locations).map_err(|err| {
            parse::ParseError {
                pos: State::default().pos,
                msg: "fixed tree construction",
                capacity: Some(err),
            }
        })?;
    let opts = ParserOptions::default()
        .resolve_tags(true)
        .resolve_tags_all(true)
        .locations(true);
    let tree = parse::parse_fixed_tree_with(tree, &mut source, &mut scratch, opts)?;
    Ok((tree.size(), tree.arena().len()))
}

#[test]
fn large_capacity_sweeps() {
    let mut yaml = String::from("root:\n");
    for idx in 0..1024 {
        yaml.push_str(&format!("  - !!str \"value-{idx}-\\u263A\"\n"));
    }
    let yaml = yaml.as_bytes();
    let opts = ParserOptions::default()
        .resolve_tags(true)
        .resolve_tags_all(true);
    let (required_nodes, required_arena) =
        large_tree_with_caps(yaml, 4096, yaml.len() * 4, 128, 128, yaml.len() + 16).unwrap();
    let event_probe =
        events_with_caps(yaml, opts, yaml.len() * 8, yaml.len() * 4, 128, 128).unwrap();

    for cap in sample_caps(required_nodes as usize) {
        let result = large_tree_with_caps(yaml, cap, required_arena, 128, 128, yaml.len() + 16);
        assert_eq!(
            result.is_ok(),
            cap >= required_nodes as usize,
            "nodes={cap}"
        );
        if cap < required_nodes as usize {
            assert_eq!(
                result.unwrap_err().capacity.unwrap().resource,
                Resource::Nodes
            );
        }
    }
    for cap in sample_caps(required_arena) {
        let result = large_tree_with_caps(
            yaml,
            required_nodes as usize,
            cap,
            128,
            128,
            yaml.len() + 16,
        );
        assert_eq!(result.is_ok(), cap >= required_arena, "arena={cap}");
        if cap < required_arena {
            assert_eq!(
                result.unwrap_err().capacity.unwrap().resource,
                Resource::Arena
            );
        }
    }
    let required_locations = (1 + yaml.iter().filter(|&&byte| byte == b'\n').count()).max(16);
    for cap in sample_caps(required_locations) {
        let result =
            large_tree_with_caps(yaml, required_nodes as usize, required_arena, 128, 128, cap);
        assert_eq!(result.is_ok(), cap >= required_locations, "locations={cap}");
        if cap < required_locations {
            assert_eq!(
                result.unwrap_err().capacity.unwrap().resource,
                Resource::Locations
            );
        }
    }
    for state_cap in 0..16 {
        let result = large_tree_with_caps(
            yaml,
            required_nodes as usize,
            required_arena,
            state_cap,
            128,
            yaml.len() + 16,
        );
        if let Err(err) = result {
            assert_eq!(err.capacity.unwrap().resource, Resource::ParserStack);
        }
    }
    for tag_cap in 0..4 {
        let result = large_tree_with_caps(
            yaml,
            required_nodes as usize,
            required_arena,
            128,
            tag_cap,
            yaml.len() + 16,
        );
        if let Err(err) = result {
            assert_eq!(err.capacity.unwrap().resource, Resource::TagCache);
        }
    }

    let event_caps = sample_caps(event_probe.required_events);
    let arena_caps = sample_caps(event_probe.required_arena);
    for &event_cap in &event_caps {
        for &arena_cap in &arena_caps {
            let result = events_with_caps(yaml, opts, event_cap, arena_cap, 128, 128).unwrap();
            assert_eq!(result.required_events, event_probe.required_events);
            assert_eq!(result.required_arena, event_probe.required_arena);
            assert_eq!(
                result.fits,
                event_cap >= event_probe.required_events && arena_cap >= event_probe.required_arena
            );
        }
    }
}

fn duplicate_deep_chain(depth: usize, frame_cap: usize) -> Result<u32, CapacityError> {
    let mut nodes = vec![Node::default(); 2 * depth + 4];
    let mut arena = [];
    let mut tree = FixedTree::new(&mut nodes, &mut arena)?;
    let mut parent = tree.root();
    let source = tree.append_child(parent)?;
    parent = source;
    for _ in 1..depth {
        parent = tree.append_child(parent)?;
    }
    let before = tree.size();
    let mut frames = vec![DuplicateFrame::default(); frame_cap];
    let mut scratch = FixedTreeScratch::new(&mut frames);
    tree.duplicate_with(source, tree.root(), None, &mut scratch)?;
    assert_eq!(tree.size(), 2 * before - 1);
    Ok(tree.size())
}

#[test]
fn sweep_fixed_duplication_frames() {
    let depth = 32;
    let mut succeeded = None;
    for cap in 0..=depth + 1 {
        match duplicate_deep_chain(depth, cap) {
            Ok(_) => {
                succeeded = Some(cap);
                break;
            }
            Err(err) => {
                assert_eq!(err.resource, Resource::Scratch);
                assert_eq!(err.required, Some(cap + 1));
            }
        }
    }
    assert_eq!(succeeded, Some(depth));
    duplicate_deep_chain(2048, 2048).unwrap();
}
