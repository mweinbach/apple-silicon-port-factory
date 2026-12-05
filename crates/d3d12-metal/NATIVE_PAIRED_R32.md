# Sampling and loading the same R32 words

A native DXIL fragment can receive the same `R32_UINT` image at two
fixed SRVs. One declares unsigned texel loads. The other declares floating
point sampling. The renderer keeps the unsigned view for the load and
gives the sampler an `R32_FLOAT` view of the same storage. It warns once
when it binds this combination.

**The float interpretation is a compatibility choice.** Direct3D checks
resource declarations against the bound return type in the
[functional specification, section 22.3.12](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
The [feature level 12.1 format table](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/hardware-support-for-direct3d-12-1-formats)
supports shader loads from `R32_UINT` and disallows filtered samples.
Neither a second unsigned read nor the output format establishes the
meaning of the stored words. A matching float input tests the chosen
interpretation. It cannot establish portable results for the mismatch.

* [Load](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
  still reads unsigned integers. Any conversion of those values in
  shader arithmetic stays in place.
* [Sample](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sample--sm4---asm-)
  interprets each red word as binary32 **before filtering**. The shader
  retains its coordinates, derivatives, sampler and LOD operations.
  The single-channel float view supplies zero green and blue and unit
  alpha. The source bytes never change. Filtering can change bit patterns,
  including NaN payloads, signed zeros and subnormals.
* The existing [linked fragment export](NATIVE_FRAGMENT_EXPORTS.md#float-registers-on-r32_uint)
  preserves the final red register bits when writing to `R32_UINT`.
  This output compatibility choice is independent of the input view.

## Scope and lifetime

1. Recording checks the original access plan. Only a native DXIL fragment
   already linked for that float-to-unsigned bit export can use this path.
   Both requirements must be fixed singleton table reads of a 2D texture,
   one sampled float and one loaded unsigned. Dynamic descriptor selection,
   direct heaps, comparison operations and writes cannot establish the pair.
2. Submission resolves the final [table writes](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1)
   and copies. Both must identify the **same live generation** of one
   shader-readable `R32_UINT` render image. Each view covers the single
   mip, layer and sample with identity mapping, plane zero and no LOD
   clamp. Equal descriptor bytes alone are insufficient. Matching ordinary
   float inputs keep their usual validation.
3. A [Metal view](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3Aswizzle%3A%29)
   shares storage with the checked allocation. On M3 Ultra, Metal API
   validation rejects this reinterpretation without `PixelFormatView`,
   even though both formats have one 32-bit channel. The renderer requests
   that usage for eligible images in native-capable runs, including placement
   size queries, only on [devices with float32 filtering](https://developer.apple.com/documentation/metal/mtldevice/supports32bitfloatfiltering).
   Restricting the allocation class limits the possible
   [loss of texture compression](https://developer.apple.com/documentation/metal/mtltextureusage/pixelformatview).
   Submission checks the actual usage, parent, format, range, mapping and
   pool publication. The sibling cache distinguishes pixel formats.
4. Only private copies of affected root tables receive replacement IDs.
   Separate root parameters can use the same physical slot differently.
   Conflicting uses of one private slot fail. A table can also contain a
   [single-layer view](NATIVE_SINGLE_SLICE.md) and an
   [indexed directory](NATIVE_INDEXED_DRAW.md). Keep the tags and validate
   sparse entries through that directory. Retries restore the original root
   images. Alias checks cover the original subresources, and submission
   retains the allocation and views through completion.

The shader, cache formats, compiler selection and advertised D3D format
support are unchanged.

## Reproduction

[The fixture](tests/fixtures/paired_r32.hlsl) samples halfway between
adjacent texel centers and clamps at the right edge. One target exposes
the filtered red bits. Another exposes the original unsigned load and
the missing channels. Each row of `[1, -2, 4, 0.5]` yields red bits for
`[-0.5, 1, 2.25, 0.5]`. Both targets start with markers on every draw.

On a Metal 4 Mac with float32 filtering and the offline Metal tools, run
the following from the workspace root.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0 PORT_SHADER_MANIFEST_FALLBACK=0
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
tmp=$(mktemp -d)
export PORT_SHADER_CACHE="$tmp/shaders" PORT_PSO_CACHE="$tmp/pso"
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess METAL_IRCONVERTER_DYLIB="$tmp/absent" \
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  --ignored --exact r32::physical --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  --exact native_descriptor_submission --test-threads=1 --nocapture
```

The second test includes fresh loose and sealed cache-only processes.
For an independent control with Metal Shader Converter installed, repeat
the first test with `PORT_SHADER_COMPILER=msc` and a working converter.
That process supplies a real float input and checks both an ordinary
float target and the linked unsigned target.

M3 Ultra readbacks passed with API and GPU validation. The
[submission test](tests/gpu_native_bindings/r32.rs) covers late changes,
an unrelated owner with identical data, untracked writes, invalid views,
attachment overlap, conflicting and separate roots, a rejected batch
followed by repair, a sparse lookup failure and retirement behind a fence.
