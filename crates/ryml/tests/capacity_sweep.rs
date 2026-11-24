//! §8.4 capacity sweep over the fixed backends: at every buffer size from 0
//! to exactly-required, a build is either a clean `CapacityError` (below the
//! requirement) or a success (at and above), and never a panic.
//!
//! The required node and arena counts are measured by running the same build
//! once against generously sized buffers, so the sweep has no magic numbers
//! and fails if the workload drifts. Runs in all three build tiers: the
//! fixed tree needs no allocation, and the test harness links std anyway.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use ryml::{CapacityError, FixedTree, Node, Resource};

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
