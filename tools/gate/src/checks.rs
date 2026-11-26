//! The Phase 0 gate checks, plus the individual checks exposed as subcommands.

use crate::scan;
use crate::util::{Res, cargo, repo_root, run};
use std::fs;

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
    } else {
        step("tree differential vs live C++ oracle (skipped: no build-oracle/oracle-cpp)");
    }
    Ok(())
}

/// Run the Phase 1 microbenchmarks at a small size and fail if any T3/T1
/// ratio exceeds the structural-slowdown smoke bound (1.5x). The formal
/// D1 performance gates (5% geomean / 10% per-case vs C++) are Phase 7.
fn check_microbench() -> Res<()> {
    let out = run(
        cargo(),
        &["run", "-p", "microbench", "--release", "-q"],
        &[("MICROBENCH_NODES", "20000"), ("MICROBENCH_ITERS", "7")],
    )?;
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
