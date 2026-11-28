//! Hand-rolled `Instant` + `black_box` microbenchmarks with zero dependencies.
//! The checkpoint commands also run paired, digest-checked C++/Rust parser and
//! tree/emission benchmarks; see `benches/README.md`.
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

use ryml::emit::{EmitOptions, emit_yaml};
use ryml::filter::{self, Chomp};
use ryml::parse::{
    FixedParserScratch, IntsHandler, ParserOptions, State, TagCacheEntry, TreeHandler,
    parse_fixed_tree, parse_in_place, parse_tree_with,
};
use ryml::{FixedTree, Node, NodeId, Span, Tree};
use std::hint::black_box;
use std::path::Path;
use std::process::Command;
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
    fn size(&self) -> u32;
    fn root(&self) -> NodeId;
    fn node(&self, id: NodeId) -> &Node;
}

impl TreeView for Tree {
    fn size(&self) -> u32 {
        Tree::size(self)
    }
    fn root(&self) -> NodeId {
        Tree::root(self)
    }
    fn node(&self, id: NodeId) -> &Node {
        Tree::node(self, id)
    }
}

impl TreeView for FixedTree<'_> {
    fn size(&self) -> u32 {
        FixedTree::size(self)
    }
    fn root(&self) -> NodeId {
        FixedTree::root(self)
    }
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

// ---------------------------------------------------------------------------
// Phase 2 slice-2 parser checkpoint (plan §9.3)
// ---------------------------------------------------------------------------

const CHECKPOINT_TARGET_BYTES: usize = 4 * 1024 * 1024;
const CHECKPOINT_CASE_LIMIT: f64 = 1.10;
const CHECKPOINT_GEOMEAN_LIMIT: f64 = 1.0 / 0.95;

#[derive(Clone, Copy)]
struct CheckpointMeasurement {
    digest: u64,
    total_ns: u128,
    /// Median per-parse time: the robust estimator used for the ratio.
    median_ns: u128,
}

/// FNV-1a over the same explicitly little-endian, length-delimited event dump
/// as `oracle-cpp bench-ints`. This checks parity, not cryptographic integrity.
fn digest_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        h ^= u64::from(byte);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

fn digest_u32(h: u64, value: u32) -> u64 {
    digest_update(h, &value.to_le_bytes())
}

fn digest_u64(h: u64, value: u64) -> u64 {
    digest_update(h, &value.to_le_bytes())
}

fn ints_digest(handler: &IntsHandler, src: &[u8]) -> u64 {
    let mut h = 14_695_981_039_346_656_037;
    h = digest_u64(h, handler.evts().len() as u64);
    for &evt in handler.evts() {
        h = digest_u32(h, evt as u32);
    }
    h = digest_u64(h, src.len() as u64);
    h = digest_update(h, src);
    h = digest_u64(h, handler.arena().len() as u64);
    digest_update(h, handler.arena())
}

/// Measure fresh, resizing Rust handlers. Source restoration, digesting and
/// handler destruction are all outside the accumulated timed regions.
///
/// This is also the `parser-bench` subcommand body, so the checkpoint can run
/// the Rust side in its own fresh process: a long-lived benchmark process is
/// thermally throttled and frequency-scaled differently from the short-lived
/// oracle process, which would bias the paired comparison.
fn bench_rust_ints(file: &str, inner: usize) -> Result<CheckpointMeasurement, String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    if source.is_empty() {
        return Err(format!("empty benchmark corpus: {file}"));
    }
    let mut buf = source.clone();
    let mut total_ns = 0u128;
    // Per-parse times: the median is the robust estimator of the parse cost
    // (the mean is dominated by scheduler interference on shared machines).
    let mut per_parse_ns = Vec::with_capacity(inner);
    let mut digest = 0;
    for iteration in 0..inner {
        buf.copy_from_slice(&source);
        let begin = Instant::now();
        let handler = parse_in_place(
            IntsHandler::new(),
            black_box(&mut buf[..]),
            ParserOptions::default(),
        )
        .map_err(|e| format!("Rust parse failed at iteration {}: {e:?}", iteration + 1))?;
        let this_ns = begin.elapsed().as_nanos();
        total_ns = total_ns.saturating_add(this_ns);
        per_parse_ns.push(this_ns as u64);
        let current = ints_digest(&handler, &buf);
        if iteration != 0 && current != digest {
            return Err(format!(
                "non-deterministic Rust event digest at iteration {}",
                iteration + 1
            ));
        }
        digest = current;
        black_box(digest);
    }
    per_parse_ns.sort_unstable();
    let median_ns = per_parse_ns[per_parse_ns.len() / 2] as u128;
    Ok(CheckpointMeasurement {
        digest,
        total_ns,
        median_ns,
    })
}

