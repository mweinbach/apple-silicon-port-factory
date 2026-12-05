# DXIL descriptor selection

The shared importer checks the register class, space, inclusive bounds, PSV
declarations when present, handle signatures and annotations. The metadata
count distinguishes a finite range ending at UINT_MAX from an unbounded one. SM 6.6 direct
access also needs the corresponding shader feature and global root flag.
Custom stage importers must perform the same profile checks. Stage wrappers
using the shared body must include `arrays::parameters(plan)` or decline direct
access. The regular compute and vertex/pixel wrappers include these arguments.

## Addressing

Both declared handle encodings take an absolute logical register. A declaration
must fit one visible, contiguous table range of its class and space. An unbounded
declaration can have a finite root range. Explicit table offsets can alias.
APPEND requires a representable end to the preceding range.
See [Microsoft's HLSL resource binding rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl)
and [root signature syntax](https://learn.microsoft.com/en-us/windows/win32/direct3d12/specifying-root-signatures-in-hlsl).

The root image stays at Metal buffer 2. A table pointer there addresses
24-byte entries. Direct resource and sampler heaps use the same entries at
buffers 0 and 1 respectively. Direct handles get their view type from the
[DXIL resource annotation](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilResourceProperties.h).
A direct selection has no reflected root parameter. Its access record uses
`Binding::Heap` and both register fields are `u32::MAX`. Use the binding
kind to identify a direct selection. A finite table can include register
4294967295. In the `native_bindings` JSON from `shader-convert` and
`shader-inspect`, direct selections have null register and space, while
table selections retain their logical numbers.

A handle retains its SSA index until the resource operation. Each lane uses
its own value. There is no broadcast, guessed slot, CPU snapshot or shader
clamp. Only the address calculation widens to 64 bits after DXIL arithmetic.
An out-of-range descriptor index remains outside the D3D contract. A valid
slot can contain a null resource. The supported null buffer and color texture
reads return zero and stores do nothing. A sampler needs a real state.

## Submission contract

Use `Translation.access`, also persisted as `NativeBindings::Dxil`. The
internal handle map indexes these records. Several selections can share a
declaration, and root reflection alone cannot enumerate accesses. The
binding codec reads the original singleton records conservatively. Tag 3
adds selections and tag 4 also carries comparison and gradient requirements.
Tag 5 carries UAV counters and device coherence. Tag 6 includes those fields
and an optional `root_index` on each access. Only stages with at least one
such proof need tag 6. Older records keep their conservative intervals.

* A constant selection names exactly one slot. For a dynamic selection,
  `register` and the binding index identify the first possible register and
  slot. The importer retains the original declaration bound separately.
  `count` covers the conservative interval for this selection. Masks and
  remainders can prove a finite span even in an unbounded declaration.
  Possible wrap or a cyclic dependency can widen it. Holes remain candidates.
* `index_value` is a local SSA number for diagnostics. `nonuniform` retains
  the DXIL permission for lanes to differ. Even a wave-uniform selection can
  change across waves, iterations and dispatches.
* `root_index` is independent of uniformity. The verifier can follow an
  integer extract from a constant row of an inline CBV through logical right
  shifts, masks and a final wrapping add or subtract. The CLI reports the byte
  offset as `root_offset_bytes`. The result of
  `((word >> shift) & mask).wrapping_add(add)` is the absolute DXIL register
  or direct heap index. Only call `select_root_word(offset, word)` with the
  initialized, immutable word from this command's visible global root.
  It checks the original interval and rebases the table slot exactly once.
  Keep the full stage for alias decisions. The shader still executes its own
  index expression. GPU addresses, table CBVs, mutable words and local ray
  records cannot supply this proof.
  D3D command recording tracks explicit writes, including writes of zero.
  It declines an uninitialized selector. For a word covered by an indirect
  GPU patch it keeps the original interval and requires every candidate to
  pass. It never uses a CPU mirror of the indirect arguments. A patch to a
  different word leaves the selector intact.
  In native and mixed processes the recorder applies the
  [D3D indirect root reset](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing)
  after successful encoding. Subsequent commands see zero in the patched
  words, including when the next pipeline uses a different compiler.
* `flags` preserves the original range or root descriptor flags, expanding
  [version 1.0 defaults](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
  Apply class-specific defaults to omitted data flags in later versions.
  [Direct heaps](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html)
  require both descriptor and data volatility. Resolve volatile slots after
  permitted updates, with lifetime and ordering through GPU completion.
* At the final table pointer, pass the **remaining** slot count to
  `ResourceAccess::descriptor_range`. For a direct heap pass the heap length.
  It rejects `count == None` and any finite interval that does not fit in
  full. Scanning every live slot cannot prove that a shader index read from
  mutable GPU data stays inside that heap. The `descriptor_bounds.hlsl`
  fixture exercises an unrestricted word, a large masked interval and a
  two-slot interval ending at the highest register. A standalone test can
  supply independently checked inputs. Ordinary submission has no such proof.
* For each admitted interval, establish the actual heap identity,
  view dimensions, numeric format, stride, size, sampling and device
  capabilities in addition to checking the slot encoding with `check_descriptor`.
  Root addresses have no slot and require separate checks.
  A stale or mixed heap whose possible views cannot all be established must
  block use of the native result. Never infer an index from a prior frame.
* A `comparison` sampler requires a live comparison filter and matching
  predicate. Its texture requires an identity-mapped Depth32Float view.
  Check those properties for every candidate, including table and direct
  samplers in the same heap. Older `zero_bias` rows still require zero in
  the final slot. Current gradients carry an explicit
  [sampler LOD contract](../../../../d3d12-metal/NATIVE_SAMPLER_LOD.md).
* Union read, write, atomic, sampling and texel access across overlapping
  selections and actual resource aliases. Retain residency and barriers.
  For ordinary UAV textures and hardware typed buffer views, `needs_texture_read_write(&stage_access)`
  indicates where Metal requires read/write support. The emitter fences
  ordinary stores that another UAV handle may read. Interlocked R32 textures
  require read/write mode even without a separate load. For every non-null
  atomic texture candidate, use `check_atomic_texture` with actual creation
  usage. Exclude overlapping atomic and ordinary texture accesses through
  distinct selections unless independently proven safe. The same applies
  to cross-class or incompatible views.

Array selection inherits the supported operations for the selected kind.
Inline ray queries can select an acceleration structure SRV through a
root address, a table or a direct resource heap. Direct scene handles need
the exact annotation, the ray and heap features, and the same live scene
checks. The importer declines split declarations, arrays of inline
arguments or static samplers, opaque handle phi/select and unsupported
annotation flags. Select the integer index before creating a handle when
authoring a shader. Fragment `Sample` and `SampleBias` can carry the nonuniform
bit when the convergence check proves that the site and both selectors
stay uniform across the quad. Otherwise the null test can split the quad
and the compiler declines. Fragment gather still declines nonuniform handles.
Translation and library creation alone give no dispatch admission.

## Reproduction

From the repository root on macOS with Xcode Metal tools, use a private cache
and serial tests. The fixture HLSL headers give the DXC commands. The GPU
comparison also needs the compatibility converter. It compares full buffers
and textures against CPU values, including untouched guards. The native runs
add null and short views and both runs change volatile slots after encoding.
The cache-only test uses fresh pipelines to load the persisted libraries
and descriptor records for color and depth sampling. It checks the same
CPU results and requires zero shader compiles during playback. The depth
case changes a mip view and both table and heap samplers before submission.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/out/descriptor-tests/shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/out/descriptor-tests/pso"
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::arrays native_dxil::tests::selections wire::bindings --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  compile_descriptor_libraries descriptor_requirements_survive_cache_only \
  dispatch_descriptor_selections dispatch_descriptor_edge dispatch_descriptor_cache_only \
  compare_descriptor_selections --ignored --test-threads=1
cargo test -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  native_descriptor_submission --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  mixed_root_reset --ignored --test-threads=1 --nocapture
```

`native_descriptor_submission` runs command recording, submission and
cache-only replay. Its `descriptor_root.hlsl` case combines a nonzero table base, an unbounded range,
a two-slot sampler heap and a wrapping UAV index. It changes selected views
after recording, exercises partial GPU patches, and checks all output words.
The mixed test also needs the compatibility converter. It uses two portable
recipes for the same shader, switches producers in both orders without
rebinding the root, and repeats the checks in a fresh cache-only process.

For a read-only portable recipe collection, set `PORT_NATIVE_DXIL_MANIFEST`
to the directory containing `records.p2m` and `blobs/`. The first test below
selects original compute recipes with a PSV array or direct heap feature,
counts explicit declines and creates Metal 4 pipelines. The second executes
one trusted original and requires a separate `PORT_NATIVE_DXIL_CASE` directory.

```sh
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  compile_indexed_manifest --ignored --nocapture --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  compare_indexed_capture --ignored --nocapture --test-threads=1
```

Prepare a case only after checking that its original shader, one threadgroup
and supplied data form a defined dispatch. Keep the case outside version
control. Put the hexadecimal shader blob hash in `shader`. The manifest
must have one matching root signature. Supply little-endian files named
`Srv-SPACE-REGISTER`, `Uav-SPACE-REGISTER` or `Cbv-SPACE-REGISTER` for the
selected logical registers. Provide complete independent expected bytes
in `Uav-SPACE-REGISTER.expected` for each written view, including guards.

The replay helper covers distinct root buffers and finite physical tables
of raw, structured, constant or RGBA32Float 2D views. Pad CBVs to 256 bytes.
Texture rows are tight and dimensions are the group width and height plus
one guard column and row. For a long read-only range an empty file named
after its first remaining register with suffix `.repeat-tail` explicitly
repeats the preceding descriptor to the range end. The helper checks ordinary
and optimized translation and the converter against the same expected data.
It has no game-specific lookup or default test inputs.
