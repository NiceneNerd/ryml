# Porting from C++ ryml

This crate reproduces rapidyaml 0.16.0 behavior with an idiomatic Rust API. It
does not reproduce C++ types, callbacks or ABI. Node ids and byte spans replace
node references and `csubstr`; operations that can run out of memory or caller
storage return errors instead of invoking error callbacks.

## Common operations

| C++ ryml | Rust |
|---|---|
| `parse_in_arena()` | `parse::parse_tree()` or `parse::parse_tree_with()` |
| `parse_json_in_arena()` | `parse::parse_json_tree()` or `parse::parse_json_tree_with()` |
| `parse_in_place()` with a tree handler | `parse::parse_fixed_tree()` and caller-owned storage |
| `parse_in_place()` with another event sink | `parse::parse_in_place()` and an `EventSink` implementation |
| Reuse a `Tree` after `clear()` / `clear_arena()` | `parse::parse_reusing()`; the tree is consumed and returned |
| `Tree::rootref()` / `NodeRef` | `Tree::root()` and `NodeId` |
| `tree["key"]` | `tree.find_child(parent, b"key")`, which returns the first matching child |
| `tree.val(id)` | `tree.val(id)` for an owning tree; `FixedTree::resolve()` for a fixed tree |
| `tree << value` / `tree >> value` | `write_scalar()` / `parse_scalar()`, or typed node accessors |
| `emit_yaml()` | `emit_yaml_vec()`, `emit_yaml()`, `append_yaml()` or `emit_yaml_to()` |
| `emit_json()` | `emit_json_vec()`, `emit_json()`, `append_json()` or `emit_json_to()` |
| `tree.resolve_refs()` | `Tree::resolve_refs()` or a reusable `ReferenceResolver` |
| `EventHandlerInts` | `IntsHandler` / `EventDump`, or `FixedIntsHandler` |

JSON has corresponding fixed entry points. `ParserOptions`, `EmitOptions` and
`ResolveOptions` preserve the C++ defaults.

## Owning tree

```rust
use ryml::parse::parse_tree;
use ryml::{emit_yaml_vec, EmitOptions};

let mut tree = parse_tree(b"base: &b {answer: 42}\ncopy: *b\n")?;
tree.resolve_refs(Default::default())?;

let root = tree.root();
let base = tree.find_child(root, b"base").ok_or("missing base")?;
let answer = tree.find_child(base, b"answer").ok_or("missing answer")?;
assert_eq!(tree.read_val::<u32>(answer)?, 42);

let yaml = emit_yaml_vec(&tree, root, EmitOptions::default())?;
assert!(!yaml.is_empty());
# Ok::<(), Box<dyn std::error::Error>>(())
```

An owning parse copies the source, modifies that copy in place and stores it in
the tree. Filtered or expanded scalars may instead live in the tree arena.
`Tree::key()`, `Tree::val()` and the other scalar accessors resolve these spans
to byte slices. The core is byte-oriented: it does not perform upfront UTF-8
validation or implicit YAML schema conversion.

Tree reuse transfers ownership so allocations cannot accidentally be retained
after a failed parse:

```rust
use ryml::parse::{parse_tree, parse_reusing};

let tree = parse_tree(b"first: 1\n")?;
let tree = parse_reusing(tree, b"second: 2\n")?;
assert!(tree.find_child(tree.root(), b"first").is_none());
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Building and mutating trees

The tree is not read-only: the C++ content mutators are available on both
`Tree` and `FixedTree`. Scalar-setting operations copy the bytes into the tree
arena and are fallible, so a node never borrows the setter's input:

| C++ ryml | Rust |
|---|---|
| `tree.to_map(id)` / `to_seq(id)` | `tree.to_map(id)` / `tree.to_seq(id)` |
| `tree.to_val(id, v)` / `to_keyval(id, k, v)` | `tree.to_val(id, bytes)?` / `tree.to_keyval(id, k, v)?` |
| `tree.set_key(id, k)` / `set_val(id, v)` | `tree.set_key(id, bytes)?` / `tree.set_val(id, bytes)?` |
| `tree.set_key(id, k, more_flags)` | `tree.set_key(id, bytes)?` then `tree.set_type_flags(id, flags)` |
| `tree.set_key_tag` / `set_val_tag` / `set_key_anchor` / `set_val_anchor` | same names, arena-copied and fallible |
| `tree.set_key_ref(id, r)` / `set_val_ref(id, r)` | `tree.set_key_ref(id, bytes)?` on `Tree`; `FixedTree::set_key_ref(id, bytes, source)?` takes the caller's source |
| `tree.rem_key_anchor()` / `rem_val_anchor()` / `rem_key_ref()` / `rem_val_ref()` | `tree.rem_key_anchor(id)` etc. |
| `tree.change_type(id, SEQ \| FLOW_SL)` | `tree.change_type(id, NodeType::SEQ \| NodeType::FLOW_SL)`, returns `bool` |
| `tree._add_flags(id, VAL_DQUO)` / `_rem_flags(id, ...)` | `tree.set_type_flags(id, NodeType::VAL_DQUO)` / `tree.rem_type_flags(id, ...)` |
| `node.set_container_style(BLOCK)` etc. | `tree.set_container_style(id, NodeType::BLOCK)` (also key/val style) |
| `tree.size()` / arena used bytes | `tree.len()` / `tree.is_empty()` / `tree.arena_len()` |

```rust
use ryml::{NodeType, Tree};