/// Run the Rust side in a fresh child process and return its internally timed
/// result. The child prints the oracle's `ok <digest> <total-ns> <inner>`
/// format.
fn bench_rust_process(file: &str, inner: usize) -> Result<CheckpointMeasurement, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("could not resolve the microbench executable: {e}"))?;
    let output = Command::new(&exe)
        .arg("parser-bench")
        .arg(file)
        .arg(inner.to_string())
        .output()
        .map_err(|e| format!("could not execute {}: {e}", exe.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} parser-bench failed ({}): {}",
            exe.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_bench_output("microbench", &output.stdout, inner)
}

/// Parse the `ok <digest> <total-ns> <inner>` line shared by both sides.
fn parse_bench_output(
    label: &str,
    stdout: &[u8],
    inner: usize,
) -> Result<CheckpointMeasurement, String> {
    let stdout =
        std::str::from_utf8(stdout).map_err(|e| format!("{label} output is not UTF-8: {e}"))?;
    let fields: Vec<&str> = stdout.split_whitespace().collect();
    if fields.len() != 5 || fields[0] != "ok" {
        return Err(format!("malformed {label} output: {stdout:?}"));
    }
    let digest = u64::from_str_radix(fields[1], 16)
        .map_err(|e| format!("invalid {label} digest {:?}: {e}", fields[1]))?;
    let median_ns = fields[2]
        .parse::<u128>()
        .map_err(|e| format!("invalid {label} median time {:?}: {e}", fields[2]))?;
    let actual_inner = fields[3]
        .parse::<usize>()
        .map_err(|e| format!("invalid {label} inner count {:?}: {e}", fields[3]))?;
    let total_ns = fields[4]
        .parse::<u128>()
        .map_err(|e| format!("invalid {label} total time {:?}: {e}", fields[4]))?;
    if actual_inner != inner {
        return Err(format!(
            "{label} inner count mismatch: requested {inner}, got {actual_inner}"
        ));
    }
    if total_ns == 0 || median_ns == 0 {
        return Err(format!("{label} reported zero elapsed time"));
    }
    Ok(CheckpointMeasurement {
        digest,
        total_ns,
        median_ns,
    })
}

