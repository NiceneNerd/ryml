# Compatibility contract (behaviour matrix)

This is the behaviour matrix the port is held to (plan §4). The arbiter of
correctness is the C++ rapidyaml 0.16.0 at the pinned oracle commit
`9eb7ceb2af8211207ec9e93343e087586946f36f` (the `ext/rapidyaml` submodule),
exercised through `tools/oracle-cpp`.

The port is behaviourally equivalent to ryml 0.16.0, **including its deliberate
deviations** from the YAML specification (`doc/sphinx_yaml_standard.rst` in the
submodule):

| Deviation | Behaviour to reproduce |
|---|---|
| Container mapping keys | Rejected by the tree representation. The parser and integer events still support them. The tree handler must produce a clear error, not silently mis-parse. |
| Tab tokens | Tabs after `:` and `-` are not accepted tokens, unless the equivalent of `RYML_WITH_TAB_TOKENS` is enabled. ryml measured up to ~10 % parse-time cost for tab checking, which is why it is off by default. |
| `%YAML` directive | Accepted and ignored. |
| `%TAG` directive | Supported, with a default maximum of 4 directives per tree (`RYML_MAX_TAG_DIRECTIVES`). |
| UTF-16 / UTF-32 | Not supported. UTF-8 only. |
| BOM | Correctly handled at the start of a stream or document; ignored inside scalars (not re-quoted on emit). |
| Duplicate mapping keys | Allowed. Uniqueness is the application's concern, enforced by post-parse walk if desired. |

## Additional parity requirements

- **Parser options** (`src/c4/yml/parse_options.hpp` in the submodule):
  `detect_flow_ml`, `flow_ml_style` (`FLOW_ML1` default), `resolve_tags`,
  `resolve_tags_all`, `scalar_filtering`, `locations`, `estimate_capacity`,
  `estimate_capacity_min_size` (131 072 default).
- **Emit options** (`src/c4/yml/emit_options.hpp`): `indent_flow_ml`,
  `force_flow_spc`, `max_cols` (80 default), `emit_nonroot_key`,
  `emit_nonroot_dash`, `json_err_on_stream`, `json_err_on_tag`,
  `json_err_on_anchor`, `max_depth` (64 default).
- **Resolve options** (`src/c4/yml/resolve_options.hpp`): `clear_anchors`,
  `whole_scope`, `ignore_missing_anchors`, `accept_multiple_anchors`,
  `pick_last`, `priority_original`, `priority_mergedin`, `keep_repeated_keys`,
  `merge_always`, `err_on_repeated_keys_original`,
  `err_on_repeated_keys_mergedin`, `max_size_multiplier` (50 default,
  Billion-Laughs guard).
- **Events**: the parser's event sequence must match the YAML test suite event
  model (`src/c4/yml/parse_engine.hpp`), including the implicit-map retrofit
  events (`actually_val_is_first_key_of_new_map_*`).

## Comparison modes against the oracle

- **Strict** — integer events byte-identical, including the `AREN` origin flag.
  This is the **Phase 2 conformance gate**: the sharpest diagnostic while the
  parser comes up, because any mismatch localizes a scanner or filter bug
  exactly. It is explicitly *not* the standing gate; as a permanent gate it
  would couple the port to C++ scalar-placement quirks and rule out legitimate
  optimizations such as growing the owned source.
- **Normalized** — event sequence compared after normalizing origin/placement.
  This is the **standing gate from Phase 4 onward**; strict is retained
  permanently as a diagnostic.
