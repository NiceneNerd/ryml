//! The Phase 0 gate checks, plus the individual checks exposed as subcommands.

use crate::scan;
use crate::util::{Res, cargo, repo_root, run, run_in};
use std::fs;
use std::path::Path;

/// The pinned C++ oracle commit (decision D18): the `ext/rapidyaml` submodule.
pub const ORACLE_COMMIT: &str = "9eb7ceb2af8211207ec9e93343e087586946f36f";

const ORACLE_URL: &str = "https://github.com/biojppm/rapidyaml.git";

/// Feature combinations the core crate must build, lint, test and document
/// under: T1 (default/std), T3 (no alloc), T2 (alloc without std).
const FEATURE_COMBOS: [&[&str]; 3] = [
    &[],
    &["--no-default-features"],
    &["--no-default-features", "--features", "alloc"],
];

/// Directories whose immediate children may be first-party crates.
const CRATE_GROUPS: [&str; 2] = ["crates", "tools"];

fn step(name: &str) {
    println!("gate: {name}");
}

/// The full Phase 0 gate. Add `phase-N` here as phases land.
pub fn phase0() -> Res<()> {
    step("fmt");
    check_fmt()?;
    step("clippy (gate)");
    check_gate_clippy()?;
    for combo in FEATURE_COMBOS {
        step(&format!("clippy -p ryml {}", combo.join(" ")));
        check_clippy(combo)?;
        step(&format!("test -p ryml {}", combo.join(" ")));
        check_test(combo)?;
        step(&format!("doc -p ryml {}", combo.join(" ")));
        check_doc(combo)?;
    }
    step("no-default-features dependency graph");
    check_deps_empty()?;
    step("forbid(unsafe_code)");
    check_unsafe()?;
    step("oracle submodule pin");
    check_pin()?;
    step("package readiness");
    check_package()?;
    step("smell scan");
    scan::scan_files()?;
    step("commit message");
    check_last_commit()?;
    Ok(())
}

/// The Phase 1 gate: everything from Phase 0, plus the live C++ filter
/// differential when the oracle binary is available (the CI oracle job
/// builds it into `build-oracle/`; locally, build it with
/// `cmake -S tools/oracle-cpp -B build-oracle && cmake --build build-oracle`).
/// The recorded-baseline comparison always runs inside `cargo test`.
pub fn phase1() -> Res<()> {
    phase0()?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        step("filter differential vs live C++ oracle");
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "filter_diff",
                "filter_vs_live_oracle",
                "--",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
    } else {
        step("filter differential vs live C++ oracle (skipped: no build-oracle/oracle-cpp)");
    }
    step("storage microbenchmarks (T1 vs T3)");
    check_microbench()?;
    Ok(())
}

/// The Phase 2 gate: everything from Phase 1, plus the strict byte-identical
/// parser differential against the recorded baseline, YAML test-suite event
/// conformance and, when available, the live C++ oracle. The parser tests are
/// `#[ignore]`d so that the earlier
/// phase gates do not fail on later, deliberately unfinished parser slices.
pub fn phase2() -> Res<()> {
    phase1()?;
    step("parser differential vs recorded C++ baseline");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "events_diff",
            "parser_vs_baseline",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
        ],
        &[],
    )?;
    step("JSON parser differential vs recorded C++ baseline");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "json_diff",
            "json_parser_vs_baseline",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
        ],
        &[],
    )?;
    step("YAML test-suite events (LF and CRLF)");
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        // With the oracle as the reference, ryml's deviations from the YAML
        // spec are documented instead of reported as porting failures.
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "yaml_suite",
                "yaml_suite_events",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str)],
        )?;
    } else {
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "yaml_suite",
                "yaml_suite_events",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[],
        )?;
    }
    if oracle.is_file() {
        step("parser differential vs live C++ oracle");
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "events_diff",
                "parser_vs_live_oracle",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
        step("JSON parser differential vs live C++ oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "json_diff",
                "json_vs_live_oracle",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
        step("parser performance checkpoint (plan §9.3, slice 2)");
        run(
            cargo(),
            &[
                "run",
                "--release",
                "-p",
                "microbench",
                "--",
                "parser-checkpoint",
                oracle_str.as_str(),
            ],
            &[],
        )?;
    } else {
        step("parser differential vs live C++ oracle (skipped: no build-oracle/oracle-cpp)");
        step("parser performance checkpoint (skipped: no build-oracle/oracle-cpp)");
    }
    Ok(())
}

