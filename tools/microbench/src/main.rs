//! Phase 1 microbenchmarks (plan §10, slice 7): a minimal hand-rolled
//! `Instant` + `black_box` harness with zero dependencies. Criterion-grade
//! recorded measurement against the C++ baselines is Phase 7 work.
//!
//! Measures: span construction/resolution, filter throughput on
//! representative subjects of each style, a SWAR `first_of` scan estimator
//! (the shape the Phase 2 parser scanner will use), full tree
//! build + traversal, and the T1 (`Tree`, `Vec` backends) vs T3
//! (`FixedTree`, caller slices) comparison for push / arena-alloc /
//! traversal (D5: T3 must show no unresolved structural slowdown vs T1).
//!
//! Usage: `cargo run -p microbench --release`
//! Env: `MICROBENCH_NODES` (default 200_000), `MICROBENCH_ITERS` (default 5).

#![forbid(unsafe_code)]

use ryml::filter::{self, Chomp};
use ryml::{FixedTree, Node, NodeId, Span, Tree};
use std::hint::black_box;
use std::time::Instant;

fn iters() -> usize {
    std::env::var("MICROBENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
}

fn nodes() -> usize {
    std::env::var("MICROBENCH_NODES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200_000)
}

/// Abort the bench run on a capacity error (dev tool; exit, not panic).
fn must<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    match r {
        Ok(v) => v,
        Err(e) => {
            eprintln!("microbench: unexpected error: {e:?}");
            std::process::exit(1);
        }
    }
}

/// Run `f` `iters` times, return the best (min) total nanoseconds.
fn bench<T, F: FnMut() -> T>(iters: usize, mut f: F) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..iters {
        let t0 = Instant::now();
        black_box(f());
        let dt = t0.elapsed().as_nanos() as f64;
        if dt < best {
            best = dt;
        }
    }
    best
}

fn report(name: &str, ns_per_op: f64) {
    println!("{name:<44} {ns_per_op:>12.1} ns/op");
}

fn report_ratio(name: &str, t1: f64, t3: f64) {
    println!(
        "{name:<40} T1 {t1:>9.1}  T3 {t3:>9.1}  ratio {:>5.3}",
        t3 / t1
    );
}

// ---------------------------------------------------------------------------
// span ops
// ---------------------------------------------------------------------------

fn bench_spans() {
    let source = vec![0x61u8; 1 << 20];
    let arena = vec![0x62u8; 1 << 20];
    let spans: Vec<Span> = (0..4096u32)
        .map(|i| {
            if i % 2 == 0 {
                Span::source(i * 97 % (1 << 20) as u32, 64)
            } else {
                Span::arena(i * 131 % (1 << 20) as u32, 32)
            }
        })
        .collect();
    let n = bench(iters(), || {
        let mut acc = 0usize;
        for &sp in &spans {
            if let Some(b) = sp.resolve(&source, &arena) {
                acc += b.len();
            }
        }
        acc
    });
    report("span construct+resolve (per span)", n / spans.len() as f64);
}

// ---------------------------------------------------------------------------
// filters
// ---------------------------------------------------------------------------

fn bench_filter<F: FnMut(&mut [u8]) -> usize>(name: &str, subject: &[u8], mut run: F) {
    let mut dst = vec![0u8; subject.len() * 4 + 64];
    let n = bench(iters(), || {
        let w = run(&mut dst);
        black_box(&dst[..w]);
    });
    report(name, n / subject.len().max(1) as f64);
}

