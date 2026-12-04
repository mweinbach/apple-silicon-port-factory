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
§5.2.1.2 gives the matching rule for device buffers and textures. All marked
members use the **same** `[[raster_order_group(0)]]`. Ordinary resource
members have no such attribute. One group suffices for all the resources,
including dependencies across them. There is no pixel lock, atomic ticket,
draw splitting or global serialization. A read/write texture store keeps the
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

## Compiler, cache and submission contract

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
  sample-frequency shading, conservative depth and layer or viewport routing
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
* [Portable recipe selection](../../crates/d3d12-metal/tests/native_graphics/ordered_capture.rs)
  reads the supplied manifest, checks blob hashes and preserves selected
  recipe keys in a private subset. The 1,464-record input
  `f90dc5b742aad6eaf4912fe28716b01d` has no ordered DXIL VS/PS recipes.
  The 6,286-record input `cf4585e44ddabd32bbe67ab329c0a954` has 75
  (39 distinct pixel shaders). Three use a computed render-target layer.
  Two hit the derivative check in potentially nonuniform control flow.
  The remaining **70** link, using 9 vertex and 36 pixel libraries. Of the
  pixel shaders, 35 also use root-indexed heap selections. Subset
  `75f8b28a519ad5520d189f4f89b73eab` gives 45 shader disk hits and 70 device
  archive hits with zero compiles in a fresh cache-only process.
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

Only those two captured PSOs were drawn here. The 70 links establish recipe
and cache coverage. Portable recipes omit game draw data, so these tests say
nothing about full scenes, performance or unobserved live descriptors. iOS and
Simulator checks compile offline. No other GPU or OS build is qualified by
these measurements.

## Reproduce

Run from the repository root with the Metal 4 tools installed. The converter
is needed only for the separate reference test below. Keep GPU tests serial.
Set `FIRST` and `SECOND` to the respective read-only `pso_manifest` directories
containing `records.p2m` and `blobs`.

```sh
unset PORT_SHADER_BACKEND PORT_SHADER_COMPILER PORT_SHADER_FINGERPRINT PORT_SHADER_SELECTION MTL_SHADER_VALIDATION
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1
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

export PORT_TEST_GRAPHICS_MANIFEST="$FIRST"
PORT_TEST_ORDERED_COUNTS=0/0 cargo test -p d3d12-metal --target "$host" --test gpu_native_graphics -- recorded_order_inventory --ignored --test-threads=1 --nocapture
export PORT_TEST_GRAPHICS_MANIFEST="$SECOND"
PORT_TEST_ORDERED_COUNTS=75/70 cargo test -p d3d12-metal --target "$host" --test gpu_native_graphics -- recorded_raster_order --ignored --test-threads=1 --nocapture
cargo test -p port-game-profiles --target "$host" --test ordered_fragment -- original_ordered_draw --ignored --test-threads=1 --nocapture
cargo test -p port-game-profiles --target "$host" --test ordered_fragment -- original_ordered_validation --ignored --test-threads=1 --nocapture
cargo test -p port-game-profiles --target "$host" --test ordered_fragment -- original_ordered_reference --ignored --test-threads=1 --nocapture
```

The draw and prewarm tests use isolated temporary directories. Their sealed
children open the cold writer's fingerprint with fallback disabled and
compilation tools off PATH. Metal archives are device-local. The authored
[HLSL](../../crates/d3d12-metal/tests/fixtures/ordered.hlsl) includes fixture
regeneration commands. The local DXC build emitted unsigned test containers.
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
