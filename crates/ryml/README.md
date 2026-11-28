[![crates.io](https://img.shields.io/crates/v/ryml)](https://crates.io/crates/ryml)
[![api](https://img.shields.io/badge/api-rustdoc-558b2f)](https://docs.rs/ryml/)
[![license](https://img.shields.io/badge/license-MIT-blue)](https://spdx.org/licenses/MIT.html)

# ⚠️🛑🚨 VIBE-CODED SLOP WARNING 🚨🛑⚠️

This software is **almost entirely** produced by LLMs. As I have long said, AI agents are very curious tools: it's like having a highly talented assistant with ADD and substance abuse issues. So why do I use them? Well, they can accomplish quite a bit, even if poorly, and my condition of life no longer permits me quite so much time for involved programming projects as I once had. In particular, I have an excellent wife, seven children, several chickens (fewer every week, though), and an honestly-more-than-full-time job as a humanities teacher at a classical Christian school. I love this life and render thanks to God for it daily, but it does put limits on how much code I can crank out.

Thus, clankers to the rescue. They can do an awful lot in the time it would take for me to research and implement new projects on my own. I can't say the quality is great (not that the quality of my own work has always been stellar; just look at [BCML](https://github.com/NiceneNerd/BCML)), but I can say that I usually know enough about what's going on to make sure it's not a **complete** mess.

Do be suspicious of this work. Feel free to add human review. You don't have to trust the clankers. My only assurance is that, if I bothered posting a README, it probably means the output was good enough to satisfy my own daily use.

# ryml - Rapid YAML in Rust

Rapid YAML/ryml is a C++ library to parse and emit YAML, and do it fast. This crate is a native Rust reimplementation of rapidyaml 0.16.0. It contains no C++ code and no FFI bindings. Not all of the C++ API is covered yet, and some of it probably never will be, but the core functionality is all in place: parse, tree, emit, resolve.

This crate replaces the older `ryml` crate (0.3.x), which was a set of FFI bindings to the C++ library under GPL-3.0-or-later. This 0.4.0 release is a from-scratch safe-Rust port of rapidyaml 0.16.0, MIT licensed and containing no C++ code.

## Is it still rapid?

My main concern going into this project was whether using only safe Rust
and AI would hurt the famous rapidyaml performance. Fortunately, no such trouble
came to pass. For evidence, see these benchmarks made against C++ rapidyaml
0.16.0, using upstream's own Google Benchmark code and corpus (run on my Intel
Xeon E5-1620 v3, November 2026):

| Benchmark | Paired cases | rapidyaml (MB/s) | ryml (MB/s) | Relative speed |
|---|---:|---:|---:|---:|
| YAML parse | 208 | 311 | 399 | **1.2826×** |
| JSON parse | 16 | 666 | 873 | **1.3099×** |
| YAML emit | 26 | 1,016 | 1,540 | **1.5152×** |
| JSON emit | 26 | 527 | 946 | **1.7957×** |
| **All benchmarks** | **276** | **382** | **515** | **1.3465×** |

These figures are all averages across many cases. Relative speed is C++ time divided
by Rust time, so higher is better.

The broad runs did produce occasional timing outliers while I compiled other
projects; every one passed focused rechecking, with the final parse outliers
checked on a pinned CPU.

If you like AI boilerplate writing, see the [full results, raw JSON, and timing methodology](../../benches/results/google-benchmark.linux.E5-1620v3.2026-11-28/README.md).

## Example

A basic example of how to use this crate:

```rust
use ryml::parse::parse_tree;
use ryml::{emit_yaml_vec, EmitOptions};

let src = b"Hello: World
Names: [Caleb, Voronwe, 'Nicene Nerd']
Credo: !!apostolicus
  - in Deum, Patrem omnipotentem
  - et in Iesum Christum, Filium eius unicum
  - in Spiritum Sanctum
";

let tree = parse_tree(src)?;
let root = tree.root();

assert_eq!(tree.num_children(root), 3);

let hello = tree.find_child(root, b"Hello").ok_or("missing Hello")?;
assert_eq!(tree.val(hello), Some(&b"World"[..]));

let names = tree.find_child(root, b"Names").ok_or("missing Names")?;
for child in tree.children(names) {
    println!("{}", String::from_utf8_lossy(tree.val(child).unwrap()));
}

let credo = tree.find_child(root, b"Credo").ok_or("missing Credo")?;
assert_eq!(tree.val_tag(credo), Some(&b"!!apostolicus"[..]));

let output = emit_yaml_vec(&tree, root, EmitOptions::default())?;
assert!(!output.is_empty());
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Attribution and licence

rapidyaml is Copyright (c) 2018 Joao Paulo Magalhaes and is MIT licensed;
see the LICENSE file in the repository root, which retains the original
copyright and permission notice as required by the MIT licence. This port
is a derivative work of that codebase and carries the same notice.