fn bench_filters() {
    let plain = b"a plain scalar with several words\nand a second line\n\nand a blank\n";
    let squoted = b"it''s a quoted scalar\nwith a second ''line''\n";
    let dquoted = b"esc\\n\\t\\x41\\u00e9\\U0001F600 and \\L\\P separators\\nmore";
    let literal = b"line one\n  line two\n\n    line three indented\nline four\n\n";
    let folded = b"folded line one\nfolded line two\n\nnew paragraph\n  indented bit\nlast\n";

    bench_filter("filter plain (ns/byte)", plain, |dst| {
        must(filter::filter_plain(plain, dst, 2))
    });
    bench_filter("filter squoted (ns/byte)", squoted, |dst| {
        must(filter::filter_squoted(squoted, dst))
    });
    bench_filter("filter dquoted (ns/byte)", dquoted, |dst| {
        must(filter::filter_dquoted(dquoted, dst))
    });
    bench_filter("filter block literal (ns/byte)", literal, |dst| {
        must(filter::filter_block_literal(literal, dst, 2, Chomp::Clip))
    });
    bench_filter("filter block folded (ns/byte)", folded, |dst| {
        must(filter::filter_block_folded(folded, dst, 2, Chomp::Clip))
    });

    let mut buf = dquoted.to_vec();
    let n = bench(iters(), || {
        buf.copy_from_slice(dquoted);
        let cap = buf.len();
        let w = must(filter::filter_dquoted_inplace(&mut buf, dquoted.len(), cap));
        black_box(&buf[..w]);
    });
    report("filter dquoted inplace (ns/byte)", n / dquoted.len() as f64);
}

// ---------------------------------------------------------------------------
// SWAR first_of estimator (the Phase 2 scanner shape)
// ---------------------------------------------------------------------------

