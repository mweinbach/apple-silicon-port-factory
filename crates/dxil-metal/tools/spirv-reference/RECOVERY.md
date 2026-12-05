# Reproducing alternate inputs for five rejected Vulkan samples

Keep the [original inventory](../../examples/vulkan-coverage/README.md) intact.
At [Khronos revision 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders),
584 of 592 files pass plain Vulkan 1.3 validation. Enabling scalar block layout
admits three more, for 587 of 592. **All five originals below still fail.**
The [offline tool](recover-samples.py) writes a separate experiment and
leaves both counts unchanged. Nothing in the runtime calls it.

| Original | Rejection | Evidence available |
| --- | --- | --- |
| HLSL `object.vert.spv` | Invalid opcode 16317 at instruction 28 | Parent binary, 1,408 bytes |
| HLSL `skybox.vert.spv` | 1,042 bytes, incomplete word | Parent binary, 1,032 bytes |
| HLSL `skybox.frag.spv` | 778 bytes, incomplete word | Parent binary, 772 bytes |
| Slang `grid.vert.spv` | Output member `Offset`, VUID 04716 | Recompile the pinned vertex source |
| Slang `grid.frag.spv` | Input member `Offset`, VUID 12509 | Recompile the pinned fragment source |

## What the bytes establish

