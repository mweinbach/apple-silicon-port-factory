# Native pixel exports

A pixel shader can be shared by pipelines with different render targets. The
renderer derives a color interface for each pipeline from the original signature,
DXGI formats, resolved write masks and blend equations. Ordinary graphics, mesh,
geometry and tessellation use the same rules during creation and prewarm.

## Which outputs survive

* A missing attachment consumes no ordinary color export. Slots retain their
  `SV_Target` numbers across holes. A bound attachment with no declared output
  keeps its contents. Its Metal descriptor stays present with blending and writes
  disabled. A fully masked target can similarly lose its export.
* For a declared, bound output check the component class against the format. Start
  with the enabled channels present in storage. Include source alpha when a
  surviving RGB equation uses it on either operand, including saturated source
  alpha. MIN and MAX ignore the factors. A zero weight alone gives no proof that a
  channel is irrelevant. Native descriptors retain the requested live blend.
* Metal can require a wider color vector than the enabled channels. For example,
  RGB addition into RGBA16Float with write mask 7 can use a four-lane field with
  padding. The destination alpha stays intact. If RGB reads alpha, that lane
  becomes a real blend input even when the destination has no alpha storage.
* The compiler checks the original instructions even when an export disappears.
  DXIL intersects definite writes at control-flow joins. A verified constant-true
  discard removes that path from the proof. A conditional discard alone is
  insufficient. The emitted control flow retains the discard and buffer effects.
  SM4/5 keeps its register program and checks required writes at returns. Its
  analysis conservatively includes conditional discard paths. Depth and coverage
  stay separate. A present shader with no surviving color still runs.