/// The oracle times internally, so process creation and IPC stay outside the
/// measured regions just like source restoration in the Rust loop.
fn bench_oracle_ints(
    oracle: &Path,
    file: &str,
    inner: usize,
) -> Result<CheckpointMeasurement, String> {
    let output = Command::new(oracle)
        .arg("bench-ints")
        .arg(file)
        .arg(inner.to_string())
        .output()
        .map_err(|e| format!("could not execute {}: {e}", oracle.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} bench-ints failed ({}): {}",
            oracle.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_bench_output("oracle-cpp", &output.stdout, inner)
}

fn median(values: &mut [f64]) -> Result<f64, String> {
    if values.is_empty() {
        return Err("cannot take the median of zero samples".to_string());
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        Ok((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Ok(values[mid])
    }
}

struct CheckpointCaseReport {
    digest: u64,
    inner: usize,
    samples: usize,
    rust_ns: f64,
    cpp_ns: f64,
    ratio: f64,
}

fn bench_checkpoint_case(file: &str, oracle: &Path) -> Result<CheckpointCaseReport, String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    if source.is_empty() {
        return Err(format!("empty checkpoint corpus: {file}"));
    }
    let inner = CHECKPOINT_TARGET_BYTES.div_ceil(source.len()).max(1);
    // At least nine paired samples: the median of five is too jumpy on a
    // shared machine, where a single interfering sample can move it.
    let samples = iters().max(9);

    // Warm both implementations at the same inner count before collecting any
    // paired samples. Every warm and measured result is checked for parity.
    let rust_warm = bench_rust_process(file, inner)?;
    let cpp_warm = bench_oracle_ints(oracle, file, inner)?;
    if rust_warm.digest != cpp_warm.digest {
        return Err(format!(
            "event digest mismatch: Rust {:016x}, C++ {:016x}",
            rust_warm.digest, cpp_warm.digest
        ));
    }

    let mut ratios = Vec::with_capacity(samples);
    let mut rust_times = Vec::with_capacity(samples);
    let mut cpp_times = Vec::with_capacity(samples);
    for sample in 0..samples {
        // Alternate the order to avoid consistently favoring either side.
        let (rust, cpp) = if sample % 2 == 0 {
            let rust = bench_rust_process(file, inner)?;
            let cpp = bench_oracle_ints(oracle, file, inner)?;
            (rust, cpp)
        } else {
            let cpp = bench_oracle_ints(oracle, file, inner)?;
            let rust = bench_rust_process(file, inner)?;
            (rust, cpp)
        };
        if rust.digest != cpp.digest {
            return Err(format!(
                "event digest mismatch in pair {}: Rust {:016x}, C++ {:016x}",
                sample + 1,
                rust.digest,
                cpp.digest
            ));
        }
        ratios.push(rust.median_ns as f64 / cpp.median_ns as f64);
        rust_times.push(rust.median_ns as f64);
        cpp_times.push(cpp.median_ns as f64);
    }

    Ok(CheckpointCaseReport {
        digest: rust_warm.digest,
        inner,
        samples,
        rust_ns: median(&mut rust_times)?,
        cpp_ns: median(&mut cpp_times)?,
        ratio: median(&mut ratios)?,
    })
}

fn parser_checkpoint(oracle: &Path) -> Result<(), String> {
    let cases = [
        (
            "plain-block",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/scalar_plain_multiline.yml"
            ),
        ),
        (
            "json-shaped",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/compile_commands.json"
            ),
        ),
    ];
    println!(
        "parser-checkpoint: samples={} target={} MiB/oracle-invocation",
        iters().max(1),
        CHECKPOINT_TARGET_BYTES / (1024 * 1024)
    );
    let mut reports = Vec::new();
    let mut failures = 0usize;
    for (name, file) in cases {
        match bench_checkpoint_case(file, oracle) {
            Ok(report) => {
                let passed = report.ratio <= CHECKPOINT_CASE_LIMIT;
                println!(
                    "{name}: digest={:016x} inner={} samples={}",
                    report.digest, report.inner, report.samples
                );
                println!(
                    "  median C++ {:>12.1} ns/parse; Rust {:>12.1} ns/parse",
                    report.cpp_ns, report.rust_ns
                );
                println!(
                    "  paired-median Rust/C++ time ratio {:>7.4} (limit {:.4}): {}",
                    report.ratio,
                    CHECKPOINT_CASE_LIMIT,
                    if passed { "PASS" } else { "FAIL" }
                );
                if !passed {
                    failures += 1;
                }
                reports.push(report);
            }
            Err(e) => {
                println!("{name}: ERROR: {e}");
                failures += 1;
            }
        }
    }

    if reports.len() == cases.len() {
        let geomean = reports
            .iter()
            .map(|report| report.ratio)
            .product::<f64>()
            .powf(1.0 / reports.len() as f64);
        let passed = geomean <= CHECKPOINT_GEOMEAN_LIMIT;
        println!(
            "two-case geomean time ratio {:.4} (limit {:.4}; throughput >= 0.95x): {}",
            geomean,
            CHECKPOINT_GEOMEAN_LIMIT,
            if passed { "PASS" } else { "FAIL" }
        );
        if !passed {
            failures += 1;
        }
    } else {
        println!("two-case geomean time ratio: unavailable");
    }

    if failures == 0 {
        Ok(())
    } else {
        Err(format!(
            "parser checkpoint failed ({failures} gate/case failures)"
        ))
    }
}