/// The Phase 3 gate: everything from Phase 2, plus the canonical tree-dump
/// differential against the recorded baseline and, when available, the live
/// C++ oracle. The tree tests are `#[ignore]`d so earlier gates stay green
/// while the tree API is being ported.
pub fn phase3() -> Res<()> {
    phase2()?;
    step("tree differential vs recorded C++ baseline");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "tree_dump",
            "tree_vs_baseline",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
        ],
        &[],
    )?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        step("tree differential vs live C++ oracle");
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "tree_dump",
                "tree_vs_live_oracle",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
        step("tree mutation/merge differentials vs live C++ oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "tree_mutation",
                "--",
                "--ignored",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
        step("typed scalar differential vs live C++ oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "scalar_read",
                "scalar_vs_live_oracle",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
    } else {
        step("tree differential vs live C++ oracle (skipped: no build-oracle/oracle-cpp)");
    }
    Ok(())
}

/// The Phase 4 gate: everything from Phase 3, plus recorded and live emission
/// differentials, option matrices, round trips and scalar formatting.
pub fn phase4() -> Res<()> {
    phase3()?;
    step("emission differential vs recorded C++ baseline");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "emit_diff",
            "emit_vs_baseline",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
        ],
        &[],
    )?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        step("YAML/JSON emission differentials vs live C++ oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "emit_diff",
                "--",
                "--ignored",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
        step("scalar formatting differential vs live c4core oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "scalar_write",
                "scalar_vs_live_oracle",
                "--",
                "--ignored",
                "--exact",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
    } else {
        step("emission/scalar live differentials (skipped: no build-oracle/oracle-cpp)");
    }
    Ok(())
}

/// The Phase 5 gate: everything from Phase 4, plus recorded and live
/// reference-resolution differentials and adversarial depth/expansion tests.
pub fn phase5() -> Res<()> {
    phase4()?;
    step("resolver differential vs recorded C++ baseline");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "resolve_diff",
            "resolver_vs_baseline",
            "--",
            "--ignored",
            "--exact",
            "--nocapture",
        ],
        &[],
    )?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        for (label, test) in [
            (
                "resolver option/error differential vs live C++ oracle",
                "resolver_vs_live_oracle",
            ),
            (
                "whole-corpus resolver differential vs live C++ oracle",
                "corpus_vs_live_oracle",
            ),
        ] {
            step(label);
            run(
                cargo(),
                &[
                    "test",
                    "-p",
                    "ryml",
                    "--test",
                    "resolve_diff",
                    test,
                    "--",
                    "--ignored",
                    "--exact",
                    "--nocapture",
                ],
                &[("RYML_ORACLE_BIN", oracle_str.as_str())],
            )?;
        }
    } else {
        step("resolver live differentials (skipped: no build-oracle/oracle-cpp)");
    }
    Ok(())
}