These rules use the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
sections 4.4.3.3, 16.9, 17.5, 17.6 and 17.15. The
[Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
describes indexed fragment outputs. Apple's [fragment write and discard rules](https://developer.apple.com/library/archive/documentation/Miscellaneous/Conceptual/MetalProgrammingGuide/WhatsNewiniOS10tvOS10andOSX1012/WhatsNewiniOS10tvOS10andOSX1012.html)
also preserve resource writes issued before discard.

## Missing source alpha

The [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
sections 4.4.3.3 and 17.15 leave the result unspecified when an output register
provides insufficient data for an enabled write. Section 16.9.1 separately
covers entirely absent registers and partial writes to declared components.
Section 17.5 gives the blend equations. Taken together, a scalar red output
used with SRC_ALPHA and INV_SRC_ALPHA has no prescribed source alpha. Texture
read defaults do not apply. Each attachment uses its own source register.

For a declared output missing W, the native compiler explicitly supplies
**+0.0** when W is needed only as a blend factor. This deterministic choice
agrees with the measured MSC cases below. Different implementations can
produce different dependent RGB values. Retain the actual blend operations,
write masks and source stores, including for zero weights. Never infer that a
zero source alpha makes every equation preserve the destination.

An isolated Metal probe illustrates why the compiler emits W explicitly.
It drew 1,024 pixels per case to R16Float on an M3 Ultra with source red
`s = 0.25` and clear red `d = 0.75`. Each column below is the measured
destination red. Both API validation alone and API plus GPU validation gave
these values. The scalar row has no portable interpretation as a particular W.

| Metal return | Blend disabled | `s*a + d*(1-a)` | `s + d*a` | MAX |
| --- | ---: | ---: | ---: | ---: |
| scalar | 0.25 | 0 | 0 | 0.75 |
| float4 with W = 0 | 0.25 | 0.75 | 0.25 | 0.75 |
| float4 with W = 0.5 | 0.25 | 0.5 | 0.625 | 0.75 |
| float4 with W = 1 | 0.25 | 0.25 | 1 | 0.75 |

An undeclared channel required for storage still declines. Dual-source blending
can consume an output with
no matching attachment. It and alpha-to-coverage, partial sample masks and
unimplemented logic operations stay outside the native contract. Integer
blending on a declared output remains unsupported. A broadcast blend covering
an undeclared integer slot cannot affect it. Device format and sample checks
still apply.

## Conditional stores to a declared color

Section 16.9.1 distinguishes a statically undeclared register from a declared
one. Hardware may assume that a shader writes its declared channels. The
section explicitly leaves unwritten channels of a partial store undefined.
For a surviving invocation that skips every store to a declared register, we
apply that declaration rule together with section 17.15. An enabled write
still lacks a source value. The destination has no preservation guarantee.

For linked DXIL, intersect definitely written lanes over the original control
flow and collect missing lanes at surviving returns. Keep only lanes consumed
by the merger, including declared W used by a blend. Require an actual source
store somewhere for each such conditional lane. Initialize it to a zero word
and keep every executed store in order. This supplies +0 for float and zero
for integer only where the invocation leaves the lane unwritten. Masked
destination channels retain their contents. Depth, coverage, pre-raster
outputs and SM4/5 keep their existing write requirements.

The linked mask describes possible omissions in the source graph. A particular
draw might take only defined paths. Optimization can also eliminate a path.
The verifier rejects any new omission outside that mask. An unbound slot, a
masked lane unused by blending and vector padding need no such choice.

For a live slot, `source_mask` identifies the declared lanes consumed by the
merger. Outside `possibly_unwritten`, each of these lanes must have a definite
store at every surviving return. The compiler checks the declaration and
store operands even when the merger ignores the result.

## Float registers on R32_UINT

Sections 7.6, 7.8.1 and 7.8.5 describe format interpretation of output registers
and the absence of implicit integer conversion. [Metal Shader Converter](https://developer.apple.com/metal/shader-converter/)
documents a bitcast for `IRCompilerSetIntRTMask` in its SDK header. For a
float32 source on exactly R32_UINT, preserve the final red word. DXIL uses
`as_type<uint>` on the float store. SM4/5 already carries register words.
Original instruction types and definite writes still undergo validation.
Other incompatible classes and formats, including narrower unsigned targets,
remain invalid. [Direct3D 12 PSO validation](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_graphics_pipeline_state_desc#remarks)
separately checks format compatibility. This is a narrow compatibility path.
Matching MSC on Metal does not establish which mismatched PSOs Windows admits.

## Requests and cache hits

Call `preflight_native_fragment` for the source and fixed state and
`NativeFragment::validate` for the resulting library, including on cache hits.
The group must also validate stage linkage and device state.
`state::pixel_compile_options` and `metal::pipeline::portable_pixel_options`
supply `CompileOptions.native_fragment`. The `FragmentProjection` contains a
`colors` array with component class, required RGBA lane mask and Metal field
width. Its `blend_alpha_only` and `r32_uint` bitsets disambiguate states that
otherwise have identical masks and field types. Converting a bare
`FragmentTargets` array with `.into()` keeps strict matching. The contract assumes
the preflight checks. Standalone callers leaving it unset keep the full signature.
Geometry and tessellation retain the reference request as their mixed lookup
anchor. Both option sets enter the group identity. A native geometry wrapper
must preserve the projection when specializing the pixel entry.

`StageInfo::LinkedFragment` records only emitted slots, their exact fields, depth
mode, coverage and discard use. `outputs.unspecified_alpha` and
`outputs.float_bits_to_uint` are slot bitsets for the specializations actually
used. A masked export sets neither. An explicit alpha or a matching unsigned
source leaves the corresponding bit clear. `outputs.possibly_unwritten` holds
one RGBA mask per slot. The shared `unwritten_color` note records its slot, mask
and chosen zero bits. `NativeFragment::validate` compares all three fields with
expectations recomputed from source and state, even on hits. For live DXIL
colors the linker imports the source control flow once per cached shader digest.
It retains just the store masks in a bounded process cache. This check needs no
optimizer, code generation, external compiler or device.
`fragment_summary()` provides the common count,
integer bitset and discard flag. A count alone cannot validate a native link.
The CLI exposes `color_exports`, `depth_export` and `coverage_export` when
reading linked cache entries. Each color lists `unspecified_alpha`,
`float_bits_to_uint` and `possibly_unwritten`. Translation reports use
`unspecified_blend_alpha`, `float_bits_to_uint` and `unwritten_color` notes.
An entry can also have independent source qualifications such as a gradient
or a choice for an undefined incoming value.

Request hashes include the projection for the empty portable namespace and for
versioned native and mixed namespaces. Use the pipeline's actual fingerprint.
The complete PSO still keys the original formats and blend state. The optional
wire prefix and reflection tag travel through worker and cache records.
`PS02` extends `PS01` with the two request masks. Reflection tag 11 extends
tag 10 with the two actual masks. Tag 13 additionally records the eight
conditional masks when any are set. Empty extensions keep their older encodings.
Default MSC capture strips the projection and keeps the historical request bytes and
keys. Regenerate native or mixed artifacts with the matching compiler before
sealed replay. Device archives remain local.

## Reproducing the checks

Run from the workspace root on a Metal 4 Mac with the offline compiler. The
optional platform test also needs the iOS and simulator Metal tools. Install
the reference converter to include the MSC and mixed comparisons. The draw test
creates private caches, runs each policy in a separate process and also exercises
the sealed reader with the converters unavailable.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 RUST_TEST_THREADS=1 PORT_REQUIRE_NATIVE_TESTS=1
scratch=$(mktemp -d)
export PORT_SHADER_CACHE="$scratch/shaders" PORT_PSO_CACHE="$scratch/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
export PORT_SHADER_MANIFEST=off PORT_PSO_MANIFEST=off
unset PORT_SHADER_COMPILER PORT_SHADER_BACKEND PORT_SHADER_FINGERPRINT PORT_SHADER_SELECTION
target=aarch64-apple-darwin
cargo test --locked --target "$target" -p dxil-metal --lib -- wire:: native_dxil::graphics:: --test-threads=1
cargo test --locked --target "$target" -p dxil-metal --test native_dxil_graphics --test native_dxbc -- --test-threads=1
cargo test --locked --target "$target" -p dxil-metal --test native_dxil_graphics -- --ignored offline_graphics_targets --test-threads=1
cargo test --locked --target "$target" -p d3d12-metal --lib -- graphics::native state::fragment --test-threads=1
cargo test --locked --target "$target" -p d3d12-metal --test gpu_native_graphics -- linked_graphics_control --test-threads=1 --nocapture
cargo test --locked --target "$target" -p d3d12-metal --test gpu_native_graphics -- --ignored offline_fragment_exports --test-threads=1
```

The authored HLSL and rebuild commands are in
[exports.hlsl](tests/fixtures/exports.hlsl). The draw test compares every pixel
against independently calculated values, including preserved destination
channels, a later integer slot across a hole, source alpha on a single-channel
target, the physical A8 byte, depth, and buffer writes on either side of
discard. An SM4 draw also checks RGB widening. The
[conditional pixel fixture](../dxil-metal/tests/fixtures/standalone_outputs.hlsl)
skips two stores on even columns. The linked test checks all channels, masked
destination preservation and conditional W used solely as a factor. It also
rejects wrong slots and spurious alpha or conditional masks on otherwise
usable cached libraries. Cold primary and indirect variants must reopen from
the device archive with no compilation.

The platform tests build entries for macOS, iOS and iOS Simulator, including
signed widening, removal of all colors and the three specializations above.
They measure offline compilation only.

To exercise the same native draw cases across the worker protocol, run the
native child of the harness directly in a fresh directory. The second launch
loads its artifacts with both converters and the worker unavailable.

```sh
cargo build --locked --target "$target" -p dxil-metal --bin dxil-metald
(
  export PF_LINKED_CONTROL_CHILD="$scratch/worker" PF_LINKED_MODE=native
  mkdir -p "$PF_LINKED_CONTROL_CHILD"
  export PORT_EI_ICB=1 PORT_ENC_STATS=1 PORT_SHADERD_WORKERS=1
  export PORT_SHADER_CACHE="$scratch/worker/shaders" PORT_PSO_CACHE="$scratch/worker/pso"
  export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=helper
  export PORT_SHADERD="$CARGO_TARGET_DIR/$target/debug/dxil-metald"
  export METAL_IRCONVERTER_DYLIB="$scratch/absent" AW2_DXILCONV="$scratch/absent"
  cargo test --locked --target "$target" -p d3d12-metal --test gpu_native_graphics
  export PORT_SHADER_BACKEND=cache-only PORT_SHADERD="$scratch/absent"
  export PORT_SHADER_FINGERPRINT=$(cat "$scratch/worker/namespace")
  cargo test --locked --target "$target" -p d3d12-metal --test gpu_native_graphics
)
```

For a local portable capture, set `manifest` to the directory containing
`records.p2m` and `blobs/`. The first command below translates. The second also
builds libraries and links the recorded pipeline variants on the current device.
Use `--require-all` when every recipe should succeed. Inspect the per-recipe
status even when the inventory is complete.

```sh
cargo build --locked --target "$target" -p d3d12-metal --example native-coverage
tool="$CARGO_TARGET_DIR/$target/debug/examples/native-coverage"
"$tool" --json "$manifest" > translation.json
"$tool" --pso --json "$manifest" > links.json
```

To compare a fixed subset across builds, keep the original portable recipe
keys. In a fresh directory concatenate the selected `records.p2m` frames using
each report row's `wire.offset` and `wire.framed_bytes`. Copy all of its
`blob_hashes` under `blobs/<first two hex digits>/<hash>.bin`. Run the same
commands on that directory. Keep all captured data local.

For an all-supported subset, the following probe calls the renderer's public
prewarm and archive verifier in separate processes. Set `manifest` to the copied
subset and use a fresh cache pair for each policy. Check the printed recipe and
archive counts against the selected rows and their indirect variants.

```sh
cargo build --locked --target "$target" -p d3d12-metal --lib
cat >"$scratch/probe.rs" <<'RS'
use d3d12_metal::metal::pso_manifest::*;
fn main() {
    let dirs = [std::path::PathBuf::from(std::env::args_os().nth(1).unwrap())];
    if std::env::args_os().nth(2).is_some() {
        let r = verify_cache_hits_for_current_device(Some(&dirs), Some(1)).unwrap();
        println!("{r:#?}");
        assert!(r.passed() && r.pso_hits == r.pso_total && r.archive_hits > 0);
    } else {
        let r = prewarm_for_current_device_dirs(Some(&dirs), Some(1), false).unwrap();
        println!("{r:#?}");
        assert!(r.pso_total > 0 && r.pso_compiled == r.pso_total && r.pso_failed == 0);
    }
}
RS
build="$CARGO_TARGET_DIR/$target/debug"
rustc --edition 2021 -Cpanic=abort --target "$target" -L dependency="$build/deps" \
  -L dependency="$CARGO_TARGET_DIR/debug/deps" \
  --extern d3d12_metal="$build/libd3d12_metal.rlib" "$scratch/probe.rs" -o "$scratch/probe"
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$scratch/native" PORT_PSO_CACHE="$scratch/archives"
export METAL_IRCONVERTER_DYLIB="$scratch/absent" AW2_DXILCONV="$scratch/absent"
"$scratch/probe" "$manifest"
export PORT_SHADER_FINGERPRINT=$(basename "$PORT_SHADER_CACHE"/pf2-native-*)
PORT_SHADER_BACKEND=cache-only "$scratch/probe" "$manifest" verify
```

## Verification on selected portable recipes

The checks below used unchanged stages, root signatures and recorded output
state with controlled input buffers, textures and draw arguments on an M3 Ultra.
A second set of diagnostic draws changed fixed state as indicated. All original
recipes linked. Offline builds of their linked pixel requests also succeeded
for macOS, iOS and iOS Simulator 26. These are local observations on the
selected inputs. They establish neither a whole-capture execution result nor
equivalence on other hardware or other paths through the same shader.

* **Missing W used to blend red.** All 88 ordinary and two tessellated
  recipes reported the choice on slot zero. Each draw covered 32 by 32 pixels.
  Another slot had explicit alpha. Varying it through 0, 0.5 and 1 exercised
  both terms of its blend independently. At pixel centers let
  `(u,v) = ((x+0.5)/32-0.5, (y+0.5)/32-0.5)`. The second slot stored
  `(1-a) + a*(u,v)` per component. With blending disabled it stored
  `(u,v)`. Widening this second target for the ordinary diagnostic draws
  exposed the actual alpha. Every compared packed component matched.
  The first slot retained clear red 1 with the chosen zero W. Disabling
  blending instead exposed red `0.25 + 0.5*z` in the ordinary draws, where
  `z = 0.5 + 0.125*u - 0.0625*v`. Both tessellated draws then stored 0.25.
  Ordinary depth was exact. Tessellated depth differed by at most 0.00000752
  from the independent plane. Native and MSC agreed byte for byte on these
  draws, including the result that depends on unspecified W.
* **Float red on R32_UINT.** The original ordinary recipe read two synthetic
  textures. Identity and depth-dependent reprojection produced all 2,048
  expected words, including negative zero. The authored special-value control
  also checked a NaN payload, infinity and a negative fraction.
* **Conditional stores to slot two.** One mesh and one ordinary recipe use the
  same pixel shader. With the pixel flag set, both store XY. With it clear,
  surviving invocations skip the entire declared output. Both recipes report
  mask 3 on slot two. A third recipe using the same mesh and pixel stages
  leaves that target unbound and reports no conditional color. The pre-raster
  stage supplied both clip positions for either pixel flag. Two material and
  mip choices kept quads uniform and on defined paths for the compared values.
  The gradient and undefined incoming value notes remain on the programs.
  Across 12 draws per producer, 40 defined color and depth planes matched
  the CPU expectations. For the half targets the comparison uses the
  narrowing rule in section 3.2.2, rounding toward zero. A separate draw
  widened the first two attachments to RGBA32_FLOAT and verified each source
  word before this conversion, including the product with the shader's
  single-precision reciprocal of 255. The written
  velocity pairs were exactly `(0.25, -0.125)`. Separately, all 4,096 pairs
  on the skipped paths were positive zeros with both native and MSC. The
  clear was nonzero. Agreement on that choice is specific to this experiment.

Fresh processes reopened the primary device archives with the native and
mixed policies and with older packaged MSC shader records. For the 89
ordinary recipes in the first two checks and all three conditional controls,
the native and mixed tests also built the late indirect variants and reopened
both descriptors without pipeline compilation. Those counts cover the game
pipeline descriptors. Counted indirect execution additionally needs renderer
helper pipelines. API validation ran during archive checks. Separate cold
draws used API and GPU validation together. Deliberately removing or changing
the applied masks in otherwise decodable cache records failed the native link.
Missing stage records and missing device archives failed the strict readers.

For counted indirect replay, the test also sealed the renderer utility library
with the compiled stages for the original recipes in a private inventory. A fresh
reader reopened all 79 prewarmed utility descriptors. On this machine four
explicit requests for rasterization-disabled vertex helpers still missed after
serialization. The bundled renderer can expand the same indirect commands
with its compute kernels when those vertex pipelines miss. Removing just the
utility archive caused both the ordinary and mesh counted controls to fail
strict replay. With it present, both indirect preferences reproduced every
color and depth plane of the 12 conditional draws. Each fresh draw process
reopened six primary and late descriptors and two compute helpers without
compiling.

Counted execution of the other 91 recipes also matched the direct controls
under both native and mixed policies. This covered both integer reprojections
and the missing-alpha cases with explicit alpha 0.5 on the neighboring slot.
In separate fresh processes the integer, ordinary blend and tessellated draws
had 3, 177 and 3 device archive hits respectively, including one compute
helper in each process. None compiled a pipeline.
