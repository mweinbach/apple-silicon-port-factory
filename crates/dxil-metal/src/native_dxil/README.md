# Native DXIL compute translation

Pass the original DXBC container and the matching global root signature to
`dxil_metal::native_dxil`. The translator reads the DXIL program directly in
Rust. It produces MSL and a binding contract without loading a converter,
creating a device, opening a cache, or selecting a runtime policy.

```rust
use dxil_metal::{native_dxil, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc};

fn translate(bytes: &[u8], desc: RootSignatureDesc)
    -> Result<native_dxil::Translation, native_dxil::Error>
{
    let root = RootSignature::new_deferred(desc);
    let options = CompileOptions::default();
    let req = CompileRequest::new(bytes, Some(&root), &options);
    native_dxil::translate(&req)
}
```

The single compute entry and stage can both be implicit. An explicit entry
or stage must agree. `Translation.source_entry` identifies the original.
Compile `msl` as Metal 4 with safe math and precise floating-point functions.
Look up exactly `reflection.function_name` (default `port_compute`). The MSL
uses `host_name` and disables implicit contraction. Dispatch with the original
`StageInfo::Compute.threadgroup_size` after checking the device and pipeline
limits. Reflection lists root locations, has empty `json`, and needs no
converter function constants. `access` describes possible resource use.

Only `Error::Unsupported` returns true from `is_unsupported()`. Callers may
choose a compatible reference for that case. Propagate `Invalid`, failed
postconditions, Metal errors and runtime contract violations. A caller must
resolve an incompatible binding before encoding. Translation checks the
invariants needed by this subset. It does not authenticate the input, verify
container signatures, or implement the full DXC validator.

## Import and optimization

- `stream` reads bounded LLVM records and abbreviations. `decode` resolves
  types, symbols, constants, relative value IDs and function bodies.
  `metadata` cross-checks the profile, entry point, resources, group size
  and available PSV records. See the [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst).
- `ir` retains typed SSA values, source instruction positions and explicit
  terminators. `cfg` checks dominance, branch targets and incoming phi edges.
  `verify` also checks signatures, access masks, handle annotations and
  optional operands. Both ordinary handles and SM 6.6 binding handles resolve
  symbolically. An unsupported instruction is checked even if later passes
  could remove it.
- `emit::body` accepts a stage-specific return statement. It emits parallel
  edge copies, diamonds, switches and natural loops. Crossing regions can
  use guarded blocks. For group rendezvous and fragment gradients the
  [convergence checks](../../../../docs/design/NATIVE_DXIL_CONVERGENCE.md)
  require matching source iterations and preserve the original sites.
  A missing phi input is omitted only after proving it cannot be observed
  on that edge.
- Compute operations include thread and group IDs, scalar Boolean, 32-bit
  integer and float operations, comparisons, casts, bit operations, dot
  products, selected math intrinsics and legacy packed half conversions.
  Explicit denormal modes, unsupported precision/feature flags, live
  undefined operands and unimplemented intrinsics decline. The packed
  conversion uses bit operations for round-toward-zero and signed subnormals.
  See [Direct3D 11.3 §3.2.2 and 22.4](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).

`translate_unoptimized(req)` uses the same importer, verifier, ABI and
emitter as `translate(req)`. `translate_with_passes(req, passes)` accepts an
individual selection starting from `Passes::NONE` or `Passes::default()`.
`inspect(req, passes)` also returns the input and output SSA dumps. Their
debug spelling can change. The ordered `translation.optimizations` records
identify the pass, original block, instruction or exit, value and reason.

The optional passes simplify exact integer and bit operations, prune constant
edges and unreachable blocks, merge identical local expressions and remove
dead pure values. Each changed IR pass reruns verification and rebuilds the
access plan. Four rounds bound the work. The final lowering can narrow
read-only buffer loads to observed words. Legacy address-only loads always
respect observed lanes because no descriptor limit protects extra reads.
The DXIL disable-optimization flag suppresses all optional changes. A small
allowlist keeps new memory, stage and subgroup operations ordered and live.

## Binding and submission contract

Use the existing `RootSignatureLayout` and `runtime::DescriptorTableEntry`.
Buffer 2 holds the root image. Offsets in
`Binding` are bytes in that image. Tables point to arrays of 24-byte slots.
Their indices include explicit offsets and APPEND ranges. Static sampler
indices follow declaration order, including reversed register order. Preserve
padding, register spaces and visibility. Root descriptors are GPU addresses.
Inline constants occupy exactly the stated number of words. A referenced row
must fit and have a known index.

Before submitting, establish all of the following for the actual bindings.
If any required property is unknown, decline that variant. Enforce the same
checks for a previously compiled library.

1. Resolve each potentially accessed slot, including static samplers. Call
   `ResourceAccess::check_descriptor` on the final, stable bytes of every
   table slot. Keep tables, views, root arguments and backing allocations
   alive, ordered and resident through completion. Check aliasing separately.
   The access flags cannot justify weaker barriers or prove disjoint views.
