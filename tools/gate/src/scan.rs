//! The Part-A AI-code-smell scanner (plan §12.1.7, AI_GUIDELINES.md).
//!
//! It flags the mechanical surface tells only — emoji, code fences in source
//! files, chat/placeholder phrases, stub macros, banned generic function names
//! and sentence-long identifiers. The substance tells (tutorial-shaped code,
//! over-engineering, style that ignores the surrounding code) need a human
//! reviewer and are not attempted here.
//!
//! Pattern literals are stored with a `|` marker that is stripped at runtime,
//! so this file never contains the flagged phrase verbatim and cannot flag
//! itself.

use crate::util::{Res, repo_root, run};
use std::fs;
use std::path::Path;

/// Extensions that get the full source-file check set.
const SOURCE_EXTS: [&str; 10] = [
    "rs", "toml", "yml", "yaml", "cpp", "hpp", "h", "py", "sh", "cmake",
];

/// Extension-less build files that get the full source-file check set.
const SOURCE_BASENAMES: [&str; 3] = ["CMakeLists.txt", "Makefile", "Dockerfile"];

/// Extensions that get the emoji-only check (docs and data).
const DOC_EXTS: [&str; 2] = ["md", "txt"];

/// Path prefixes excluded from scanning: vendored third-party data, build
/// output, the C++ submodule, and C++ wrappers whose benchmark identifiers are
/// upstream API names, not ours.
const EXCLUDED: [&str; 9] = [
    "ext/",
    "fixtures/",
    "benches/corpus/",
    "benches/results/",
    "target/",
    "fuzz/corpus/",
    "fuzz/artifacts/",
    "tools/oracle-cpp/",
    "bm/bm_",
];

/// Unicode blocks treated as emoji: miscellaneous symbols and pictographs,
/// dingbats, supplemental arrows/symbols, variation selectors, regional
/// indicators (flags).
const EMOJI_RANGES: [(u32, u32); 5] = [
    (0x1F000, 0x1FAFF),
    (0x2600, 0x27BF),
    (0x2B00, 0x2BFF),
    (0xFE00, 0xFE0F),
    (0x1F1E6, 0x1F1FF),
];

/// Chat-voice and placeholder phrases (catalog Part A, tells 1/5/6).
const CHAT: [&str; 12] = [
    "Here|'s the",
    "Good| catch",
    "You|'re absolutely right",
    "As an| AI",
    "TODO|: implement",
    "rest of| your code",
    "rest of| the code",
    "rest of| the implementation",
    "your| logic here",
    "existing| code unchanged",
    "implementation| goes here",
    "I| apologize",
];

/// Same, but only flagged at the start of a line (trailing preambles).
const LINE_START: [&str; 2] = ["Note|:", "Remember|:"];

/// Stub macros — a stub means the file is unfinished (tell 5, a bug class).
const STUB: [&str; 2] = ["tod|o!(", "unimplemented|!("];

/// Banned domain-free placeholder function names (tell 4).
const BANNED_FN: [&str; 8] = [
    "process_|data(",
    "handle_|data(",
    "do_|stuff(",
    "do_|something(",
    "process_|item(",
    "handle_|item(",
    "do_|the_thing(",
    "process_|everything(",
];

/// Strip the `|` marker, producing the real pattern at runtime.
fn d(s: &str) -> String {
    s.replace('|', "")
}

fn is_emoji(ch: char) -> bool {
    let c = ch as u32;
    EMOJI_RANGES.iter().any(|(lo, hi)| c >= *lo && c <= *hi)
}

/// Split a line into identifier-ish tokens. Tokens that begin with a digit
/// are numeric literals (`0xC0FFEE`, `1_000_000`), not names, and are kept:
/// the caller decides what to do with them.
fn identifiers(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in line.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            cur.push(ch);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A name is sentence-long when it is snake_case with 4+ separators or
/// camelCase with 5+ interior capitals (tell 7). ALL-CAPS constants are not
/// identifiers in this sense and are skipped.
fn too_verbose(ident: &str) -> bool {
    if ident.len() < 8 {
        return false;
    }
    if ident.chars().any(|c| c.is_lowercase()) {
        if ident.contains('_') {
            ident.matches('_').count() >= 4
        } else {
            ident.chars().skip(1).filter(|c| c.is_uppercase()).count() >= 5
        }
    } else {
        false
    }
}

/// Scan one text; `is_source` selects the full check set. Returns findings as
/// `file:line: message` strings.
pub fn scan_text(name: &str, text: &str, is_source: bool) -> Vec<String> {
    let mut out = Vec::new();
    let fence = "`".repeat(3);
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        // The mandated project warning is the one intentional emoji exception.
        for ch in line.chars() {
            if line.contains("VIBE-CODED SLOP WARNING") {
                break;
            }
            if is_emoji(ch) {
                out.push(format!("{name}:{n}: emoji U+{:04X}", ch as u32));
                break;
            }
        }
        if !is_source {
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with(&fence) {
            out.push(format!("{name}:{n}: code fence inside a source file"));
        }
        for p in CHAT {
            let p = d(p);
            if line.contains(&p) {
                out.push(format!("{name}:{n}: chat/placeholder phrase: {p}"));
            }
        }
        for p in LINE_START {
            let p = d(p);
            if trimmed.starts_with(&p) {
                out.push(format!("{name}:{n}: chat preamble at line start: {p}"));
            }
        }
        for p in STUB {
            let p = d(p);
            if line.contains(&p) {
                out.push(format!("{name}:{n}: stub macro left in: {p}"));
            }
        }
        if line.contains("fn ") {
            for b in BANNED_FN {
                let b = d(b);
                if line.contains(&b) {
                    out.push(format!("{name}:{n}: generic placeholder name: {b}"));
                }
            }
        }
        // Identifiers inside backticks are code references (e.g. a C++ name
        // cited in a doc comment), not prose names: scan only the segments
        // outside backticks.
        for (seg_idx, seg) in line.split('`').enumerate() {
            if seg_idx % 2 == 1 {
                continue;
            }
            for ident in identifiers(seg) {
                // Numeric literals are not names.
                if ident.starts_with(|c: char| c.is_ascii_digit()) {
                    continue;
                }
                if too_verbose(&ident) {
                    out.push(format!("{name}:{n}: over-verbose identifier: {ident}"));
                }
            }
        }
    }
    out
}

fn excluded(rel: &str) -> bool {
    EXCLUDED.iter().any(|p| rel.starts_with(p))
}

/// Scan every tracked (or staged-but-unignored) text file in the repository.
pub fn scan_files() -> Res<()> {
    let root = repo_root()?;
    let listing = run(
        "git",
        &["ls-files", "--cached", "--others", "--exclude-standard"],
        &[],
    )?;
    let mut findings: Vec<String> = Vec::new();
    let mut scanned = 0usize;
    for rel in listing.lines() {
        if rel.is_empty() || excluded(rel) {
            continue;
        }
        let ext = Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let basename = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let is_source = SOURCE_EXTS.contains(&ext) || SOURCE_BASENAMES.contains(&basename);
        if !is_source && !DOC_EXTS.contains(&ext) {
            continue;
        }
        let path = root.join(rel);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue; // binary file
        };
        scanned += 1;
        findings.extend(scan_text(rel, &text, is_source));
    }
    if findings.is_empty() {
        println!("scan: {scanned} files clean");
        Ok(())
    } else {
        for f in &findings {
            eprintln!("{f}");
        }
        Err(format!(
            "scan: {} finding(s) across {scanned} files",
            findings.len()
        ))
    }
}
