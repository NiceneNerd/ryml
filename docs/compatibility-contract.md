# Compatibility contract (behaviour matrix)

This is the behaviour matrix the port is held to. The arbiter of correctness is
rapidyaml 0.16.0, exercised through the differential oracle built from its C++
source.

The port is behaviourally equivalent to ryml 0.16.0, **including its deliberate
deviations** from the YAML specification:

| Deviation | Behaviour to reproduce |
|---|---|
| Container mapping keys | Rejected by the tree representation. The parser and integer events still support them. The tree handler must produce a clear error, not silently mis-parse. |
| Tab tokens | Tabs after `:` and `-` are not accepted tokens. This matches the default configuration; the Rust crate does not expose alternative compile-time modes. |
| `%YAML` directive | Accepted and ignored. |
| `%TAG` directive | Supported, with a default maximum of 4 directives per tree. |
| UTF-16 / UTF-32 | Not supported. UTF-8 only. |
| BOM | Correctly handled at the start of a stream or document; ignored inside scalars (not re-quoted on emit). |
| Duplicate mapping keys | Allowed. Uniqueness is the application's concern, enforced by post-parse walk if desired. |

## Departures from the pinned reference

- Double-quoted scalars that outgrow the source while filtering (`\L` and `\P`
  after other escapes) are finished from the untouched tail of the subject
  rather than by filtering the buffer a second time. The reference filters the
  already-rewritten buffer again, which can reject valid documents
  (`check failed: rsd.valid()`) or silently change the scalar, for example
  turning `"\n\L\L"` into a space and two line separators. The port finishes
  such scalars correctly; `crates/ryml/tests/dquoted_growth.rs` pins the
  behaviour. Values, span origins and arena usage are unchanged wherever the
  reference already parses the document.

## Additional parity requirements

- **Parser options**: `detect_flow_ml`, `flow_ml_style` (`FLOW_ML1` default),
  `resolve_tags`, `resolve_tags_all`, `scalar_filtering`, `locations`,
  `estimate_capacity`, `estimate_capacity_min_size` (131 072 default).
- **Emit options**: `indent_flow_ml`, `force_flow_spc`, `max_cols` (80 default),
  `emit_nonroot_key`, `emit_nonroot_dash`, `json_err_on_stream`,
  `json_err_on_tag`, `json_err_on_anchor`, `max_depth` (64 default).
- **Resolve options**: `clear_anchors`, `whole_scope`,
  `ignore_missing_anchors`, `accept_multiple_anchors`, `pick_last`,
  `priority_original`, `priority_mergedin`, `keep_repeated_keys`,
  `merge_always`, `err_on_repeated_keys_original`,
  `err_on_repeated_keys_mergedin`, `max_size_multiplier` (50 default,
  Billion-Laughs guard).
- **Events**: the parser's event sequence must match the YAML test suite event
  model, including the implicit-map retrofit events.

## Comparison modes against the reference

- **Strict** — integer events byte-identical, including the origin flag. This
  is the sharpest diagnostic while the parser comes up, because any mismatch
  localizes a scanner or filter bug exactly. Retained permanently as a
  diagnostic.
- **Normalized** — event sequence compared after normalizing origin/placement.
  This is the standing comparison mode; strict is retained as a diagnostic.

## Rust API boundaries

Behavioral parity does not mean C++ source or ABI compatibility. The following
are deliberate representation and API differences:

- The core operates on bytes and does not validate UTF-8 up front. Source and
  arena offsets are `u32`, so inputs larger than `u32::MAX` are rejected.
- `NodeId` and `Span` replace C++ references, pointers and `csubstr`. Scalars
  stay uninterpreted until the application asks for a typed conversion.
- Errors are Rust values. There are no C++ callbacks, exceptions or jump
  paths, and library code forbids unsafe code and undocumented panics.
- An owning `Tree` copies and retains the modified parse source. A `FixedTree`
  borrows caller-owned source and storage and performs no allocation.
- Cross-tree duplication, moves and merges deep-copy scalar bytes into the
  destination arena. Same-tree duplication reuses spans.
- Scalar-setting tree mutators (`set_key`, `set_val`, tag/anchor/ref setters,
  `to_val`/`to_keyval`) copy scalar bytes into the tree arena and return
  `Result<_, CapacityError>`. `change_type` returns `bool`; `to_map`/`to_seq`
  and style and flag setters return `()`. Unlike the old FFI bindings, a node
  never retains a view of caller memory.
- The pinned C++ configuration is the compatibility target. Alternative C++
  compile-time configurations, C++ container mapping keys in trees and
  UTF-16/UTF-32 input are not additional Rust features.
- Serde integration is separate from this crate and is not part of the
  compatibility claim.

## Conformance evidence

The standing evidence suite includes:

- 1952 deterministic YAML engine/synthetic cases and 80 JSON cases, with
  integer events, canonical trees and parser options;
- 353 vendored YAML test-suite cases rendered as 6656 LF/CRLF/tagged parts,
  using the reference implementation as arbiter where the port deviates from
  the suite;
- 1952 canonical tree dumps, live mutation/merge cases, typed scalar
  differentials and source locations;
- 1060 recorded default emissions and 12174 live YAML/JSON emission
  comparisons, plus four-level parse/emit round trips;
- focused resolver option/error cases and all 1952 corpus resolutions;
- fixed tree/event/resolver differentials, independent capacity sweeps and
  exact-capacity retries from pristine source;
- 11 fuzz harness smoke tests and a `thumbv7em-none-eabihf` link with no
  global allocator.

Performance correctness is also digest-checked: benchmark results are accepted
only when the Rust and C++ tree, source, arena and emitted bytes agree. See
`performance-gates.md` and `porting-guide.md`.
