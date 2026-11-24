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

/// First-party crate roots that must carry `#![forbid(unsafe_code)]` (D3).
const CRATE_ROOTS: [&str; 2] = ["crates/ryml/src/lib.rs", "tools/gate/src/main.rs"];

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

/// Every first-party crate root carries `#![forbid(unsafe_code)]` (D3).
pub fn check_unsafe() -> Res<()> {
    let root = repo_root()?;
    for rel in CRATE_ROOTS {
        let path = root.join(rel);
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if !text.contains("#![forbid(unsafe_code)]") {
            return Err(format!("{rel} is missing #![forbid(unsafe_code)]"));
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

/// The last commit message must be clean of emoji and chat preamble.
fn check_last_commit() -> Res<()> {
    if run("git", &["rev-parse", "--verify", "HEAD"], &[]).is_err() {
        println!("gate: no commits yet, skipping commit-message check");
        return Ok(());
    }
    let subject = run("git", &["log", "-1", "--format=%s"], &[])?;
    let subject = subject.trim_end();
    let findings = scan::scan_text("<commit-message>", subject, true);
    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings.join("\n"))
    }
}
