# Standalone Direct3D coverage

This example audits the original ordered requests in a `records.aw2m` capture.
It uses the public native DXIL and SM4/5 compilers. It never consults a PSO
manifest, changes an entry's options to make it link, or credits a reference
conversion. Keep reports private when the capture is private.

## Run

The standalone and pipeline audits each default to one worker. Both accept
`--jobs` from 1 to 64. A worker can launch a separate Metal compiler process.
On a shared Mac, start with one or two workers and run one inventory at a time.
A smaller worker count still visits every request and checks the same hashes.

Set `manifest` to the directory containing `records.aw2m`, `dxil/` and `rs/`.
Set `sha` to an independently recorded SHA-256 of `records.aw2m`. Use a fresh
directory for `out` and absolute paths for the replay command.

```sh
export CARGO_BUILD_JOBS=2 PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_TARGET=macos-27.0
cargo build --locked -p dxil-metal --example standalone-coverage --target aarch64-apple-darwin
audit="$PWD/target/aarch64-apple-darwin/debug/examples/standalone-coverage"
mkdir -p "$out/home"

"$audit" --json --jobs 2 --expect-sha256 "$sha" "$manifest" >"$out/translation.json"

MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 "$audit" --json --jobs 2 \
  --expect-sha256 "$sha" --metallib "$out/cache" --load "$manifest" \
  >"$out/build.json" 2>"$out/build.log"

env -i HOME="$out/home" PATH='' PORT_SHADER_TARGET="$PORT_SHADER_TARGET" \
  PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
  METAL_IRCONVERTER_DYLIB=/absent AW2_DXILCONV=/absent PORT_SHADERD=/absent \
  "$audit" --json --expect-sha256 "$sha" --cache-only "$out/cache" \
  --against "$out/build.json" --load "$manifest" >"$out/lookup.json"
```

The translation pass needs no Metal tools. The build pass requires the offline
Metal toolchain and refuses a populated namespace. Omit `--load` for a
different destination platform. When enabled, it asks the local device to
open each distinct translated library and verifies the exported function's
name and Metal class. Inspect stderr for tool and Metal validation diagnostics.
If a player cache contains multiple native builds, select the build report's
exact `namespace` with `PORT_SHADER_FINGERPRINT`.

For stronger isolation, run the last command from an account or process that
cannot launch build tools, read converter libraries, use the network or modify
the cache. An empty search path alone does not enforce those restrictions.

Exit 0 requires a nonempty inventory with every row and phase check passing.
Exit 4 reports losses, including unknown, noncanonical, damaged or truncated
frames, missing inputs, and unsupported stages. Exit 1 means the invocation
itself failed, for example an incorrect pin or an incompatible build report.
Use `--json` for the full report on stdout. Progress and summaries go to stderr.

