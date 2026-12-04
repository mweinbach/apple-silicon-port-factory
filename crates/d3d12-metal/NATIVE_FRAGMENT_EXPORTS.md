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
* For a declared, bound output the component class must match the format. Start
  with the enabled channels present in storage. Include source alpha when a
  surviving RGB equation uses it on either operand, including saturated source
  alpha. MIN and MAX ignore the factors. A zero weight alone gives no proof that a
  channel is irrelevant. Native descriptors retain the requested live blend.
* Metal can require a wider color vector than the enabled channels. For example,
  RGB addition into RGBA16Float with write mask 7 can use a four-lane field with
  padding. The destination alpha stays intact. An alpha write, a source-alpha
  factor in either RGB term, or alpha-to-coverage prevents that proof.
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

## Limits and compatibility

The linker declines missing observable lanes. It does not infer a default source
alpha from a texture read rule. Dual-source blending can consume an output with
no matching attachment. It and alpha-to-coverage, partial sample masks and
unimplemented logic operations stay outside the native contract. Integer
blending on a declared output remains unsupported. A broadcast blend covering
an undeclared integer slot cannot affect it. Device format and sample checks
still apply.

[Direct3D 12 PSO validation](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_graphics_pipeline_state_desc#remarks)
checks output type compatibility. There is no general float-to-unsigned export
rule here. For the existing DXIL float output on R32_UINT the native linker
explicitly declines. Exploratory mixed policy can route the whole group through
[Metal Shader Converter](https://developer.apple.com/metal/shader-converter/).
Its SDK header documents a bitcast for `IRCompilerSetIntRTMask`. The GPU test
exercises that compatibility path separately. A reference result does not
establish a portable Direct3D conversion. Other incompatible scalar classes
remain invalid.

## Requests and cache hits

Call `preflight_native_fragment` for the source and fixed state and
`NativeFragment::validate` for the resulting library, including on cache hits.
The group must also validate stage linkage and device state.
`state::pixel_compile_options` and `metal::pipeline::portable_pixel_options`
supply `CompileOptions.native_fragment`. Each bound slot carries its float, uint
or sint class, required RGBA lane mask and Metal field width. The contract assumes
the preflight checks. Standalone callers leaving it unset keep the full signature.
Geometry and tessellation retain the reference request as their mixed lookup
anchor. Both option sets enter the group identity. A native geometry wrapper
must preserve the projection when specializing the pixel entry.

`StageInfo::LinkedFragment` records only emitted slots, their exact fields, depth
mode, coverage and discard use. `fragment_summary()` provides the common count,
integer bitset and discard flag. A count alone cannot validate a native link.
The CLI exposes `color_exports`, `depth_export` and `coverage_export` when
reading linked cache entries.

Request hashes include the projection for the empty portable namespace and for
versioned native and mixed namespaces. Use the pipeline's actual fingerprint.
The complete PSO still keys the original formats and blend state. The optional
wire prefix and reflection tag travel through worker and cache records. Default
MSC capture strips the projection and keeps the historical request bytes and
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
cargo test --locked --target "$target" -p dxil-metal --lib -- wire:: native_dxil::graphics::
cargo test --locked --target "$target" -p dxil-metal --test native_dxil_graphics --test native_dxbc
cargo test --locked --target "$target" -p dxil-metal --test native_dxil_graphics -- --ignored offline_graphics_targets
cargo test --locked --target "$target" -p d3d12-metal --lib -- graphics::native state::fragment
cargo test --locked --target "$target" -p d3d12-metal --test gpu_native_graphics -- --nocapture
```

The authored HLSL and rebuild commands are in
[exports.hlsl](tests/fixtures/exports.hlsl). The draw test compares every pixel
against independently calculated values, including preserved destination
channels, a later integer slot across a hole, source alpha on a single-channel
target, the physical A8 byte, depth, and buffer writes on either side of
discard. An SM4 draw also checks RGB widening. The harness rejects an
artifact with the right export count and wrong slot. Cold primary and indirect
variants must reopen from the device archive with no compilation.

The platform test builds eight entries for each of macOS, iOS and iOS
Simulator, including signed widening and removal of all colors. It measures
offline compilation only.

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
rustc --edition 2021 --target "$target" -L dependency="$build/deps" \
  -L dependency="$CARGO_TARGET_DIR/debug/deps" \
  --extern d3d12_metal="$build/libd3d12_metal.rlib" "$scratch/probe.rs" -o "$scratch/probe"
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$scratch/native" PORT_PSO_CACHE="$scratch/archives"
export METAL_IRCONVERTER_DYLIB="$scratch/absent" AW2_DXILCONV="$scratch/absent"
"$scratch/probe" "$manifest"
export PORT_SHADER_FINGERPRINT=$(basename "$PORT_SHADER_CACHE"/pf2-native-*)
PORT_SHADER_BACKEND=cache-only "$scratch/probe" "$manifest" verify
```

## Capture evidence

These figures compare `c581da69` with the initial implementation in
`2294fc0a`. Later changes to the other shader stages can change the first
decline. On an M3 Ultra with Metal validation, the two ordinary-graphics
subsets selected by their first export decline linked 10 of 11 and 220 of 236.
The first retained one reference integer export. The second included 206
links among 220 previously blocked on an absent second target. Its remaining
16 declines involved resource kinds, possibly live undefined values or
derivative control flow. Five separately reproduced RGB link failures
(two ordinary pipelines and three mesh pipelines) linked after widening.
The stricter blend check also declined 90 previously translated recipes whose
scalar output could not supply the required source alpha. These are capture
link and translation checks. Only authored draws have pixel comparisons here.

Across the full captures, strict translation changed from 1,245 to 1,255 of
1,464 and from 3,669 to 3,799 of 6,286. The second change includes 220 gains
and those 90 new declines. Both affected tessellation recipes use source alpha
in the RGB equation on R16_FLOAT. Both still decline.

The renderer prewarmed the 230 newly translated ordinary recipes and all five
repaired links in private directories. Fresh cache-only processes hit all 235
device pipelines with no compilation. Decoding the saved stages showed native
DXIL throughout and exact linked reflection on every pixel entry.
The float-to-R32_UINT recipe separately passed prewarm and sealed replay under
mixed policy. Both saved stages identified MSC as their producer. With private
copies of the old packaged MSC shader directories, 19 and 236 selected recipes also
built local device pipelines without compiling shaders. Every pipeline reopened
from its local archive. After integrating the geometry and convergence work in
`f3b9b0df`, one combined cold run built 145 native stages and the same 235
pipelines. A fresh process verified 235 archive hits and zero compiles.