/// The Phase 6 gate: everything from Phase 5, plus fixed-capacity parser,
/// event and resolver differentials, sampled large-input capacity sweeps, and
/// the T3-versus-T1 backend checkpoint.
pub fn phase6() -> Res<()> {
    phase5()?;
    step("fixed-parser, event, resolver and capacity differentials");
    run(
        cargo(),
        &[
            "test",
            "-p",
            "ryml",
            "--test",
            "fixed_parse",
            "--test",
            "fixed_events",
            "--test",
            "capacity_sweep",
            "--test",
            "fixed_resolve_capacity",
        ],
        &[],
    )?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        let Some(oracle_str) = oracle.to_str() else {
            return Err("oracle path is not utf-8".to_string());
        };
        let oracle_str = oracle_str.to_string();
        step("fixed no-resize event sizing vs live C++ oracle");
        run(
            cargo(),
            &[
                "test",
                "-p",
                "ryml",
                "--test",
                "fixed_events",
                "--",
                "--ignored",
                "--nocapture",
            ],
            &[("RYML_ORACLE_BIN", oracle_str.as_str())],
        )?;
    } else {
        step("fixed no-resize event sizing (skipped: no build-oracle/oracle-cpp)");
    }
    step("T3 no-global-allocator embedded link");
    check_embedded()?;
    step("fuzz harness smoke");
    check_fuzz()?;
    step("T3/T1 parser backend checkpoint");
    let out = run(
        cargo(),
        &[
            "run",
            "-p",
            "microbench",
            "--release",
            "--",
            "backend-checkpoint",
        ],
        &[],
    )?;
    print!("{out}");
    Ok(())
}

/// Link the standalone T3 fixture for an embedded target. The fixture has no
/// global allocator and uses only fixed backends, so a successful link proves
/// that the no-alloc dependency graph is allocation-free.
fn check_embedded() -> Res<()> {
    let root = repo_root()?;
    let fixture = root.join("fixtures/embedded-t3");
    if !fixture.is_dir() {
        return Err("missing fixtures/embedded-t3".to_string());
    }
    // Use a gate-owned target directory so test runs never collide with a
    // developer's local fixture build.
    run_in(
        &fixture,
        cargo(),
        &["rustc", "--target", "thumbv7em-none-eabihf", "--release"],
        &[("CARGO_TARGET_DIR", "build-gate")],
    )?;
    Ok(())
}

/// Run the no-libFuzzer smoke suite for every fuzz harness. It uses the
/// generic nightly toolchain when the pinned nightly is not installed; the
/// pinned toolchain remains the recommended fuzzing configuration.
fn check_fuzz() -> Res<()> {
    let root = repo_root()?;
    let fixture = root.join("fuzz");
    if !fixture.is_dir() {
        return Err("missing fuzz crate".to_string());
    }
    let installed = run("rustup", &["toolchain", "list"], &[])?;
    let pinned_installed = installed
        .lines()
        .any(|line| line.contains("nightly-2026-11-01"));
    let envs = if pinned_installed {
        &[] as &[(&str, &str)]
    } else {
        &[("RUSTUP_TOOLCHAIN", "nightly")]
    };
    run_in(&fixture, cargo(), &["test", "--test", "smoke"], envs)?;
    Ok(())
}