With `--metallib`, add `--msl-cache-mib 16` to reuse library bytes for
identical generated Metal source in this process. The optional budget is
1–1024 MiB across all workers. Translation-only and cache-only runs reject
the flag. The [kit guide](../../../../docs/SHADER_KIT.md#reuse-identical-metal-source-during-conversion)
explains what the budget covers.

## Read the report

* Each frame retains its index, offset, byte count and hash, even on failure.
  A recoverable frame length lets the audit continue past a bad checksum.
  An undecodable trailing range is a loss. The ordinary manifest reader still
  stops at its first bad record. Requests index a table of exact options.
* Input verification checks the capture's blob and canonical root hashes,
  DXBC checksum and historical request identity. The `recorded_revision` field
  explains old typed-buffer salts. Historical salts only validate provenance.
  `request_key` uses the current converter-independent key. `artifact.key`
  uses the actual native namespace and entry spelling rules. These three
  distinct counts can differ.
* Workers share a whole translation outcome only for identical verified inputs
  and options, including the expected stage. They retain every occurrence.
  With the optional library index, `summary.msl_reuse.build_attempts` counts
  Metal builds and `summary.msl_reuse.reuses` counts successful shares.
  `cache.compiles` still counts the distinct artifact build attempts.
  A fresh build cross-checks reflection and bindings against translation,
  decodes the exact persisted record, checks deployment and records SHA-256
  digests of MSL, library and complete cache record. A device check failure
  remains a loss even when the library was written.
* Playback reads every original occurrence through the cache-only pipeline
  with the memory cache disabled. It checks the exact record against the
  completed build report and requires disk hits with zero builds or writes.
  Add `--load` to also open the checked bytes on this device for every
  occurrence, including repeated keys. The command checks the named Metal
  function and its class. If the build also opened the library, both observed
  classes must agree. Without this flag the replay reports no device opens.
  It verifies the input and derives the key without retranslating. Read source
  notes from the corresponding build row. The build report and independent
  capture digest are trusted inputs to this comparison.
* `translation.source_notes` comes directly from the compiler.
  `summary.requests_by_note` counts each kind once per affected occurrence.
  A request can have several kinds. Some describe unspecified source values,
  others describe transport or synchronization. An empty list gives no
  general guarantee of defined source behavior.
* The report scope is `standalone_stage`. Both `translation` and `artifact`
  carry `required_ordered_link` when a fragment needs the ordered vertex ABI.
  `summary.requires_ordered_vertex` counts these occurrences once, including
  in a successful cache-only replay. A null field says nothing about other
  requirements for linking the stage.

A library can still need other stages, an attachment layout, resource
admission and device pipeline creation. A visible tessellation function is
one such example. The standalone total makes no assertion about linked
pipelines, draw results, gameplay, Vulkan coverage or other GPUs.

## Standalone stage contracts

* [Direct3D 11.3, sections 16.9.1 and 17.15](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  distinguish a declared color lane that receives no store from an absent
  output and from the output merger's write mask. For a standalone DXIL
  entry, `unwritten_color` identifies lanes that may lack a store on a
  surviving return. Such lanes receive a zero word only when no store executes.
  Every executed store retains its original position. Depth and coverage
  still require stores. Linked projections have separate checks and metadata.
  No attachment or write mask is inferred.
* Apple's [Metal Shader Converter](https://developer.apple.com/metal/shader-converter/)
  API documents `IRCompilerSetIntRTMask` in `metal_irconverter.h` as requesting
  a bitcast. For an explicitly marked float color the unprojected native DXIL
  entry transports all declared lanes as unsigned 32-bit words.
  `standalone_float_bits_to_uint` records the slot and mask. This establishes
  neither a DXGI format nor signed storage. Adapted standalone outputs have
  their own reflection tag. They cannot satisfy the renderer's linked output
  check.
* A legacy emulated vertex request with separate fetch and explicit
  [point, line or triangle topology](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_primitive_topology_type)
  can export the versioned geometry object function without a partner.
  It pulls vertices through the native input table and writes the register
  payload. The corresponding unnamed emulated geometry entry exports the
  native mesh function. Patch and unknown vertex topologies lack this contract.
  The renderer still verifies both stages and draw state when linking.
* For an unnamed, unprojected DXIL pixel request with a rasterizer-ordered
  view and a declared layer or viewport index, the compiler preserves the
  full signature, including unused declarations. The pixel sees the leading
  vertex's raw index even when the rasterizer selects a different destination
  ([Direct3D 11.3, sections 8.14, 24.4 and 24.5](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)).
  The `pf_standalone_ordered_fragment_v1` entry has a distinct reflection
  tag. `required_ordered_link` names `pf_ordered_vertex_v1` and identifies
  which flat indices and primitive ID offset the pixel needs.
  `ShaderPipeline::compile_graphics` checks this partner, the shared root
  and original packed inputs on builds and disk hits. Mesh and emulated
  groups reject the entry. Direct Metal callers must also supply the ordered
  [draw parameters at vertex buffer 5](../../src/native_dxil/geometry/ordered.metal),
  including live routing limits and the correct split mode. The stage does
  not infer these limits. The renderer requires its own linked projection.

## Focused controls

```sh
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
cargo test --locked -p dxil-metal --example standalone-coverage --target aarch64-apple-darwin -- --include-ignored --test-threads=1
cargo test --locked -p dxil-metal --lib --test native_dxbc --test native_dxil_graphics --target aarch64-apple-darwin -- standalone unnamed_emulated manifest::inventory native_dxil::graphics::tests wire::fragment::tests wire::bindings::tests::versioned_selections --include-ignored --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_geometry --target aarch64-apple-darwin -- --ignored --exact standalone_geometry_readback --test-threads=1
```

The authored fragment fixture checks both branch outcomes and raw integer
words across three attachments. The ordered fixture draws two overlapping
triangles together and separately, reopens the same stages in another process
and checks raw indices, primitive IDs and per-pixel ordered writes. It also
rejects an ordinary partner, a renamed ordinary partner, a missing index and
incorrect register packing. The geometry control independently compiles
the unnamed stages and checks their library bytes and reflection against the
stages used in an instanced draw.

The [comparison fixture](../../src/native_dxil/fixtures/self_compare.ll)
keeps two identical integer expressions until common subexpression
elimination. Assemble it with DXC's `IDxcAssembler::AssembleToContainer`
and validate with `IDxcValidator::Validate`. The test checks all ten
[integer predicates](https://releases.llvm.org/3.7.0/docs/LangRef.html#icmp-instruction)
after their operands become the same value. GPU readback also checks
distinct operands and [floating comparisons](https://releases.llvm.org/3.7.0/docs/LangRef.html#fcmp-instruction)
on NaNs across unoptimized, optimized and offline builds.

These tests require no private capture.