2. Match raw, structured and constant buffer view kinds and exact strides.
   Table sizes must be faithfully represented by the low 32 metadata bits.
   Prove the true backing extent independently of the encoded size. A null
   buffer reads zero and drops stores. Word accesses outside a table view
   do the same. Supply aligned, valid addresses and in-range accesses for
   root descriptors, which carry no allocation size. An unsized root buffer
   cannot answer a dimensions query.
3. Match the actual texture dimension, array or cube shape, mip/slice range,
   component mapping, numeric class, format conversion and Metal usage.
   Require compatible filtering and write rounding. For example, keep
   unverified reduced-precision stores out of promotion. Ordinary color
   operations include load, store, dimensions, explicit level and gather
   where defined for the dimension. A null texture reads zero and drops
   writes. A bound out-of-range load retains missing component defaults.
   See the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
   Nonzero resource minimum LOD, partial volume views, multisampling and
   residency feedback are outside this contract.
4. Check the actual sampler, including addressing, representable border,
   min/mag/mip filters, clamps and reduction mode. The slot contains an
   opaque state ID and a separate finite mip bias. Apply the bias exactly
   once. Null samplers decline. The following two extra booleans must survive
   serialization and any merging of possible accesses.

| Access fact | Required evidence |
|---|---|
| `comparison` on an SRV | For every non-null slot require an identity-mapped, shader-readable Metal `Depth32Float` view with the correct D3D depth aspect, 2D or 2D array shape, slices and levels. Reject ordinary `R32Float` color views. |
| `comparison` on a sampler | Require D3D comparison filtering and the matching Metal comparison predicate, addressing, clamps and filter state. Ordinary sampling needs a non-comparison sampler. Reconstruct the state from trusted creation facts. The opaque ID alone is insufficient. |
| `zero_bias` on a sampler | Require positive or negative zero in the final slot and no independent bias in the Metal state. `check_descriptor` rejects a nonzero encoded bias. The compiler also checks known static bias. |

`SampleCmpLevelZero` marks **both** the sampler and the depth SRV. It starts
at level zero, applies the separate bias, and filters comparison results.
Dimensions, red-only loads, `SampleLevel` and `SampleGrad` can use that same
depth SRV. Ordinary sampling still uses a separate non-comparison sampler.
Other depth fetch components decline. Metadata sampler kind 1 and bit 15 of a
sampler annotation must agree. On direct heap paths this bit must be decoded
for samplers independently of UAV counter semantics, or the case must decline.

`SampleGrad` uses explicit per-invocation 2D gradients. It marks its ordinary
sampler `zero_bias` because this Metal operation cannot also consume the
separate bias. A per-sample clamp declines because the available interval can
be empty. Both operations currently require 2D or 2D array float declarations.
Keep conflicting requirements on overlapping ranges distinct and reject
incompatible uses. Never infer a depth view or comparison state from the
numeric component code alone.

## Checking a change

Run from the repository root. The CPU tests use checked-in DXIL produced
from project-authored HLSL. Each source under `fixtures` starts with its DXC
rebuild command, run in that directory. The sampler control also uses the
existing crate fixture. Only explicitly named reference tests need Apple
Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 PORT_SHADER_CACHE=off PORT_PSO_CACHE=off
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
host=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$host" native_dxil -- --test-threads=1
cargo test -p dxil-metal --doc --target "$host" native_dxil
cargo check -p dxil-metal --lib --no-default-features --target "$host"
cargo check -p dxil-metal --lib --target aarch64-apple-ios

gpu() {
    cargo test -p dxil-metal --lib --target "$host" "native_dxil::tests::gpu::$1" \
        -- --exact --ignored --test-threads=1 --nocapture
}
missing="$CARGO_TARGET_DIR/no-such-converter.dylib"
METAL_IRCONVERTER_DYLIB="$missing" gpu dispatch_native
gpu dispatch_against_reference
```

The ignored tests fail if the explicitly requested hardware or inputs are
absent. Run the following for each read-only portable recipe directory.
The manifest tests verify blob integrity, deduplicate full compute keys,
use original shader and root blobs, compare repeated translations and
baseline reflection, and print separate declines, errors and optional edits.
`compile_manifest` also creates a Metal 4 pipeline per accepted optimized
shader and checks its thread limit. It never dispatches arbitrary recipes.

```sh
export PORT_NATIVE_DXIL_MANIFEST="$capture_root/pso/pso_manifest"
METAL_IRCONVERTER_DYLIB="$missing" cargo test -p dxil-metal --lib --target "$host" \
    native_dxil::tests::corpus::translate_manifest -- --ignored --test-threads=1 --nocapture
METAL_IRCONVERTER_DYLIB="$missing" gpu compile_manifest
```

Only set `PORT_NATIVE_DXIL_COPY` after independently verifying the selected
original kernel copies one float color texel per XY invocation with the
bindings checked by the test. A matching signature alone cannot establish
its behavior. Supply the hexadecimal original shader blob key from the same
manifest. The test binds synthetic inputs to that recipe's actual root.

```sh
export PORT_NATIVE_DXIL_COPY="$trusted_copy_shader_key"
METAL_IRCONVERTER_DYLIB="$missing" gpu copy_from_manifest
gpu compare_copy_from_manifest
```