The [HLSL directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/fragment_shader_barycentric/hlsl)
contains only three binaries. [Their introduction](https://github.com/KhronosGroup/Vulkan-Samples/commit/ca736340cfbd7aa9697d5c5a124ebc221f2a1418)
and the [immediate parent](https://github.com/KhronosGroup/Vulkan-Samples/tree/3147cb8eb2c5353ab5d8732eba94b5d808841706/shaders/fragment_shader_barycentric/hlsl)
of [the change at 7665efbe](https://github.com/KhronosGroup/Vulkan-Samples/commit/7665efbe3152f86abb8ebdd4a26f7bac0da1b91d)
have the same three intact Git blobs. The changed blobs match the pinned
inventory. Decode each parent as UTF-8 with replacement, normalize CRLF and
CR to LF and encode as UTF-8. This reproduces every changed byte. In table
order the results contain 6, 5 and 3 replacement characters. The parents
contain 10, 2 and 3 carriage returns. This demonstrates a possible corruption
mechanism without identifying the editor that wrote the files.

**None of the five paths demonstrates a lossless reversal.**
For example, changing the 1.0 constant in the parent object shader to
1.0078125 still validates and produces identical damaged text. The negative
test verifies this collision. Historical identity selects the parent. The
tool checks its digest and the forward transformation before exporting it.

The [grid sources and binaries arrived together](https://github.com/KhronosGroup/Vulkan-Samples/commit/24bf97ee6cc31bb631f32534e3227dac99933603).
Both stages use a struct holding four vectors for each of the matrices at
locations 2 and 6. The original SPIR-V puts `Offset 0` on the struct member.
These are ordinary varyings. They lack the
[per-task input decoration](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html#VUID-StandaloneSpirv-Offset-12509)
and the [transform feedback or per-task output decorations](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html#VUID-StandaloneSpirv-Offset-04716)
that would permit that offset. The tool compiles the exact
[two Slang sources](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/samples/extensions/dynamic_line_rasterization/CMakeLists.txt#L38-L42)
using [Khronos's profile, matrix convention and entry](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/bldsys/cmake/sample_helper.cmake#L279-L284)
and [Slang 2026.23.1](https://github.com/shader-slang/slang/releases/tag/v2026.23.1).
The new modules retain the uniform offsets, the vertex index relative to
the base vertex and the ten varying locations. They have new instruction
streams and identities. This tests a fresh build of the source request.
The original binaries have no valid Vulkan execution to compare against.

## Prepare local inputs

Run from the repository root. Start with the [pinned inventory setup](../../examples/vulkan-coverage/README.md#reproduce-the-public-inventory)
through the `spirv-val` build. It sets `samples` to the pinned `shaders`
directory and `validator` to SPIRV-Tools v2026.5. Keep those inputs outside
the output directory. The following optional download step prepares the
three historical files and the Apple Silicon Slang release. Skip downloads
if the files are already available.

```sh
set -eu
mkdir -p out
work=$(mktemp -d "$PWD/out/vulkan-recovery.XXXXXX")
tool="$PWD/crates/dxil-metal/tools/spirv-reference"
parent=3147cb8eb2c5353ab5d8732eba94b5d808841706
h=shaders/fragment_shader_barycentric/hlsl
mkdir -p "$work/parent/$h" "$work/slang"
for name in object.vert skybox.vert skybox.frag; do
  curl -fLsS "https://raw.githubusercontent.com/KhronosGroup/Vulkan-Samples/$parent/$h/$name.spv" \
    -o "$work/parent/$h/$name.spv"
done
url=https://github.com/shader-slang/slang/releases/download/v2026.23.1
curl -fLsS "$url/slang-2026.23.1-macos-aarch64.tar.gz" -o "$work/slang.tgz"
echo "34b09a55e2c3b1417e11846a259638f178b725c74613b04e863c095016fb21c6  $work/slang.tgz" |
  shasum -a 256 -c -
tar -xzf "$work/slang.tgz" -C "$work/slang"
```

## Reproduce offline

[The pins](recovery.json) give SHA-256 digests for the five originals, three
parents, two sources and two new outputs. Each original must fail with the
expected diagnostic and every alternate must pass in Vulkan 1.3 and 1.4,
both with and without scalar block layout. The tool runs Slang on private
copies. It requires a fresh output directory outside both source trees.
`report.json` records tool identities, arguments, diagnostics and both sets
of digests. The [negative checks](check-recovery.py) exercise changed
originals, source and predecessor, existing output and aliased input paths.

```sh
export PATH="$(dirname "$validator"):$work/slang/bin:$PATH"
python3 "$tool/recover-samples.py" --samples "$(dirname "$samples")" \
  --parent "$work/parent" --out "$work/alternate"
python3 "$tool/check-recovery.py" --samples "$(dirname "$samples")" \
  --parent "$work/parent"
```

Use the public compiler on the two new directories independently. Never add
either directory to an original survey. These commands require Xcode's Metal
toolchain and a physical Metal 4 device for linking and readback.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_TARGET=macos-26.0 PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$work/cache" PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE="$work/pso"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
triple=aarch64-apple-darwin
cargo build --locked -p dxil-metal --example vulkan-coverage --target "$triple"
audit="$CARGO_TARGET_DIR/$triple/debug/examples/vulkan-coverage"
for kind in predecessor recompiled; do
  "$audit" --json --strict --pso --target-env vulkan1.3 --spirv-val "$validator" \
    "$work/alternate/$kind" >"$work/$kind.json" 2>"$work/$kind.log"
done
PORT_TEST_VULKAN_RECOVERY="$work/alternate" \
  cargo test --locked -p dxil-metal --lib --target "$triple" -- \
  spirv_metal::checks::gpu::recovery::recovered_vulkan_samples \
  --exact --ignored --nocapture --test-threads=1 2>"$work/gpu.log"
cat "$work/predecessor.log" "$work/recompiled.log" "$work/gpu.log"
```

Check stderr for both validation layers and any diagnostics. The
[opt-in test](../../src/spirv_metal/checks/gpu/recovery.rs) is the sole
consumer of `PORT_TEST_VULKAN_RECOVERY`. It rechecks the five alternate
digests and validates the bytes before public `prepare` and `emit_vulkan`.
It compiles offline with optional optimization off and on. Each build starts
a fresh cache-only process with an empty home and tool search path, disabled
fallback and no input directory setting. Replay verifies the five library
digests, rejects an absent key and links device pipelines locally.

* Six skybox draws check [cube face selection](https://docs.vulkan.org/spec/latest/chapters/textures.html)
  against CPU directions with a one-mip cube, a nearest sampler, noncommuting
  transforms and no axis ties.
* The HLSL tree has no object fragment. Two diagnostic draws feed its vertex
  colors to the recovered cube sampler. This observes which interpolated
  component dominates for both halves of the color table. It supplies no
  evidence for an HLSL object program or exact color magnitudes.
* Three grid draws check both branches, the homogeneous divide, matrix
  varyings, fade, line coverage and a nonzero base vertex. The intersection
  varies affinely. Each draw takes one branch throughout, so `fwidth` executes
  uniformly when reached and both derivative granularities agree. No claim
  extends to [nonuniform derivatives](https://docs.vulkan.org/spec/latest/chapters/shaders.html)
  or degenerate unprojections.

### Observed results on Apple M3 Ultra

With macOS 27.3 (26C5047e) and Xcode 27.3, the strict audits built all five
alternate stages offline for macOS 26.0 and linked three probe pipelines.
The draw test checked 22 frames of 16 × 16 RGBA32Float pixels, including
the untouched scissor borders. Cube faces and borders matched exactly.
Maximum absolute grid error was zero (the test requires less than `1e-5`).
Both optimization settings produced the same library and readback hashes
under distinct cache keys. The two fresh processes loaded ten libraries
from disk, rejected both missing keys and compiled zero shaders from source.
Metal API and GPU validation were enabled and reported no diagnostics.
These measurements apply only to the inputs and draws above.

As a negative control, run the public audit on just the five original files.
Both runs should exit 3 with five invalid inputs and no MSL translation.
Keep these reports separate too.

```sh
check_originals() {
  label=$1
  shift
  rc=0
  "$audit" --json --strict --target-env vulkan1.3 --spirv-val "$validator" "$@" \
    "$samples"/fragment_shader_barycentric/hlsl/*.spv \
    "$samples"/dynamic_line_rasterization/slang/grid.*.spv \
    >"$work/original-$label.json" || rc=$?
  test "$rc" -eq 3
}
check_originals plain
check_originals scalar --scalar-block-layout
```

## Separate ray group rejection

The [invocation reorder host](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/samples/extensions/ray_tracing_invocation_reorder/ray_tracing_invocation_reorder.cpp#L924-L986)
selects Slang. Those [five stages arrived together](https://github.com/KhronosGroup/Vulkan-Samples/commit/71b2cb56698da87c113240e76b906a3c897cdf79).
Their binaries validate individually. The [generator](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/ray_tracing_invocation_reorder/slang/raygen.rgen.slang#L35-L40)
and all three hits use three `float4` members. The [miss source](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/ray_tracing_invocation_reorder/slang/miss.rmiss.slang#L18-L30)
writes one `float3`. Rebuilding all five with the same Slang release preserves
the mismatch. The rebuild also warns about register mappings, overlapping
bindings and implicit profile upgrades. Use it only to inspect payload types.
[Vulkan requires matching ray payloads](https://docs.vulkan.org/spec/latest/chapters/interfaces.html).
The [GLSL miss](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/ray_tracing_invocation_reorder/glsl/miss.rmiss)
also writes a miss marker and a distance consumed by the generator.
Padding cannot establish those values. Keep the original ordered group
rejected. There is no matching Slang predecessor in the pinned path history.
The source and disassembly establish the mismatch independently of the
compiler's support for translating ray programs.

To repeat the interface check, build `spirv-dis` alongside `spirv-val`.
This independent inspection keeps the rebuilt ray binaries outside both
alternate shader directories.

```sh
mkdir "$work/ray"
for src in "$samples"/ray_tracing_invocation_reorder/slang/*.slang; do
  name=$(basename "$src" .slang)
  slangc "$src" -profile spirv_1_4 -matrix-layout-column-major -target spirv \
    -o "$work/ray/$name.spv" -entry main
  for spv in "$(dirname "$src")/$name.spv" "$work/ray/$name.spv"; do
    "$validator" --target-env vulkan1.3 "$spv"
    echo "$spv"
    spirv-dis "$spv" | grep -E 'OpTypeStruct %v[34]float( |$)|OpVariable .*RayPayload'
  done
done
```
