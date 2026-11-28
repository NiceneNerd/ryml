# Phase 6 embedded no-allocation link fixture

This standalone Cargo workspace links `ryml` with `default-features = false` for
`thumbv7em-none-eabihf`. The `#[used]` `LINK_PROBE` function pointer roots a
`link_probe` path that calls fixed YAML and JSON tree parsers, fixed YAML and JSON
integer-event recorders, fixed subtree duplication, and the fixed reference
resolver. All storage is on the stack or in static storage; the crate has no
global allocator and no dependencies other than the path dependency on `ryml`.

The fixture performs a link check, not an on-device runtime test. `link.x`
provides a minimal Flash/RAM layout and retains the probe pointer. The ELF entry
address is zero because the image is not executed; the panic handler spins.

## Target

Install the target once if it is not already present:

```sh
rustup target add thumbv7em-none-eabihf
```

No other tools or dependencies are required. Cargo uses the target's bundled
`rust-lld` linker.

## Build and link

From the repository root, run either of these equivalent commands:

```sh
cd fixtures/embedded-t3
CARGO_TARGET_DIR=target cargo build --target thumbv7em-none-eabihf
```

```sh
cd fixtures/embedded-t3
CARGO_TARGET_DIR=target cargo rustc --target thumbv7em-none-eabihf --release
```

The second command explicitly reruns rustc and the final link. The linked image
is `target/thumbv7em-none-eabihf/release/ryml-embedded-t3` (or the corresponding
`debug` path for `cargo build`). `.cargo/config.toml` supplies the default target,
linker-script argument, and numeric ELF entry address.