let mut tree = Tree::new()?;
tree.to_map(tree.root());
let a = tree.append_child(tree.root())?;
tree.set_key(a, b"a")?;
tree.set_val(a, b"1")?;

let b = tree.append_child(tree.root())?;
tree.set_key(b, b"b")?;
tree.change_type(b, NodeType::SEQ | NodeType::FLOW_SL);
let x = tree.append_child(b)?;
tree.set_val(x, b"x")?;
tree.set_val_tag(x, b"!str")?;
tree.set_type_flags(x, NodeType::VAL_DQUO);
# Ok::<(), Box<dyn std::error::Error>>(())
```

`change_type` clears the map/seq/val bit and all style bits, removes the
children, and returns `false` without touching the node when the kind is
unchanged — exactly like C++ `Tree::change_type`. `set_val_ref` keeps the
existing scalar when it already ends with the anchor name (C++
`set_ref_maybe_replacing_scalar`). On a fixed tree, arena exhaustion surfaces
as `CapacityError` with the exact required byte count.

## Fixed-capacity tree

With default features disabled, all storage is supplied by the caller. Source
bytes are modified in place and must remain available for scalar resolution and
emission.

```rust
use ryml::parse::{parse_fixed_tree, FixedParserScratch, State, TagCacheEntry};
use ryml::{emit_fixed_yaml, EmitOptions, FixedTree, Node};

let mut nodes = [Node::default(); 32];
let mut arena = [0; 256];
let mut states = [State::default(); 32];
let mut tags = [TagCacheEntry::default(); 8];
let mut source = *b"foo: 42\n";
let mut output = [0; 64];

let tree = FixedTree::new(&mut nodes, &mut arena)?;
let mut scratch = FixedParserScratch::new(&mut states, &mut tags);
let tree = parse_fixed_tree(tree, &mut source, &mut scratch)?;
let foo = tree.node(tree.root()).first_child().ok_or("missing foo")?;
assert_eq!(tree.read_val::<u32>(foo, &source)?, 42);

let emitted = emit_fixed_yaml(
    &tree,
    &source,
    tree.root(),
    EmitOptions::default(),
    &mut output,
)?;
assert!(emitted.is_complete());
# Ok::<(), Box<dyn std::error::Error>>(())
```

A fixed parse consumes the input `FixedTree` on success or error and returns it
only on success. Parser state and tag-cache exhaustion are immediate errors.
Node, arena, resolver-scratch and output exhaustion report the required resource
where the C++ representation
can determine it.

Fixed integer-event parsing is deliberately different: event and arena overflow
is deferred so one pass can report `required_size_events()` and
`required_size_arena()`. Check `fits_buffers()`, restore pristine source bytes,
and retry at exact capacity. Only the recorded prefixes in `evts()` and
`arena()` are physically present when the buffers are undersized.

`FixedResolverBuffers` likewise makes every resolver allocation explicit. The
nine buffers are independent; sizing one does not relax the requirements of the
others. `FixedTreeScratch` provides explicit traversal frames for duplication.

## Emission and errors

`emit_yaml()` and `emit_json()` always report the total required byte count. An
empty destination is therefore a sizing pass; an undersized nonempty
destination yields no partial output slice. Vector entry points perform sizing
and writing passes, while `emit_yaml_to()` and `emit_json_to()` accept a
`Writer`. `FmtWriter` adapts `core::fmt::Write`; `IoWriter` adapts
`std::io::Write` under `std`.

Rust APIs return `ParseError`, `ReadError`, `ResolveError`, `EmitError`,
`FilterError` or `CapacityError` as appropriate. There are no C++ jump
callbacks, undocumented panics or hidden allocations in fixed paths.

## Intentional representation differences

- Node identity is a `u32` `NodeId`; scalar location is a 12-byte `Span` into
  source or arena storage. Rust does not expose C++ pointers or references.
- Owning-tree reuse consumes the old tree and returns it on success.
- Same-tree duplication reuses scalar spans. Cross-tree duplication, moves and
  merges deep-copy scalar bytes into the destination arena because an owning
  Rust tree cannot retain foreign `csubstr` views.
- `Scalar` distinguishes a missing view from a present empty view. Both owning
  and fixed paths preserve that distinction.
- Duplicate mapping keys remain allowed; `find_child()` returns the first one.
  Resolver repeated-key behavior is controlled by `ResolveOptions`.

See `compatibility-contract.md` for behavioral scope and
`performance-gates.md` for the benchmark contract.
