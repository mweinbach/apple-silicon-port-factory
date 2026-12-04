# Offline shaders and Apple targets

## Compiling native MSL

Use the public `dxil_metal::spirv_metal` module for any emitter that produces
self-contained Metal source, including a Direct3D frontend. Discover once on
the build Mac and reuse the same object to compute keys and compile a batch.

```rust
use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};

fn build(msl: &str) -> Result<(u128, Vec<u8>), dxil_metal::Error> {
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0))?;
    eprintln!("{}", tools.identity());
    Ok((tools.key(msl), tools.compile(msl)?))
}
```

- `MetalTarget::macos(major, minor)`, `::ios` and `::ios_simulator` select
  different SDKs and deployment targets. All use MSL 4.0, `-O2`,
  `-fno-fast-math` and `-ffp-contract=off`. Set `target.msl` for another
  standard. Discovery checks the AIR triple and rejects a silently raised
  minimum. Apple still controls device code generation and denormal handling.
- `tools.identity() -> &str` records the SDK version and build, effective
  triple, driver and linker versions and Mach-O UUIDs, and flags.
  `tools.fingerprint() -> u128` hashes this identity without machine paths.
  `tools.key(msl) -> u128` also hashes the source. Use SDK headers only.
  Include your own importer version, original bytecode, binding ABI and
  specialization in a higher-level key. Store that key with the artifact.
- `compile_msl_to_metallib_for_target(msl, target)` is the one-shot equivalent.
  The older macOS helpers retain their language fallback and compiler math
  defaults. Explicit targets fail on unsupported settings.
- The tools return library bytes and errors directly. They never load MSC.
  iOS and cache-only callers must consume prebuilt artifacts. A cross-compile
  checks the destination encoded in the library. Device execution requires a
  separate test.

On a build Mac with the three SDKs, run

```sh
CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1 cargo test -p dxil-metal --lib \
  --target aarch64-apple-darwin -- spirv_metal --include-ignored --test-threads=1
```
