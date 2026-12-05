# Native DXIL rasterizer-ordered views on Metal 4

The opt-in native VS/PS path supports a bounded set of D3D rasterizer-ordered
views (ROVs). Compiler selection, promotion and the default converter policy
are unchanged. A successful library compile or pipeline link cannot qualify
the live views. The renderer also checks the execution device and each draw.
Use `PORT_SHADER_COMPILER=native` for strict native selection. On replay,
`PORT_SHADER_BACKEND=cache-only` requires the matching portable shader
namespace. The tests additionally require hits in the device archive.

## What must be ordered

[Direct3D ROVs](https://microsoft.github.io/DirectX-Specs/d3d/RasterOrderViews.html)
order accesses to marked UAVs by submitted geometry within a draw. For
pixel-frequency shading the invocations must share a rasterized pixel. For
sample-frequency shading they must also share a sample. An earlier write must
be visible to a later read, and a later write cannot affect an earlier read.
The overlap test uses the fragment location even when the shader computes a
different memory address. Shaders still need to avoid races between different
pixels and follow the ordinary synchronization rules between commands.

The [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
§5.2.1.2 gives the ordering rule for device buffers and textures. All marked
members use the **same** `[[raster_order_group(0)]]`. Ordinary resource
members have no such attribute. One group suffices for all the resources,
including dependencies across them in one layer. A read/write texture store keeps the
existing Metal texture fence for visibility within the invoking thread.

Ordering is independent of [early depth and stencil tests](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-attributes-earlydepthstencil).
Only the DXIL early flag requests `[[early_fragment_tests]]`. With late
testing a failing fragment can still update UAVs. With early testing a failure
suppresses those effects and a passing depth write can survive a later
discard. The emitter preserves the position of each discard relative to
stores. Attachment projection cannot remove an effectful fragment.

A related correctness requirement surfaced in the recorded draw. Metal
fragment position supplies interpolated `1/w` (MSL §5.2.3.4).
[D3D pixel shader inputs](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#PixelShaderInputs)
require its reciprocal. The native DXIL pixel input load now takes that
reciprocal after interpolation, including outside ROV shaders. A varying-w
triangle checks this independently of the recorded pair.

## Layer and viewport selection

The [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
defines the leading vertex, array index rules and primitive order.
[Direct3D 12](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_d3d12_options)
also supports these indices from a VS feeding the rasterizer. A triangle
uses its leading vertex's indices. An index outside the target view selects
its first slice. A viewport index of 16 or more selects viewport zero.
[An unbound viewport](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-rssetviewports)
below 16 disables rasterization. The PS can still read the original
indices. [Metal layered rendering](https://developer.apple.com/documentation/metal/rendering-to-multiple-texture-slices-in-a-draw-command)
requires a consistent physical slice across a primitive. More importantly,
[Apple limits raster order group overlap to the same layer](https://developer.apple.com/videos/play/tech-talks/605/).
Two triangles in different slices can still update the very same D3D ROV.

For an ordered PS paired with a VS emitting either index, use the
[paired stages](../../crates/dxil-metal/src/native_dxil/geometry/ordered.rs)
and the [draw encoder](../../crates/d3d12-metal/src/metal/cmdlist/draw/ordered.rs).
The compiler forwards raw indices as flat varyings. Live attachment views
and viewport count determine the physical indices. The draw path has three cases.

* With one effective slice and no viewport output, every physical slice is
  zero. Keep native indexing, instancing, indirect arguments and eligible
  counted ICBs. Metal's [flat interpolation](https://developer.apple.com/library/archive/documentation/Miscellaneous/Conceptual/MetalProgrammingGuide/Render-Ctx/Render-Ctx.html)
  supplies the leading value. An indexed strip whose restart rules differ
  from Metal can require explicit triangles even here.
* Direct draws that need the leading vertex on every lane use GPU vertex
  pulling. The compiler checks that evaluating the vertex again is legal.
  The wrapper restores the original vertex and instance IDs and input
  addresses. An odd strip triangle exchanges its last two vertices to
  preserve winding and the leading vertex. A disabled viewport clips the
  entire triangle before depth, stencil or PS side effects. If all fragments
  still share one physical layer, one instanced draw and the hardware group
  order the accesses, including overlaps between viewports.
* When the VS selects a slice and the view spans multiple slices, assume
  different layers can alias the ordered address. Submit one triangle per
  instance in D3D order. Carry the original primitive number into the PS.
  Store and reload the attachments, including read-only depth and stencil.
  A layered pass can start under a different pipeline. Preserve those
  planes when opening the pass because
  [a discard store action permits arbitrary contents](https://developer.apple.com/documentation/metal/mtlstoreaction/dontcare).
  The existing read-only store optimization still applies to single-layer
  passes.
  A [Metal 4 consumer barrier](https://developer.apple.com/documentation/metal/synchronizing-passes-with-consumer-barriers)
  waits for prior fragment work and makes device writes visible to the
  following fragment stage. An in-pass barrier with that source stage fails
  Metal validation. This fallback costs a render pass per primitive. It
  needs no CPU read of indices, predicates, vertex data or shader results.

Expanded draws support lists and strips, direct and indexed, including
instancing and GPU predication. Expanded indexed strips with active restart
and indirect commands that require expansion decline before execution.
GPU arguments can determine the primitive count after encoding. There is no
assumed bound on that count or promise that different slices use disjoint
addresses. Native restrictions on per-command input views and attachment
compatibility still apply.

## Compiler, cache and submission contract

* `pipeline::portable_graphics_options` reconstructs both stage requests.
  `CompileOptions::native_ordered_routing` adds the optional `OR01` wire
  prefix before any PS projection and distinguishes portable and native keys.
  Reference compilation removes both linked extensions. The renderer checks
  both versioned entry names on sealed hits. Vertex slot 5 carries a 32-byte
  assembly header and the shared 1,008-byte vertex fetch layout. Attachment
  ranges, IA buffers and predicates still pass normal submission checks.
* `dxil_metal::native_dxil::requires_raster_order(&Container)` identifies
  the original requirement for preflight and sealed hits. DXC can omit both
  the SFI0 feature and the entry flag for [direct heap handles](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html).
  In that case the query inspects typed resource property constants, including
  function-local constants. With SFI0 stripped it also checks declarations.
  This is a classification query. Import still checks the full body, stage,
  declaration, flags and handle annotations for consistency.
* `native_dxil::ResourceAccess::raster_ordered` is per selection. The
  artifact JSON exposes the same boolean. DXIL binding **tag 7** uses the
  tag 6 row width (54 bytes) and optional inline root index proof. Bit 2
  of the UAV requirements byte means ordered. Only contracts containing an
  ordered row emit tag 7. Existing encodings stay readable with ordering off.
  Older readers reject tag 7. Sealed replay checks whether original and
  cached stages agree on the presence of ordering before archive lookup.
  Individual rows are covered by the normal artifact checksum. Rebuild
  native artifacts with the new compiler fingerprint, including shaders
  that read position W.
* In [the layout builder](../../crates/dxil-metal/src/native_dxil/raster_order/layout.rs),
  the ordered device pointer or texture is a member reachable through the
  actual fragment argument type. Annotating only a type reached by casting
  a raw pointer lost the group in a local AIR experiment. Mixing typed and
  raw walks of one resource tree also failed to link on real sampler users.
  Every sibling in that argument now follows its concrete layout. Only the
  ordered members carry the group. Static offsets and descriptor sizes are
  checked in the emitted MSL. Overlapping compatible selections share an
  array, so a constant store and a lane-varying read can reach the same field.
  Ordinary `Buffer<T>` siblings use their checked texture-buffer layout for
  loads and dimensions and count against the texture budget.
* The original root offsets, table pointers, direct heap indices and 24-byte
  entries stay live. There is no second heap or copied binding snapshot.
  `ResourceAccess::uses_ordered_argument(&stage_access)` tells callers when
  to retain the full typed allocation extent. Inline root specialization can
  narrow the **contents** to check, never that extent. An indirect root patch
  invalidating the proof requires checking the conservative interval.
  Unbounded typed fields and incompatible overlaps decline.
* The D3D renderer checks final descriptors at submission, including edits
  after close, and pins the backing resources. It rejects overlapping ordered
  accesses through distinct arguments and conflicting ordinary aliases.
  Repeated use of the same resolved member is allowed. See MSL §5.2 on
  overlapping device arguments. Valid D3D attachment
  bindings and in-bounds root addresses remain application responsibilities.
  Standalone emitters must provide equivalent checks. The byte-only
  `check_descriptor` cannot prove a live view, allocation extent, device
  capability or alias relationship.
* Native stages carry the usual UAV effects into hazard tracking. The
  renderer's historical `ps_uses_rov` controls the converter-specific
  `uniform_frag` binding. It stays false for these native shaders. No native
  draw consumes that extra slot.

## Admission limits

* The renderer requires [raster order group support](https://developer.apple.com/documentation/metal/mtldevice/arerasterordergroupssupported),
  Tier 2 argument buffers and known Apple6-or-later indirect resource limits
  on the **execution** device, including cache hits. The
  [Metal feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
  allow eight groups per fragment function. We use one. Typed spans fit the
  million-slot D3D resource heap bound. The stage budget counts nested
  arguments, with at most a million textures and 128, 996 or 500,000 samplers
  for Apple6, Apple7–8 or Apple9+ respectively. Summing overlapping spans can
  conservatively reject a fit.
* Only single-sample, filled triangle VS/PS draws with ordinary pixel coverage
  qualify. Partial sample masks, alpha-to-coverage, explicit coverage,
  sample-frequency shading and conservative depth
  are outside this proof. Ordinary late `SV_Depth` is supported. Fill and
  other encoder-only restrictions are enforced at live creation because the
  portable key omits that state. Geometry, tessellation and mesh routes decline
  ordered fragments until equivalent primitive order is established.
  `preflight_native_graphics` remains a device-independent check of the
  original signatures and portable state. A live admission failure returns
  an error before submission. It cannot switch producers under a recorded key.
* Ordered resources can be raw or structured word buffers (including root
  descriptors) or typed 2D UAV textures. Ordered textures always use
  `access::read_write`, even for separate load-only and store-only handles.
  The standard checked formats here are R32 float, uint or sint and RGBA32
  float or uint, subject to the normal device tier, usage and format checks.
  Other texture dimensions, typed buffer ROVs and fragments mixing order
  with atomics, counters or global coherence decline. This change adds no
  native ordering to legacy DXBC or other shader frontends.
* Apple's [published Tier 2 read/write list](https://developer.apple.com/documentation/metal/mtlreadwritetexturetier/tier2)
  does not promise the two-channel formats needed by the capture. Direct
  measurements qualify **only** RG32Float, RG32Uint and RG16Float on arm64
  macOS, Apple M3 Ultra, Version 27.3 (Build 26C5047e), Tier 2, through a
  table, as whole single-level 2D allocations of the identical format with
  read and write usage. Other drivers and partial or reinterpreted views get
  an explicit submission error. The general format support bits are unchanged.

## Indirect helpers and device prewarm

The [utility library](../../crates/d3d12-metal/src/metal/indirect/utility.rs)
shares the normal bundled Metal file. New exports include eight compute and
four vertex functions for ordinary and mesh indirect commands. A partial
set fails to load. For the tested configuration,
`clear::prewarm_compute_variants` prepares 68 clear, three ray tracing and
eight indirect descriptors. When building the local archive, also request
each lazy ICB variant needed for replay. A successful lookup of the primary
graphics PSO does not cover that variant.

The in-pass vertex expander writes command buffers. MSL §5.11 requires a
void return for such vertex functions. On the measured OS, these
rasterization-disabled pipelines appeared in the saved index but failed
[Metal archive lookup](https://developer.apple.com/documentation/metal/mtl4archive),
even on immediate reopen. With current bundled helpers, `Expander::in_pass`
therefore probes the requested descriptor in archive-only mode, including
the effective color attachment mask and sample count. On a miss the encoder
uses the matching GPU compute kernel to populate the ICB before executing
it. This can end a render pass. Setting `PORT_EI_INPASS` (or
`AW2_EI_INPASS`) is a preference in this case. Disabling it still selects
compute. Ordinary unpackaged defaults are unchanged. Explicit requests for
the vertex pipeline itself still require that exact pipeline.

Older sealed inventories can lack these functions altogether. The loader
recognizes the old clear library with `port_fill` and no indirect functions
in an activated bundle. It also retains the historical path without a
utility file. Outside archive-only mode, a missing legacy helper can compile
from runtime MSL with a warning. This needs no DXIL converter. A strict miss
fails and leaves cold preparation possible. Both measured read-only v1
inventories rejected an incorrect launcher namespace, used their pinned
namespace and in-app library, and replayed their original 68 descriptors
with zero compiles. In separate cold processes, a strict missing-helper
check was followed by successful local compute and vertex builds for
ordinary and mesh commands.

The [mesh test](../../crates/d3d12-metal/tests/gpu_mesh/indirect.rs) records
two primary pipelines and the extra ICB variant for each. It uses the same
mesh command encoding with and without an amplification stage. GPU counts,
predicates, empty grids and patched root constants change the expected
quadrants of a 64 × 64 image. A separate process prepares device pipelines
from the sealed files. Fresh replay checks every pixel with the in-pass
preference both on and off. Each mode requires four shader hits and five
device hits, including the compute expander. A direct request for the
absent vertex descriptor must fail. Removing just the mesh vertex entry
from the library also fails, even when preparing compute.

## Evidence and boundaries

The M3 Ultra runs used Xcode 27.3 (27C5035i), Metal compiler 32023.925
and Metal API Validation. Separate runs used Metal Shader Validation for
the draws. Instrumented pipelines are kept out of normal archive replay.

* [Authored overlapping draws](../../crates/d3d12-metal/tests/native_graphics/ordered.rs)
  use 259 primitives in one draw, including an instanced case. The CPU updates
  independent per-pixel state in submission order. It checks all output
  components across 41 × 37 pixels, including untouched borders. Cases cover
  legacy DXIL handles, SM 6.6 table and direct heap selection, nonuniform
  indexing, root selection, mirrored buffer addresses, projected color,
  early and late depth, depth writes, discard, and ordinary sibling resources.
  Negative controls include an undersized heap, volatile alias or format
  changes, a partial two-channel view, missing shader data and a rewritten
  cache entry with the order requirement stripped while the archive survives.
  All eleven cases passed on the measured device. Sealed replay read 13
  shader entries and hit eight archive entries with no compiles. Other
  devices skip the two empirical format cases and report that skip.
* [Authored routing draws](../../crates/d3d12-metal/tests/native_graphics/ordered_routes.rs)
  compare all 17 cases with sequential per-pixel updates. A rolling integer
  value in one 2D texture makes submission order observable across viewports
  and slices. There are 23 triangles per instance and three instances.
  The cases include disagreeing vertex values, overlapping viewports,
  scissors, raw out-of-range indices, an unbound viewport below 16, both
  index widths, negative base vertex and an all-ones index with cuts disabled.
  A counted single-layer draw also uses hardware strip restart after an
  odd number of triangles. Winding resets and primitive numbering continues.
  Color and D32 readbacks include slices outside the views. Passing and
  failing predicates span two workgroups. Separate controls reject active
  restart during expansion, unsupported geometry or sample state, stale
  entry metadata, missing artifacts and a partial helper library. A uniform
  single-layer case also runs on the reference compiler. API Validation
  checks actual counted ICB use. The instrumented run takes the renderer's
  existing Shader Validation path. Five captured portable recipes share
  three Metal render descriptors because the cut is an assembly choice.
  Fresh sealed replay fetched four shaders and hit 82 device descriptors,
  including the requested lazy variant and all 79 utilities, with no
  compiles. Both earlier ordinary ICB kernel
  versions also passed this replay. All four authored stages built offline
  for macOS, iOS and iOS Simulator 26.0. The combined utility library built
  for all three 27.0 targets.
* [Portable recipe selection](../../crates/d3d12-metal/tests/native_graphics/ordered_capture.rs)
  reads the supplied manifest, checks blob hashes and preserves selected
  recipe keys in a private subset. The 1,464-record input
  `f90dc5b742aad6eaf4912fe28716b01d` has no ordered DXIL VS/PS recipes.
  The 6,286-record input `cf4585e44ddabd32bbe67ab329c0a954` has 75
  (39 distinct pixel shaders). At the measured routing revision
  `8e98fc7e`, **73** linked, including all three that use a computed layer.
  They use 10 vertex and 38 pixel libraries. Of the pixel shaders, 37 also
  use root-indexed heap selections. Subset
  `a86fab950c04492ef392edee2873dd0e` gave 48 shader disk hits and 73 device
  archive hits with zero compiles in a fresh cache-only process. At this
  revision the other two hit the derivative check in potentially nonuniform
  control flow. Rerun selection when other admission rules change.
* [Two original PSO variants](../../games/spider-man-2/ordered_fragment.rs)
  share one original VS, PS and root signature. The native writer prewarms
  their original manifest records before drawing. The sealed reader requires
  two shader disk hits and two device archive hits with zero compiles. Both
  processes supply synthetic buffers, descriptors, attachments and live
  raster/depth state. Each submits 259 full-coverage triangles at three
  clip W values, then tests reversed
  submission with fresh resources. A CPU recurrence predicts reciprocal-depth
  blending and motion. The other three packed integer planes follow from the
  chosen constant material and normal. Every component at all 256 pixels is
  compared, with absolute tolerance 0.000002 on floats and exact integers.
  The separate reference run uses the same inputs and expectations. It
  exposed the previous position-W error. The corrected native, cache-only
  and reference draws matched with zero observed error in both orders.

To audit the CPU calculation, disassemble the two blob hashes named in
the game test with DXC. In the measured disassembly the vertex projections
end at `%809`–`%812` and `%844`–`%846`. The pixel shader reads position
W at `%62` and scales motion at `%84`–`%85`. For the chosen inputs,
`%971` is one half. `%972`–`%977` average motion and `%978`–`%983`
average the reciprocals before converting back to depth. The packed normal
and high-bit field end at `%1092` and `%1110`. Instruction numbering can
vary by disassembler.

### Three original layered recipes

The [layered draw test](../../games/spider-man-2/ordered_routing.rs) checks
the exact keys, shared VS and two PS blobs. All three recipes specify the
triangle class, strip cut disabled, no IA elements or color targets, D32,
one sample and a full mask. They request lazy ICB creation, with the primary
descriptor's ICB bit clear. The test preserves both captured optimization
settings. It supplies solid fill, no culling and always-pass writable depth.
These live values and the triangle list are generated for the test.

The VS computes the slice from live data. The PS signatures include the
index without reading it. The exercised path uses the same two ordered 2D
textures (`u1` and `u2`) for every slice. The test populates the original
table and heap layout. Replacing a selected heap descriptor after close must
fail submission. Both PS variants have six unspecified floating PHI inputs
in a lighting branch. Translation records `undef_phi`. The readback keeps
bit 13 of the controlling constant clear and bypasses those edges. It places
no restriction on other draws and makes no equality claim on unspecified
values. The offline test checks the notes, verifies that strict source
translation declines both PS requests, and builds all three native
translations for macOS, iOS and iOS Simulator 26.0.

In the measured DXC dump the VS divides by `b6[58].x` and stores the
remainder `%2108` as the raw layer. Both PS dumps load a record of
`b1` at `%98` and select its first word at `%102`. The zero comparison at
`%553` takes the branch to `%7296` for the supplied records. These inputs
exercise the ordered update without relying on a particular choice for an
unspecified lighting value.

Ten overlapping triangles carry distinct UV tags. With depth 0.5 the last
tag wins. Alternating 0.75 and 0.625 exercises discard when a previous
`u2` depth is greater, including a value written from another slice.
Independent expectations cover both orders, an opacity discard and a plain
indirect draw. The test checks every packed component, floating depth and
DSV slice at all 16 × 16 pixels. Native draws cover one and two slices. The
reference converter and original pinned v1 shaders cover one slice only.

Fresh native replay of the unmodified recipes required three shader disk
hits and three device archive hits. The
[counted indexed test](../../games/spider-man-2/ordered_routing/bundle.rs)
also demanded the three lazy ICB descriptors in an activated native subset.
Its replay hit seven device entries including the GPU compute expander. The
original v1 replay used the historic untagged entries in its converter
namespace and hit the three primary device entries. None of these replays
compiled or loaded a converter.

Five captured PSOs were drawn here. The broader link and cache checks use
the recorded recipes alone. Portable recipes omit game draw data, so these
tests say nothing about full scenes, performance or unobserved live
descriptors. iOS and Simulator checks compile offline. No other GPU or OS
build is qualified by these measurements.

## Reproduce

Run from the repository root with the Metal 4 tools installed. The reference
tests need the converter. Keep GPU tests serial.
Set `FIRST` and `SECOND` to the respective read-only `pso_manifest` directories
containing `records.p2m` and `blobs`. For the v1 checks, retain the surrounding
in-app layout, including the shader inventory, utility library and
`game.toml`. A read-only copy works.

```sh
unset PORT_SHADER_BACKEND PORT_SHADER_COMPILER PORT_SHADER_FINGERPRINT PORT_SHADER_SELECTION MTL_SHADER_VALIDATION
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/rov-test/shaders" PORT_PSO_CACHE="$PWD/target/rov-test/pso"
export PORT_SHADER_CACHE_FALLBACK=0
unset PORT_SHADER_MANIFEST_FALLBACK PORT_PSO_MANIFEST_FALLBACK
export PORT_SHADER_MANIFEST=off PORT_PSO_MANIFEST=off PORT_REQUIRE_NATIVE_TESTS=1
host=aarch64-apple-darwin

cargo test -p dxil-metal --target "$host" --lib raster_order -- --test-threads=1
cargo test -p dxil-metal --target "$host" --lib offline_ordered_targets -- --ignored --test-threads=1
cargo test -p dxil-metal --target "$host" --test native_dxil_graphics -- --test-threads=1
cargo test -p d3d12-metal --target "$host" --lib -- metal::native metal::pipeline::graphics::native --test-threads=1
cargo test -p d3d12-metal --target "$host" --test gpu_native_graphics -- raster_order_and_sealed_replay --test-threads=1 --nocapture
cargo test -p d3d12-metal --target "$host" --test gpu_native_graphics -- raster_order_instrumented_draws --ignored --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target "$host" --test gpu_native_graphics -- ordered_routing --include-ignored --test-threads=1 --nocapture
for batch in 0 1; do
  PORT_ICB_PREPASS_COMPUTE=0 PORT_ICB_FAST_V3=0 AW2_ICB_BATCH="$batch" \
    cargo test --locked -p d3d12-metal --target "$host" --test gpu_native_graphics -- ordered_routing_and_sealed_replay --test-threads=1 --nocapture
done
cargo test --locked -p d3d12-metal --target "$host" --test gpu_mesh -- sealed_mesh_indirect --ignored --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target "$host" --lib -- ro_dsv_dontcare_skips_tile_store --test-threads=1

for inventory in "$FIRST" "$SECOND"; do
  PORT_TEST_GRAPHICS_MANIFEST="$inventory" cargo test --locked -p d3d12-metal --target "$host" --test gpu_native_graphics -- recorded_v1_utilities --ignored --test-threads=1 --nocapture
done

export PORT_TEST_GRAPHICS_MANIFEST="$FIRST"
PORT_TEST_ORDERED_COUNTS=0/0 cargo test -p d3d12-metal --target "$host" --test gpu_native_graphics -- recorded_order_inventory --ignored --test-threads=1 --nocapture
export PORT_TEST_GRAPHICS_MANIFEST="$SECOND"
# Optional on the measured revision: export PORT_TEST_ORDERED_COUNTS=75/73
cargo test --locked -p d3d12-metal --target "$host" --test gpu_native_graphics -- recorded_raster_order --ignored --test-threads=1 --nocapture
cargo test --locked -p port-game-profiles --target "$host" --test ordered_fragment -- --ignored --test-threads=1 --nocapture
```

The draw and prewarm tests use isolated temporary directories. Their sealed
children open the cold writer's fingerprint with fallback disabled and
compilation tools off PATH. Metal archives are device-local. The authored
[ordered](../../crates/d3d12-metal/tests/fixtures/ordered.hlsl) and
[routed](../../crates/d3d12-metal/tests/fixtures/ordered_routes.hlsl) HLSL
include fixture regeneration commands. The local DXC build emitted unsigned test containers.
The draw harness computes their container checksum in memory. The recorded
draw uses the supplied blobs unchanged. No original game blob is tracked.

### Optional compiler diagnostic

To reproduce why the entry argument type matters, save this as
`order-member.metal` in a scratch directory. Both variants perform the same
access. Only the type visible at the entry boundary changes.

```metal
#include <metal_stdlib>
using namespace metal;
struct Slot { ulong pad; texture2d<uint,access::read_write> t [[raster_order_group(0)]]; ulong tail; };
struct Root { constant Slot* table; };
fragment void f(constant ARG* a [[buffer(2)]], float4 p [[position]]) {
    auto root = reinterpret_cast<constant Root*>(a);
    constant auto& slot = root->table[uint(p.x) & 1];
    slot.t.write(slot.t.read(uint2(p.xy)) + 1, uint2(p.xy));
}
```

```sh
for arg in Root uint; do
  xcrun -sdk macosx metal -std=metal4.0 -DARG="$arg" -S -emit-llvm order-member.metal -o "$arg.ll"
done
grep -c air.raster_order_group Root.ll uint.ll
```

The measured toolchain reported one occurrence for `Root` and zero for
`uint`. AIR spelling can change. Production relies on the documented MSL
attribute and verifies behavior with the overlap tests.
