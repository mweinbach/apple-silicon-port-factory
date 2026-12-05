# Raw vertex reads through a typed buffer view

When a native DXIL vertex shader declares a raw SRV and receives a tracked
`R16G16_SINT` buffer SRV, the renderer can read the underlying words under
the checks below. It logs a warning on the first qualifying group, including
the shader key, register and space. Admission does not establish that a
particular draw takes the branch containing the load.

**This is a source binding mismatch.** A D3D12 raw SRV uses the
[RAW flag](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_buffer_srv_flags)
with `R32_TYPELESS`. The [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§22.3.47 leaves shader access through a raw declaration undefined when
the view lacks RAW. Reading the backing words is a renderer choice for
that case. Matching a genuine raw control gives no Windows parity guarantee.

## Why the existing shader and descriptor work together

[DXIL raw loads](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#rawbufferload)
address bytes. One [R16G16_SINT](https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format)
element occupies exactly four bytes. An Apple
[buffer texture](https://developer.apple.com/documentation/metal/mtlbuffer/maketexture%28descriptor%3Aoffset%3Abytesperrow%3A%29)
shares the underlying storage. For this binding, the
[native word load](../dxil-metal/src/native_dxil/emit.rs) takes the
address and low 32 bits of the byte count from the original 24-byte slot.
It checks each complete word with widened arithmetic and returns zero for
each missing component of a vector at the end. This matches §22.4.10 of
the functional specification for aligned loads through a real raw view
with bounds checking. Some [static descriptor ranges](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html)
leave out-of-bounds access undefined. The control uses a volatile table.
The image ID stays available to typed readers, which still fetch signed
channels. The renderer never edits the slot or infers a guard from buffer
contents.

## Admission

* Only a fixed, singleton, read-only vertex table binding can use this
  path. Indexed directories, root addresses, other stages and atomic
  word loads keep their own checks.
* [View creation](src/metal/native/typed_buffer.rs) verifies an identity
  RG16Sint texture buffer over the exact interval. The parent, GPU address,
  offset, row size, width, format and read usage must agree. The length
  must fit the low word exactly, with only the typed bit above it. Clamped,
  biased, software and remapped views cannot qualify.
* [Submission](src/metal/native/validate.rs) checks the final tracked
  write or copy, all slot bytes, the live generation and permissions,
  and the source of the visible Metal pool ID. An equal address alone
  cannot identify a placed resource. The whole interval counts as a
  read against other uses. The usual
  [placement and lifetime rules](../../docs/design/NATIVE_PLACED_RESOURCES.md)
  apply, including a matching handoff between overlapping owners within
  a submission. Callers still own resource states, descriptor update
  rules and synchronization.

These checks also run on cache hits. Shader generation, cache identity,
the compiler policy and format support queries are unchanged.

## Physical check

The [fixture](tests/fixtures/raw_vertex.hlsl) has two independently
conditional reads. The [draw test](tests/gpu_native_bindings/raw_vertex.rs)
checks the exact words, both halves, edge and guard bytes, signed pixel
reads and unchanged descriptors. It compares a true raw view with the
typed binding over the same nonzero offset. Further cases exercise
rejection and repair, overlapping placements, late writes after queue
preparation and release during a GPU wait.

Run from the repository root with a Metal 4 device and offline Metal tools.
The first run seeds a private cache. The second requires two shader disk hits
and zero conversions. This focused test permits device pipeline creation.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
dir=$(mktemp -d)
export PORT_SHADER_CACHE="$dir/shaders" PORT_PSO_CACHE="$dir/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_COMPILER=native
check_draw() {
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- raw_vertex::physical \
    --exact --ignored --test-threads=1 --nocapture
}
PORT_SHADER_BACKEND=inprocess check_draw
export PORT_SHADER_FINGERPRINT=$(basename "$dir"/shaders/pf2-native-*)
PORT_SHADER_BACKEND=cache-only check_draw
if PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE="$dir/empty" \
    check_draw >"$dir/miss.log" 2>&1
then
  echo "Unexpected success with an empty cache" >&2
  exit 1
fi
grep -F 'precompiled shader cache miss' "$dir/miss.log"
```