fn tree_digest<T: TreeView>(tree: &T, root: NodeId, source: &[u8]) -> u64 {
    let mut h = 14_695_981_039_346_656_037;
    let mut stack = vec![root];
    let mut nodes = 0u64;
    while let Some(id) = stack.pop() {
        let node = tree.node(id);
        nodes += 1;
        h = digest_u32(h, id.get());
        h = digest_u32(h, node.ty().bits());
        for link in [node.parent(), node.first_child(), node.last_child()] {
            h = digest_u32(h, link.map_or(u32::MAX, NodeId::get));
        }
        for span in [node.key().get(), node.val().get()] {
            match span {
                Some(span) => {
                    h = digest_u32(h, span.start());
                    h = digest_u32(h, span.len());
                }
                None => h = digest_u32(h, u32::MAX),
            }
        }
        let mut child = node.first_child();
        let mut children = Vec::new();
        while let Some(id) = child {
            children.push(id);
            child = tree.node(id).next_sibling();
        }
        stack.extend(children.into_iter().rev());
    }
    h = digest_u64(h, nodes);
    h = digest_u64(h, source.len() as u64);
    digest_update(h, source)
}

fn backend_sample(file: &str, inner: usize) -> Result<(u128, u128, u64), String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    let probe = parse_tree_with(&source, ParserOptions::default())
        .map_err(|e| format!("backend probe parse failed: {e:?}"))?;
    let node_cap = probe.node_capacity().max(probe.size() as usize + 16);
    let arena_cap = probe.arena().len();
    let shipping = tree_digest(&probe, probe.root(), probe.source().unwrap_or(&[]));
    drop(probe);

    let mut t1_times = Vec::with_capacity(inner);
    let mut t1_digest = 0;
    for _ in 0..inner {
        let begin = Instant::now();
        let tree = parse_tree_with(black_box(&source), ParserOptions::default())
            .map_err(|e| format!("T1 parse failed: {e:?}"))?;
        t1_times.push(begin.elapsed().as_nanos());
        t1_digest = tree_digest(&tree, tree.root(), tree.source().unwrap_or(&[]));
    }

    let mut nodes = vec![Node::default(); node_cap];
    let mut arena = vec![0; arena_cap];
    let mut states = vec![State::default(); source.len() + 2];
    let mut tags = vec![TagCacheEntry::default(); source.len() + 2];
    let mut source_buf = source.clone();
    let mut t3_times = Vec::with_capacity(inner);
    let mut t3_digest = 0;
    for _ in 0..inner {
        source_buf.copy_from_slice(&source);
        let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
        let begin = Instant::now();
        let tree =
            FixedTree::new(&mut nodes, &mut arena).map_err(|e| format!("T3 tree failed: {e:?}"))?;
        let tree = parse_fixed_tree(tree, black_box(&mut source_buf), &mut scratch)
            .map_err(|e| format!("T3 parse failed: {e:?}"))?;
        t3_times.push(begin.elapsed().as_nanos());
        t3_digest = tree_digest(&tree, tree.root(), &source_buf);
    }
    if t1_digest != t3_digest || t1_digest != shipping {
        return Err(format!(
            "backend digest mismatch: T1={t1_digest:016x} T3={t3_digest:016x}"
        ));
    }
    t1_times.sort_unstable();
    t3_times.sort_unstable();
    Ok((
        t1_times[t1_times.len() / 2],
        t3_times[t3_times.len() / 2],
        t1_digest,
    ))
}

