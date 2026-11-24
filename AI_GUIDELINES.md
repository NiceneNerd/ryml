# AI guidelines for this repository

This port is written by an AI agent from a specification. The characteristic
failure is not a syntax error but a **shape** error: code that compiles and
passes a happy-path test yet is wrong for the job. Read this file at the start
of every task. The evidence-weighted catalog behind these rules is §12.1 of the
plan; the mechanical checks run in the phase gate (`cargo run -p gate -- scan`
plus clippy).

## 1. Classify before you fix

- **Bug** — swallowed errors, placeholder stubs, hallucinated APIs. Fix because
  the code is wrong.
- **Substance** — tutorial-shaped code, over-engineering, style that ignores
  the surrounding code, mixed skill level. Compiles and runs, but wrong for the
  job.
- **Cosmetic** — narrating comments, emoji, chat artifacts, generic names,
  sentence-long identifiers. Strip because they read as machine-generated.

Fix order: bug, then substance, then cosmetic. A clean cosmetic pass never
substitutes for the other two, and a tidy surface never ends a review.

## 2. Rust rules (library code)

- No `unwrap()`, `expect()`, `panic!`, `todo!`, `unimplemented!` in
  `crates/ryml` or `tools/gate` source. Either return an error, or keep the
  call and add an inline comment naming the invariant that makes it
  unreachable. Use `debug_assert!` for internal invariants (ryml's
  `RYML_ASSERT_*`). Test and benchmark targets may opt back in with a
  file-level `#![allow(clippy::unwrap_used, clippy::expect_used)]` — nothing
  else may be silenced with `#[allow]`; delete dead code instead.
- The parser hot path deliberately uses a register-sized error code (plan
  §6.9). Do not "improve" it into a `Result<_, Error>` at every call site, and
  do not swallow it either.
- Comment **why**, not **what**. Delete any comment that restates the line
  next to it.
- No emoji anywhere in source, strings, logs or commit messages.
- No chat voice in files: no code fences in source files, no "Here's the …",
  no "Good catch", no trailing "Note:" preamble.
- No stubs: no `todo!()`, no "rest of the implementation" comments. A stub means
  the phase is not done.
- No banned generic names: `process_data`, `handle_data`, `do_stuff`,
  `do_something`, `process_item`, and friends. If you cannot name the function
  for its actual job, it is doing too much.
- No sentence-long identifiers: at most three `_` in a snake_case name, at
  most four interior capitals in a camelCase name.
- Doc comments (`///`) are required on public items (`missing_docs` is denied).
  Do not put doc comments on every private helper.

## 3. Match this codebase, not a textbook

- Read the neighbouring code before writing: the C++ original in
  `ext/rapidyaml` for behaviour, the sibling Rust module for style.
- The parser stays ryml's non-recursive, flag-driven state machine with
  retrofit events. A recursive-descent parser with a token AST is forbidden;
  if a slice seems to need one, the slice is mis-designed.
- The C++ oracle (`ext/rapidyaml`, via `tools/oracle-cpp`) is the arbiter of
  correctness, not intuition or "it looks right".
- Node, span, origin and filter decisions are already made (plan §6). Do not
  re-derive them per file.
- Anti-over-correction: do not add a check the neighbouring C++ code does not
  have, an abstraction with one caller, a layer "for extensibility", or a type
  annotation on every local. But do not omit a check the C++ *does* have. The
  anchor in both directions: match the level the surrounding code operates at.

## 4. Two disciplines for every change

- **Entry test first**: the new behaviour starts as a failing test that names
  it. Expected values come from the YAML test suite or the oracle — never
  invented.
- **Deletion mirror**: after the implementation lands, deleting it must make
  the test fail.

## 5. What not to chase

- Left-in debug logging is not evidence of AI authorship (do not flag it in
  review, and do not produce chatty success logs either).
- Deliberately not using a crate (for example the hand-written SWAR capacity
  estimator) is a specified decision, not wheel reinvention.
- Over-defensive validation of impossible states: do not flag it in review;
  do not produce it.

## 6. Reviewer duties (the human side of the loop)

- A clean, lint-passing surface does not end the review; read the diff against
  the neighbours.
- If a line cannot be explained, it does not ship.