/// Run the tree parse/emit checkpoint and retry up to five times, mirroring
/// `check_microbench`. Scheduler noise on shared machines can spike sub-millisecond
/// microbenchmarks well past the real structural ratio; a genuine regression
/// fails every attempt, while an unlucky spike clears on retry.
fn tree_checkpoint_ok(oracle: &Path) -> Res<()> {
    let mut last_err = None;
    for attempt in 1..=5 {
        let oracle_str = oracle
            .to_str()
            .ok_or_else(|| "oracle path is not utf-8".to_string())?;
        match run(
            cargo(),
            &[
                "run",
                "-p",
                "microbench",
                "--release",
                "--",
                "tree-checkpoint",
                oracle_str,
            ],
            &[],
        ) {
            Ok(out) => {
                print!("{out}");
                return Ok(());
            }
            Err(err) => {
                println!("gate: tree checkpoint attempt {attempt} failed: {err}");
                last_err = Some(err);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| "tree checkpoint failed".to_string()))
}

/// The Phase 7 gate: everything from Phase 6, plus the full tree
/// parse/emit benchmark matrix and final publish-readiness checks.
pub fn phase7() -> Res<()> {
    phase6()?;
    let oracle = repo_root()?.join("build-oracle/oracle-cpp");
    if oracle.is_file() {
        step("tree parse/emit performance checkpoint");
        tree_checkpoint_ok(&oracle)?;
    } else {
        step("tree parse/emit performance checkpoint (skipped: no build-oracle/oracle-cpp)");
    }
    step("final package readiness");
    run(
        cargo(),
        &["package", "-p", "ryml", "--allow-dirty", "--list"],
        &[],
    )?;
    Ok(())
}

/// Whether a Phase 1 microbench run completed and every T3/T1 ratio is inside
/// the structural-slowdown smoke bound.
fn microbench_ok(out: &str) -> Res<()> {
    const BOUND: f64 = 1.5;
    for line in out.lines() {
        if let Some(pos) = line.rfind("ratio") {
            let ratio_str = line[pos + "ratio".len()..].trim();
            let ratio: f64 = ratio_str
                .parse()
                .map_err(|_| format!("cannot parse microbench ratio in line: {line}"))?;
            if ratio > BOUND {
                return Err(format!(
                    "microbench T3/T1 ratio {ratio} exceeds smoke bound {BOUND}: {line}"
                ));
            }
        }
    }
    if !out.contains("done") {
        return Err("microbench did not complete".to_string());
    }
    Ok(())
}

/// Run the Phase 1 microbenchmarks at a small size and fail if no attempt has
/// every T3/T1 ratio within the structural-slowdown smoke bound (1.5x). The
/// retry is for scheduler noise on shared machines; a real structural slowdown
/// still fails every attempt. The formal D1 performance gates (5% geomean /
/// 10% per-case vs C++) are Phase 7.
fn check_microbench() -> Res<()> {
    let mut last_err = None;
    for attempt in 1..=3 {
        let out = run(
            cargo(),
            &["run", "-p", "microbench", "--release", "-q"],
            &[("MICROBENCH_NODES", "20000"), ("MICROBENCH_ITERS", "7")],
        )?;
        match microbench_ok(&out) {
            Ok(()) => return Ok(()),
            Err(err) => {
                println!("gate: microbench attempt {attempt} failed: {err}");
                last_err = Some(err);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| "microbench failed".to_string()))
}

fn check_fmt() -> Res<()> {
    run(cargo(), &["fmt", "--all", "--", "--check"], &[])?;
    Ok(())
}

fn check_gate_clippy() -> Res<()> {
    run(
        cargo(),
        &[
            "clippy",
            "-p",
            "gate",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        &[],
    )?;
    Ok(())
}

fn check_clippy(combo: &[&str]) -> Res<()> {
    let mut args: Vec<&str> = vec!["clippy", "-p", "ryml"];
    args.extend_from_slice(combo);
    args.extend_from_slice(&["--all-targets", "--", "-D", "warnings"]);
    run(cargo(), &args, &[])?;
    Ok(())
}

fn check_test(combo: &[&str]) -> Res<()> {
    let mut args: Vec<&str> = vec!["test", "-p", "ryml"];
    args.extend_from_slice(combo);
    run(cargo(), &args, &[])?;
    Ok(())
}

fn check_doc(combo: &[&str]) -> Res<()> {
    let mut args: Vec<&str> = vec!["doc", "-p", "ryml", "--no-deps"];
    args.extend_from_slice(combo);
    run(cargo(), &args, &[("RUSTDOCFLAGS", "-D warnings")])?;
    Ok(())
}

/// The T3 build must not pull in any dependency (decision D3 / plan §5.3).
fn check_deps_empty() -> Res<()> {
    let out = run(
        cargo(),
        &[
            "tree",
            "-p",
            "ryml",
            "--no-default-features",
            "--prefix",
            "none",
            "-e",
            "normal",
        ],
        &[],
    )?;
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() != 1 || !lines[0].starts_with("ryml v") {
        return Err(format!(
            "expected `ryml` alone under --no-default-features, got:\n{out}"
        ));
    }
    Ok(())
}

/// Every first-party crate root carries `#![forbid(unsafe_code)]` (D3). Crate
/// roots are discovered from the directory layout, so a crate added later
/// cannot silently escape the check.
pub fn check_unsafe() -> Res<()> {
    let root = repo_root()?;
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for group in CRATE_GROUPS {
        let Ok(entries) = fs::read_dir(root.join(group)) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() || !dir.join("Cargo.toml").is_file() {
                continue;
            }
            for candidate in ["src/lib.rs", "src/main.rs"] {
                let file = dir.join(candidate);
                if file.is_file() {
                    roots.push(file);
                }
            }
        }
    }
    if roots.is_empty() {
        return Err("no first-party crate roots discovered".to_string());
    }
    for path in roots {
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if !text.contains("#![forbid(unsafe_code)]") {
            return Err(format!(
                "{} is missing #![forbid(unsafe_code)]",
                path.display()
            ));
        }
    }
    Ok(())
}

/// The `ext/rapidyaml` submodule is present, registered with the canonical
/// upstream URL, and checked out at the pinned oracle commit (D18).
pub fn check_pin() -> Res<()> {
    let root = repo_root()?;
    let out = run("git", &["ls-files", "-s", "ext/rapidyaml"], &[])?;
    let expected = format!("160000 {ORACLE_COMMIT} 0\text/rapidyaml");
    if out.trim_end() != expected {
        return Err(format!(
            "ext/rapidyaml gitlink is not the pinned commit\nexpected: {expected}\ngot:      {}",
            out.trim_end()
        ));
    }
    let modules = fs::read_to_string(root.join(".gitmodules"))
        .map_err(|e| format!("cannot read .gitmodules: {e}"))?;
    if !modules.contains(&format!("url = {ORACLE_URL}"))
        || !modules.contains("path = ext/rapidyaml")
    {
        return Err(format!(
            ".gitmodules does not pin {ORACLE_URL} at ext/rapidyaml:\n{modules}"
        ));
    }
    let head = run("git", &["-C", "ext/rapidyaml", "rev-parse", "HEAD"], &[])?;
    if head.trim() != ORACLE_COMMIT {
        return Err(format!(
            "ext/rapidyaml HEAD is {} but the pin is {ORACLE_COMMIT}",
            head.trim()
        ));
    }
    Ok(())
}

/// `crates/ryml` is publishable in shape: `cargo package --list` works and the
/// files a published crate needs are included, and the manifest carries the
/// required metadata. This is a local check only; publishing is the
/// maintainer's action (D19).
pub fn check_package() -> Res<()> {
    let root = repo_root()?;
    let listing = run(
        cargo(),
        &["package", "-p", "ryml", "--allow-dirty", "--list"],
        &[],
    )?;
    for needed in ["Cargo.toml", "LICENSE", "README.md", "src/lib.rs"] {
        if !listing.lines().any(|l| l.trim_end() == needed) {
            return Err(format!(
                "cargo package --list does not include {needed}:\n{listing}"
            ));
        }
    }
    let manifest = fs::read_to_string(root.join("crates/ryml/Cargo.toml"))
        .map_err(|e| format!("cannot read crates/ryml/Cargo.toml: {e}"))?;
    for field in [
        "description",
        "documentation",
        "license",
        "readme",
        "rust-version",
        "edition",
    ] {
        if !manifest.contains(field) {
            return Err(format!("crates/ryml/Cargo.toml is missing `{field}`"));
        }
    }
    Ok(())
}

/// The last commit message (subject and body) must be clean of emoji and
/// chat preamble.
fn check_last_commit() -> Res<()> {
    if run("git", &["rev-parse", "--verify", "HEAD"], &[]).is_err() {
        println!("gate: no commits yet, skipping commit-message check");
        return Ok(());
    }
    let message = run("git", &["log", "-1", "--format=%B"], &[])?;
    let message = message.trim_end();
    let findings = scan::scan_text("<commit-message>", message, true);
    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings.join("\n"))
    }
}