fn bench_oracle_tree(
    oracle: &Path,
    variant: &str,
    file: &str,
    inner: usize,
) -> Result<CheckpointMeasurement, String> {
    let output = Command::new(oracle)
        .arg("bench-tree")
        .arg(variant)
        .arg(file)
        .arg(inner.to_string())
        .output()
        .map_err(|e| format!("could not execute {}: {e}", oracle.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} bench-tree {variant} failed ({}): {}",
            oracle.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_bench_output("oracle-cpp", &output.stdout, inner)
}

fn bench_rust_tree(
    variant: &str,
    file: &str,
    inner: usize,
) -> Result<CheckpointMeasurement, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("could not resolve the microbench executable: {e}"))?;
    let output = Command::new(&exe)
        .arg("tree-bench")
        .arg(variant)
        .arg(file)
        .arg(inner.to_string())
        .output()
        .map_err(|e| format!("could not execute {}: {e}", exe.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} tree-bench {variant} failed ({}): {}",
            exe.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_bench_output("microbench", &output.stdout, inner)
}

/// One paired case and variant: fresh child processes on both sides, alternate
/// launch order, verify every digest, and report the min/median paired
/// Rust/C++ time ratio. Microbenchmark noise only adds time, so the minimum
/// observed time per side is the robust estimator against a shared machine.
fn bench_tree_case(
    oracle: &Path,
    variant: &str,
    file: &str,
) -> Result<CheckpointCaseReport, String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    if source.is_empty() {
        return Err(format!("empty checkpoint corpus: {file}"));
    }
    let inner = CHECKPOINT_TARGET_BYTES.div_ceil(source.len()).max(1);
    let samples = iters().max(21);
    let rust_warm = bench_rust_tree(variant, file, inner)?;
    let cpp_warm = bench_oracle_tree(oracle, variant, file, inner)?;
    if rust_warm.digest != cpp_warm.digest {
        return Err(format!(
            "tree digest mismatch: Rust {:016x}, C++ {:016x}",
            rust_warm.digest, cpp_warm.digest
        ));
    }
    let mut rust_times = Vec::with_capacity(samples);
    let mut cpp_times = Vec::with_capacity(samples);
    for sample in 0..samples {
        let (rust, cpp) = if sample % 2 == 0 {
            (
                bench_rust_tree(variant, file, inner)?,
                bench_oracle_tree(oracle, variant, file, inner)?,
            )
        } else {
            (
                bench_oracle_tree(oracle, variant, file, inner)?,
                bench_rust_tree(variant, file, inner)?,
            )
        };
        if rust.digest != cpp.digest {
            return Err(format!(
                "tree digest mismatch in pair {sample}: Rust {:016x}, C++ {:016x}",
                rust.digest, cpp.digest
            ));
        }
        rust_times.push(rust.median_ns as f64);
        cpp_times.push(cpp.median_ns as f64);
    }
    let rust_min = rust_times.iter().copied().fold(f64::INFINITY, f64::min);
    let cpp_min = cpp_times.iter().copied().fold(f64::INFINITY, f64::min);
    Ok(CheckpointCaseReport {
        digest: rust_warm.digest,
        inner,
        samples,
        rust_ns: rust_min,
        cpp_ns: cpp_min,
        ratio: rust_min / cpp_min,
    })
}