/// SWAR scan: index of the first byte of `haystack` equal to one of the 8
/// bytes of `needle`, or `haystack.len()`. Classic zero-byte trick per byte.
fn swar_first_of(haystack: &[u8], needle: [u8; 8]) -> usize {
    let mut i = 0;
    while i + 8 <= haystack.len() {
        let chunk = u64::from_le_bytes(haystack[i..i + 8].try_into().unwrap_or([0; 8]));
        let mut hits = 0u64;
        for &byte in &needle {
            let bcast = (byte as u64).wrapping_mul(0x0101_0101_0101_0101);
            let x = chunk ^ bcast;
            hits |= x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080;
        }
        if hits != 0 {
            return i + (hits.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < haystack.len() {
        if needle.contains(&haystack[i]) {
            return i;
        }
        i += 1;
    }
    haystack.len()
}

fn bench_swar() {
    let mut data = vec![b'a'; 1 << 20];
    data[1 << 19] = b'\n';
    let needle = *b"\n: #\x00\x00\x00\x00";
    let n = bench(iters(), || {
        black_box(swar_first_of(black_box(&data), needle))
    });
    report(
        "swar first_of (ns/MiB, hit at 512 KiB)",
        n / (1u64 << 20) as f64,
    );
}

// ---------------------------------------------------------------------------
// tree build + traversal, T1 vs T3
// ---------------------------------------------------------------------------

/// Append children breadth-first (branching factor 8) until `total` nodes.
fn build_into(tree: &mut Tree, total: usize) {
    let root = tree.root();
    let mut frontier = vec![root];
    let mut made = 1usize;
    while made < total && !frontier.is_empty() {
        let mut next = Vec::new();
        for &parent in &frontier {
            for _ in 0..8 {
                if made >= total {
                    break;
                }
                match tree.append_child(parent) {
                    Ok(id) => {
                        made += 1;
                        next.push(id);
                    }
                    Err(_) => return,
                }
            }
        }
        frontier = next;
    }
}

fn build_fixed_into(tree: &mut FixedTree<'_>, total: usize) {
    let root = tree.root();
    let mut frontier = vec![root];
    let mut made = 1usize;
    while made < total && !frontier.is_empty() {
        let mut next = Vec::new();
        for &parent in &frontier {
            for _ in 0..8 {
                if made >= total {
                    break;
                }
                match tree.append_child(parent) {
                    Ok(id) => {
                        made += 1;
                        next.push(id);
                    }
                    Err(_) => return,
                }
            }
        }
        frontier = next;
    }
}

trait TreeView {
    fn node(&self, id: NodeId) -> &Node;
}

impl TreeView for Tree {
    fn node(&self, id: NodeId) -> &Node {
        Tree::node(self, id)
    }
}

impl TreeView for FixedTree<'_> {
    fn node(&self, id: NodeId) -> &Node {
        FixedTree::node(self, id)
    }
}

/// Sum of node indices over a full traversal, iterative, child-chain walk.
fn traverse<T: TreeView>(tree: &T, root: NodeId) -> u64 {
    let mut stack = vec![root];
    let mut acc = 0u64;
    while let Some(id) = stack.pop() {
        acc += id.get() as u64;
        let mut child = tree.node(id).first_child();
        let mut kids = Vec::new();
        while let Some(c) = child {
            kids.push(c);
            child = tree.node(c).next_sibling();
        }
        stack.extend(kids.into_iter().rev());
    }
    acc
}

fn bench_tree() {
    let total = nodes();
    let it = iters();

    // T1 build, steady state: one pre-sized tree, cleared between runs.
    let mut tree = must(Tree::with_capacity(total + 1));
    let t1_build = bench(it, || {
        must(tree.clear());
        build_into(&mut tree, total);
        black_box(tree.size());
    });
    report("T1 build (ns/node)", t1_build / total as f64);

    // T3 build, steady state: one pre-allocated buffer pair, re-claimed
    // between runs (FixedTree::new just resets the high-water mark).
    let mut nodes_buf = vec![Node::default(); total + 1];
    let mut arena = vec![0u8; 4096];
    let t3_build = bench(it, || {
        let mut ftree = must(FixedTree::new(&mut nodes_buf, &mut arena));
        build_fixed_into(&mut ftree, total);
        black_box(ftree.size());
    });
    report("T3 build fixed buffers (ns/node)", t3_build / total as f64);
    report_ratio(
        "build ratio",
        t1_build / total as f64,
        t3_build / total as f64,
    );

    // Traversal on prebuilt trees.
    must(tree.clear());
    build_into(&mut tree, total);
    let root = tree.root();
    let t1_trav = bench(it, || black_box(traverse(&tree, root)));
    report("T1 traversal (ns/node)", t1_trav / total as f64);

    let mut ftree = must(FixedTree::new(&mut nodes_buf, &mut arena));
    build_fixed_into(&mut ftree, total);
    let froot = ftree.root();
    let t3_trav = bench(it, || black_box(traverse(&ftree, froot)));
    report("T3 traversal (ns/node)", t3_trav / total as f64);
    report_ratio(
        "traversal ratio",
        t1_trav / total as f64,
        t3_trav / total as f64,
    );

    // Arena bump-alloc, steady state: arena pre-grown, cleared between runs.
    for _ in 0..1024 {
        let _ = tree.arena_alloc(32);
    }
    let t1_alloc = bench(it, || {
        tree.clear_arena();
        for _ in 0..1024 {
            let _ = tree.arena_alloc(32);
        }
        black_box(tree.arena().len());
    });
    report("T1 arena alloc x1024 32B (ns/span)", t1_alloc / 1024.0);

    let mut small_nodes = [Node::default(); 2];
    let mut small_arena = [0u8; 1 << 16];
    let mut ftree2 = must(FixedTree::new(&mut small_nodes, &mut small_arena));
    let t3_alloc = bench(it, || {
        ftree2.clear_arena();
        for _ in 0..1024 {
            let _ = ftree2.arena_alloc(32);
        }
        black_box(ftree2.arena().len());
    });
    report("T3 arena alloc x1024 fixed (ns/span)", t3_alloc / 1024.0);
    report_ratio("arena alloc ratio", t1_alloc / 1024.0, t3_alloc / 1024.0);
}

fn main() {
    println!("microbench: nodes={} iters={}", nodes(), iters());
    bench_spans();
    bench_filters();
    bench_swar();
    bench_tree();
    println!("done");
}
