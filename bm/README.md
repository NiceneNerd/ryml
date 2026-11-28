# ⚠️🛑🚨 VIBE-CODED SLOP WARNING 🚨🛑⚠️

This software is **almost entirely** produced by LLMs. As I have long said, AI agents are very curious tools: it's like having a highly talented assistant with ADD and substance abuse issues. So why do I use them? Well, they can accomplish quite a bit, even if poorly, and my condition of life no longer permits me quite so much time for involved programming projects as I once had. In particular, I have an excellent wife, seven children, several chickens (fewer every week, though), and an honestly-more-than-full-time job as a humanities teacher at a classical Christian school. I love this life and render thanks to God for it daily, but it does put limits on how much code I can crank out.

Thus, clankers to the rescue. They can do an awful lot in the time it would take for me to research and implement new projects on my own. I can't say the quality is great (not that the quality of my own work has always been stellar; just look at [BCML](https://github.com/NiceneNerd/BCML)), but I can say that I usually know enough about what's going on to make sure it's not a **complete** mess.

Do be suspicious of this work. Feel free to add human review. You don't have to trust the clankers. My only assurance is that, if I bothered posting a README, it probably means the output was good enough to satisfy my own daily use.

# Native Rust in the rapidyaml benchmarks

This outer CMake project adds the native Rust implementation to rapidyaml's existing Google Benchmark executables. It leaves `ext/rapidyaml` unchanged and preserves its case manifests, command line interface, JSON results, and plotting targets.

The Rust entries are named `bm_ryml_rust_*`. Parse coverage includes YAML and JSON, immutable and in-place sources, fresh and reused trees, capacity reservation, and enabled or disabled scalar filtering. Emission covers YAML and JSON strings with normal and reserved buffers.

## Build

```sh
cmake -S bm -B build-bm -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build-bm --target ryml-bm-parse ryml-bm-emit -j2
```

Configuration downloads the same third-party benchmark dependencies as upstream. The first build therefore needs network access. The Rust bridge is built in release mode as a static library and linked into both benchmark executables.

## Run

Pass one corpus file after the Google Benchmark options. This example runs matching C++ and Rust YAML parse cases:

```sh
build-bm/rapidyaml/bm/ryml-bm-parse \
  '--benchmark_filter=^bm_ryml(_rust)?_yaml_' \
  --benchmark_min_time=0.2s \
  ext/rapidyaml/bm/cases/scalar_plain_singleline.yml
```

Run Rust JSON parse cases with:

```sh
build-bm/rapidyaml/bm/ryml-bm-parse \
  '--benchmark_filter=^bm_ryml_rust_json_' \
  --benchmark_min_time=0.2s \
  ext/rapidyaml/bm/cases/compile_commands.json
```

Run matching C++ and Rust emission cases with:

```sh
build-bm/rapidyaml/bm/ryml-bm-emit \
  '--benchmark_filter=^bm_ryml(_rust)?_(yaml|json)_str' \
  --benchmark_min_time=0.2s \
  ext/rapidyaml/bm/cases/scalar_plain_singleline.yml
```

Add `--benchmark_out_format=json --benchmark_out=RESULT.json` to save a result. The existing per-case CMake targets and plotting scripts also recognize the Rust names.

## Measurement notes

Run comparisons sequentially with other compilation and benchmark jobs stopped. Use several repetitions for final numbers. Google Benchmark warns when CPU scaling is enabled, so repeated medians are more useful than a single run.

The Rust bridge call is included in the measured time. Immutable Rust parses own a copy of the source, so their source copy is timed. In-place source restoration, reused tree clearing, explicit capacity reservation, and handler setup for reused and explicit no-filter parses happen outside the timed region, matching the upstream structure. Fresh capacity estimation remains timed. C++ additionally makes reserved pages resident before timing; Rust reserves capacity without an equivalent page-touching step.

Upstream downloads Google Benchmark from its main branch rather than a pinned commit. Record the downloaded commit with benchmark results. The smoke build for this integration used `48ece68f18fff770e873d398d58bd27afe15ea7e`.

The bridge under `ffi/` exists only for these benchmarks. The published `ryml` crate remains dependency-free safe Rust and does not expose or require this C ABI.