fn tree_checkpoint(oracle: &Path) -> Result<(), String> {
    let cases = [
        (
            "plain-block",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/scalar_plain_multiline.yml"
            ),
        ),
        (
            "json-shaped",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/compile_commands.json"
            ),
        ),
    ];
    let variants = [
        "parse-fresh",
        "parse-reserve",
        "parse-reuse",
        "emit-size",
        "emit-buffer",
        "emit-fixed",
    ];
    println!(
        "tree-checkpoint: samples={} target={} MiB/oracle-invocation",
        iters().max(9),
        CHECKPOINT_TARGET_BYTES / (1024 * 1024)
    );
    let mut failures = 0usize;
    let mut geomeans = Vec::new();
    for variant in variants {
        let mut reports = Vec::new();
        for (name, file) in cases {
            match bench_tree_case(oracle, variant, file) {
                Ok(report) => {
                    let passed = report.ratio <= CHECKPOINT_CASE_LIMIT;
                    println!(
                        "{variant}/{name}: digest={:016x} inner={} samples={} C++ {:.1} Rust {:.1} ratio {:.4} (limit {:.4}): {}",
                        report.digest,
                        report.inner,
                        report.samples,
                        report.cpp_ns,
                        report.rust_ns,
                        report.ratio,
                        CHECKPOINT_CASE_LIMIT,
                        if passed { "PASS" } else { "FAIL" }
                    );
                    if !passed {
                        failures += 1;
                    }
                    reports.push(report);
                }
                Err(e) => {
                    println!("{variant}/{name}: ERROR: {e}");
                    failures += 1;
                }
            }
        }
        if reports.len() == cases.len() {
            let geomean = reports
                .iter()
                .map(|report| report.ratio)
                .product::<f64>()
                .powf(1.0 / reports.len() as f64);
            let passed = geomean <= CHECKPOINT_GEOMEAN_LIMIT;
            println!(
                "{variant}: two-case geomean ratio {geomean:.4} (limit {CHECKPOINT_GEOMEAN_LIMIT:.4}): {}",
                if passed { "PASS" } else { "FAIL" }
            );
            if !passed {
                failures += 1;
            }
            geomeans.push(geomean);
        }
    }
    if !geomeans.is_empty() {
        let overall = geomeans
            .iter()
            .product::<f64>()
            .powf(1.0 / geomeans.len() as f64);
        println!(
            "all tree variants geomean ratio {overall:.4} (limit {CHECKPOINT_GEOMEAN_LIMIT:.4}): {}",
            if overall <= CHECKPOINT_GEOMEAN_LIMIT {
                "PASS"
            } else {
                "FAIL"
            }
        );
        if overall > CHECKPOINT_GEOMEAN_LIMIT {
            failures += 1;
        }
    }
    if failures == 0 {
        Ok(())
    } else {
        Err(format!(
            "tree checkpoint failed ({failures} gate/case failures)"
        ))
    }
}

fn backend_checkpoint() -> Result<(), String> {
    let cases = [
        (
            "plain-block",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/scalar_plain_multiline.yml"
            ),
        ),
        (
            "json-shaped",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benches/corpus/compile_commands.json"
            ),
        ),
    ];
    let mut ratios = Vec::new();
    for (name, file) in cases {
        let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
        let inner = CHECKPOINT_TARGET_BYTES.div_ceil(source.len()).max(1);
        let mut samples = Vec::new();
        let mut digest = 0;
        for _ in 0..iters().max(9) {
            let (t1, t3, current) = backend_sample(file, inner)?;
            digest = current;
            samples.push((t1, t3));
        }
        samples.sort_by_key(|sample| sample.0 + sample.1);
        let (t1, t3) = samples[samples.len() / 2];
        let ratio = t3 as f64 / t1 as f64;
        println!(
            "{name}: digest={digest:016x} T1 {t1} ns/parse T3 {t3} ns/parse ratio {ratio:.4} (limit {CHECKPOINT_CASE_LIMIT:.2})"
        );
        ratios.push(ratio);
    }
    let geomean = ratios
        .iter()
        .product::<f64>()
        .powf(1.0 / ratios.len() as f64);
    println!("T3/T1 backend geomean ratio {geomean:.4} (limit {CHECKPOINT_GEOMEAN_LIMIT:.4})");
    if ratios.iter().any(|&ratio| ratio > CHECKPOINT_CASE_LIMIT)
        || geomean > CHECKPOINT_GEOMEAN_LIMIT
    {
        return Err("T3/T1 backend checkpoint exceeded its parity limit".to_string());
    }
    Ok(())
}

fn bench_tree_digest<T: TreeView>(tree: &T, source: &[u8], arena: &[u8], emitted: &[u8]) -> u64 {
    let mut h = 14_695_981_039_346_656_037;
    h = digest_u64(h, tree.size() as u64);
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        let node = tree.node(id);
        h = digest_u32(h, id.get());
        h = digest_u32(h, node.ty().bits());
        for link in [node.parent(), node.first_child(), node.last_child()] {
            h = digest_u32(h, link.map_or(u32::MAX, NodeId::get));
        }
        for span in [node.key().get(), node.val().get()] {
            match span {
                Some(span) => {
                    h = digest_u32(h, 1);
                    h = digest_u32(h, span.start());
                    h = digest_u32(h, span.len());
                }
                None => h = digest_u32(h, 0),
            }
        }
        let mut child = node.first_child();
        let mut children = Vec::new();
        while let Some(id) = child {
            children.push(id);
            child = tree.node(id).next_sibling();
        }
        stack.extend(children.into_iter().rev());
    }
    h = digest_u64(h, source.len() as u64);
    h = digest_update(h, source);
    h = digest_u64(h, arena.len() as u64);
    h = digest_update(h, arena);
    h = digest_u64(h, emitted.len() as u64);
    digest_update(h, emitted)
}

fn tree_bench(variant: &str, file: &str, inner: usize) -> Result<CheckpointMeasurement, String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    if inner == 0 {
        return Err("inner must be positive".to_string());
    }
    let mut total_ns = 0u128;
    let mut per_parse_ns = Vec::with_capacity(inner);
    let mut digest = 0u64;
    match variant {
        "parse-fresh" | "parse-reserve" => {
            let opts = ParserOptions::default().estimate_capacity(variant == "parse-reserve");
            for _ in 0..inner {
                let begin = Instant::now();
                let tree = parse_tree_with(black_box(&source), opts)
                    .map_err(|e| format!("tree parse failed: {e:?}"))?;
                let elapsed = begin.elapsed().as_nanos();
                total_ns = total_ns.saturating_add(elapsed);
                per_parse_ns.push(elapsed);
                digest = bench_tree_digest(&tree, tree.source().unwrap_or(&[]), tree.arena(), &[]);
            }
        }
        "parse-reuse" => {
            let mut tree = Tree::new().map_err(|e| format!("tree allocation failed: {e:?}"))?;
            let mut buf = source.clone();
            for _ in 0..inner {
                // C++ clears the reusable tree and copies the pristine source
                // outside the timed region; only the parse itself is measured.
                let mut sink = TreeHandler::from_tree(tree)
                    .map_err(|e| format!("tree reuse reset failed: {e:?}"))?;
                buf.clear();
                buf.extend_from_slice(&source);
                sink.reserve_from_source(&buf, ParserOptions::default())
                    .map_err(|e| format!("tree reuse reserve failed: {e:?}"))?;
                let begin = Instant::now();
                let sink = parse_in_place(sink, black_box(&mut buf), ParserOptions::default())
                    .map_err(|e| format!("tree reuse parse failed: {e:?}"))?;
                let elapsed = begin.elapsed().as_nanos();
                tree = sink.into_tree();
                tree.set_source(buf.clone());
                total_ns = total_ns.saturating_add(elapsed);
                per_parse_ns.push(elapsed);
                digest = bench_tree_digest(&tree, &buf, tree.arena(), &[]);
            }
        }
        "emit-size" | "emit-buffer" | "emit-fixed" => {
            let tree = parse_tree_with(&source, ParserOptions::default())
                .map_err(|e| format!("tree parse failed: {e:?}"))?;
            let opts = EmitOptions::default();
            let mut out = Vec::new();
            if variant != "emit-size" {
                let mut empty = [];
                let size = emit_yaml(&tree, tree.root(), opts, &mut empty)
                    .map_err(|e| format!("emit sizing failed: {e:?}"))?
                    .required;
                out.resize(size, 0);
            }
            for _ in 0..inner {
                let begin = Instant::now();
                let mut emitted: &[u8] = &[];
                if variant == "emit-size" {
                    let mut empty = [0u8; 0];
                    emit_yaml(black_box(&tree), tree.root(), opts, &mut empty)
                        .map_err(|e| format!("emit failed: {e:?}"))?;
                } else {
                    let result =
                        emit_yaml(black_box(&tree), tree.root(), opts, black_box(&mut out))
                            .map_err(|e| format!("emit failed: {e:?}"))?;
                    if !result.is_complete() {
                        return Err("emission did not fit its sized buffer".to_string());
                    }
                    emitted = result.bytes;
                }
                let elapsed = begin.elapsed().as_nanos();
                total_ns = total_ns.saturating_add(elapsed);
                per_parse_ns.push(elapsed);
                digest =
                    bench_tree_digest(&tree, tree.source().unwrap_or(&[]), tree.arena(), emitted);
            }
        }
        other => return Err(format!("unknown tree benchmark variant: {other}")),
    }
    per_parse_ns.sort_unstable();
    Ok(CheckpointMeasurement {
        digest,
        total_ns,
        median_ns: per_parse_ns[per_parse_ns.len() / 2],
    })
}

/// Parse `file` repeatedly, timing only the parse. Used for profiling the
/// Rust side of the §9.3 checkpoint in isolation.
fn parser_loop(file: &str, iters: usize) -> Result<(), String> {
    let source = std::fs::read(file).map_err(|e| format!("could not read {file}: {e}"))?;
    let mut buf = source.clone();
    let mut samples = Vec::with_capacity(iters);
    for iteration in 0..iters {
        buf.copy_from_slice(&source);
        let begin = Instant::now();
        let handler = parse_in_place(
            IntsHandler::new(),
            black_box(&mut buf[..]),
            ParserOptions::default(),
        )
        .map_err(|e| format!("parse failed at iteration {}: {e:?}", iteration + 1))?;
        samples.push(begin.elapsed().as_nanos() as f64);
        black_box(handler.evts().len());
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let min = samples.first().copied().unwrap_or(0.0);
    let median = samples[samples.len() / 2];
    println!("{file}: {iters} parses, min {min:.1} ns/parse, median {median:.1} ns/parse");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 5 && args[1] == "tree-bench" {
        let inner = match args[4].parse::<usize>() {
            Ok(inner) if inner > 0 => inner,
            _ => {
                eprintln!("tree-bench: inner must be a positive decimal integer");
                std::process::exit(2);
            }
        };
        match tree_bench(&args[2], &args[3], inner) {
            Ok(measurement) => {
                println!(
                    "ok {:016x} {} {} {}",
                    measurement.digest, measurement.median_ns, inner, measurement.total_ns
                );
            }
            Err(e) => {
                eprintln!("microbench: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.len() == 3 && args[1] == "tree-checkpoint" {
        if let Err(e) = tree_checkpoint(Path::new(&args[2])) {
            eprintln!("microbench: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 2 && args[1] == "backend-checkpoint" {
        if let Err(e) = backend_checkpoint() {
            eprintln!("microbench: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 3 && args[1] == "parser-checkpoint" {
        if let Err(e) = parser_checkpoint(Path::new(&args[2])) {
            eprintln!("microbench: {e}");
            std::process::exit(1);
        }
        return;
    }
    if (args.len() == 3 || args.len() == 4) && args[1] == "parser-loop" {
        let iters = args
            .get(3)
            .and_then(|value| value.parse().ok())
            .unwrap_or(100);
        if let Err(e) = parser_loop(&args[2], iters) {
            eprintln!("microbench: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 4 && args[1] == "parser-bench" {
        let inner = match args[3].parse::<usize>() {
            Ok(inner) if inner > 0 => inner,
            _ => {
                eprintln!("parser-bench: inner must be a positive decimal integer");
                std::process::exit(2);
            }
        };
        match bench_rust_ints(&args[2], inner) {
            Ok(measurement) => {
                println!(
                    "ok {:016x} {} {} {}",
                    measurement.digest, measurement.median_ns, inner, measurement.total_ns
                );
            }
            Err(e) => {
                eprintln!("microbench: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.len() != 1 {
        eprintln!(
            "usage: microbench [backend-checkpoint] [parser-checkpoint <oracle-cpp>] [tree-checkpoint <oracle-cpp>] [parser-loop <file> [iters]] [parser-bench <file> <inner>] [tree-bench <variant> <file> <inner>]"
        );
        std::process::exit(2);
    }

    println!("microbench: nodes={} iters={}", nodes(), iters());
    bench_spans();
    bench_filters();
    bench_swar();
    bench_tree();
    println!("done");
}
