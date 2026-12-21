# Legacy DXBC to Metal

`native_dxbc` is a Rust frontend for a subset of the original SM4.0, SM4.1
and SM5.0 `SHDR`/`SHEX` programs. It builds with or without the `metal`
feature. Translation reads the supplied bytes and root description in memory.
It does no filesystem lookup, host compilation, conversion through DXIL or
cache selection.

## Calling the frontend

```rust
use dxil_metal::{native_dxbc, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc};

fn lower(bytes: &[u8], desc: RootSignatureDesc) -> Result<native_dxbc::Translation, native_dxbc::Error> {
    let root = RootSignature::new_deferred(desc);
    let opts = CompileOptions::default();
    native_dxbc::translate(&CompileRequest::new(bytes, Some(&root), &opts))
}
```

* Pass the complete original container. The stage comes from its version token.
  A supplied `expected_stage` must match. The entry is implicit or `"main"`.
  Keep the original bytes, including `RDEF` and all signature tables, for guest
  reflection and pipeline validation. Backend metadata cannot reconstruct them.
* Compile `Translation.msl` as Metal 4 with safe math and precise floating-point
  functions (disable fast math offline). The host owns deployment target, GPU
  family, library creation and cache identity. Record `ShaderProducer::NativeDxbc`.
  Select `reflection.function_name` exactly. It defaults to `port_dxbc_main` and
  accepts an ASCII identifier override in `metal_function_name`. Each standalone
  translation is a separate source unit. Generated comments identify bytecode
  word offsets. Guest debug records stay in the original container.
* `reflection` is a `ShaderReflection` with real stage information, no function
  constants and empty `json`. Do not run MSC stage-in synthesis, function
  specialization or auxiliary DXILConv reflection probes on this path. Check
  D3D11 eager-compile availability probes as well when selecting strict native.
  `inputs` and `outputs` retain semantic indices, signature widths, raw
  read/write masks, active declarations and interpolation. The low four bits of
  an output read/write mask indicate lanes **never** written.
* Only `Error::Unsupported` makes `is_unsupported()` true. A caller with an
  explicit compatibility policy can choose a reference then. Propagate
  `Error::Invalid` and Metal compilation/link failures. Diagnostics include the
  program word and opcode for instruction failures. The reader checks the
  container, any nonzero checksum, all instruction lengths, declarations,
  register use and supported structured flow. It accepts an all-zero digest.
  This is a subset decoder. It does not validate the operands of every
  unsupported opcode or prove that all dynamically executed paths are defined.

## Resource contract

Keep heap slots 0 and 1 reserved. These register-based shaders access resources
via the root image at Metal buffer 2 on each consuming stage. Pass the same
padded layout as `RootSignature::layout()`. Register space is zero. Stage
visibility matters, including when graphics tables reuse the same register.
The default ignores embedded `RTS0`. With `ignore_embedded_root_signature=false`
the frontend honors it and checks agreement with any supplied signature.

`bindings` describes potentially accessed logical slots, their view kind,
conservative `read`/`write` facts and exact locations. Every `offset` is in
bytes from the root image start.

| `Location` | Contents |
| --- | --- |
| `Table { offset, index }` | GPU address at `offset`, then element `index` of a `runtime::DescriptorTableEntry` array (24 bytes per record) |
| `StaticSampler { offset, index }` | Same indirection, in declaration order |
| `RootDescriptor { offset }` | GPU address of CBV, raw or structured buffer data |
| `Constants { offset, words }` | Inline 32-bit words, including partial final vectors |
| `Linear { offset }` | The descriptor itself. Used only without an effective root signature. The caller must pack these records in the reported order (class then register). |

For tables, `reflection.resources[].top_level_offset` points to the **table
pointer**. Resolve its element using `bindings` or the original root layout.
Keep pointed-to allocations resident and preserve synchronization. If a cache
or renderer only retains `ShaderReflection`, use conservative resource tracking
where detailed access facts are unavailable. Empty MSC JSON says nothing about
which descriptors are safe to skip.

* Table CBVs and raw/structured buffers carry byte counts. Root descriptors
  have no bound in the ABI. Their backing allocations and accesses must be
  valid. `bufinfo` requiring a root descriptor length is unsupported.
* Native typed buffers use the texture ID, width and alignment offset in
  elements. The software path takes the already adjusted data pointer,
  byte count, `SwTypedFormat` and component mapping. Only bind legal views
  compatible with the declaration and Metal access mode. The runtime owns
  view validation and default D3D11 sampler materialization. A zero descriptor
  returns zero or drops writes. A real out-of-range view still supplies format
  defaults for absent components.
* For texture SRVs the minimum LOD in metadata must be relative to the **view**.
  The existing descriptor has no base mip. If the runtime records a
  resource-relative `ResourceMinLODClamp` and both that and `MostDetailedMip`
  are nonzero, rebase the clamp for native use or decline that binding. The
  frontend cannot infer the base mip. The sampler record carries its bias,
  including for explicit-LOD sampling. Check sampler and view clamp compatibility
  when both limit the accessible range.

## Stage contracts

Compute exposes the declared `threadgroup_size`. Dispatch complete groups of
that shape. Grid, group, local and flattened local IDs use Metal built-ins.

For raster graphics, link compatible native stages together.
`validate_pair(vs, ps)` checks ordinary varying names, scalar types, widths and written lanes.
The renderer must validate both original signatures, system semantics, IA
layout, render targets and pipeline options.

* `StageInfo::Vertex.inputs` contains only declared IA semantics. Match name
  plus decimal index case-insensitively, such as `POSITION0`. Attribute `n`
  (0 through 19) uses `[[attribute(11 + n)]]`. Use dynamic stride at Metal
  buffer `6 + D3D slot` for slots 0 through 23. Reject missing inputs.
  Vertex and instance IDs subtract the corresponding Metal base as unsigned
  values. These wrappers leave buffers 4 and 5 unused and `needs_draw_params`
  false.
* `SV_Position` maps to `[[position]]`. Ordinary varyings use the full typed
  semantic width, including when several semantics share a register. For
  example, `TEXCOORD0` maps to `[[user(pf_texcoord_0)]]`. The pixel stage sets
  interpolation, with flat integer varyings. It also handles front face,
  primitive ID and sample index inputs in the supported declarations.
* `SV_TargetN` maps to `[[color(N)]]`. Fragment reflection counts declared
  targets, records the integer target bit mask and flags discard instructions.
  Plain `SV_Depth`, early depth and a compile-time sample mask are supported.
  Validate target format compatibility and decline dual-source or feedback
  pipelines requiring additional lowering.

### Vertex and geometry register bodies

Use `native_dxbc::registers::decode(req)` for a caller-owned wrapper. Its
`Program` exposes `stage()`, `inputs()`, `outputs()`, `bindings()`,
`optimizations()` and `geometry()`. Geometry metadata gives the D3D input
primitive, vertex count, output topology and maximum emitted vertices.

`program.emit(init, on_return, on_emit, on_cut)` returns a `Source` with
`prelude` and `body` strings. Include `<metal_stdlib>` once. Put each prelude and containing
function in a separate namespace when composing stages. Supply
`constant uint *root` for bound resources. The hooks are trusted MSL statements.
Initialize the declared lanes of `uint4 vN` or `uint4 vN[vertex]` with raw
register bits. The return hook must transfer control. Snapshot `uint4 oN` at
vertex return or each geometry emit, and end strips on cuts. Empty required
hooks fail. Only one GS instance, stream zero and static primitive indexing
are supported. The caller owns primitive assembly, output limits, system
semantics, linkage and reflection. See `linked_register_body_events` in the
[Metal tests](../../tests/native_dxbc/gpu.rs). Standalone `translate` declines GS.

## Lowering and limits

The decoder follows Microsoft's
[token format](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/Support/d3d12TokenizedProgramFormat.hpp)
and the [D3D11 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm),
especially sections 3, 5, 7.18 and 22. Operations interpret typeless register bits
according to their operand types. They capture sources before masked writes,
including dual destinations. The emitter implements common float, integer,
bit, conversion and move instructions, structured branches, switches, loops
and conditional exits. It handles immediate constant data and temporary-based
relative constant indexing. See [alu.rs](alu.rs) and [ir.rs](ir.rs) for the
accepted encodings.

[optimize.rs](optimize.rs) folds exact integer lanes, removes overwritten pure
temporary writes, reuses repeated constant-buffer vector reads and proves ranges for
[programmable gather offsets](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/gather4-po--sm5---asm-).
The latter need signed low-six-bit values in the narrower
[Metal](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
range of -8 to 7. Unknown or out-of-range offsets fail translation. Facts are
invalidated at control-flow boundaries and after writes to the affected lanes.
Static constant reads are shared only within one uninterrupted arithmetic
sequence. A read stays at its first use, before swizzles and modifiers.
Relative addresses never qualify. Memory operations, control flow and geometry
events end the sequence. The optimizer preserves floating-point evaluation order.
`Translation.optimizations` counts these transformations. The downstream Metal
compiler also optimizes generated MSL. The counters do not measure speed.

Supported memory operations include raw, structured and typed buffers,
compute, vertex and fragment structured UAV counters (`dcl_uav_structured_opc`,
`imm_atomic_alloc`, `imm_atomic_consume`, guarded by `simd_is_helper_thread()`
in fragment shaders; excluding linked pre-raster GS/HS/DS stages, root
descriptors, and 256-byte NVAPI-ambiguous strides), 2D and 2D-array textures,
cube SRVs, float sampling (including level, bias and gradients), depth
comparison sampling and gather (`sample_c`, `sample_c_lz`, `gather4_c`,
`gather4_po_c` on separate `depth*` views, including D32S8), gather, loads,
stores, size queries, and indexable temporary arrays (`dcl_indexableTemp` `x#`).
Group-shared memory and raw/structured UAVs support all SM5 integer atomics
(`atomic_*` and value-returning `imm_atomic_*`, including signed min/max and
strong compare-exchange CAS loops; aliasing raw/structured buffers are promoted
to `device atomic_uint*`), and compute shaders support all valid `sync`
barrier/fence scopes (`_t`, `_g`, `_ugroup`, `_uglobal`). Fine derivatives
(`deriv_rtx_fine`, `deriv_rty_fine`) lower to `dfdx`/`dfdy`. A same-thread
texture fence orders writes to a read/write view. Keep the runtime's
inter-dispatch barriers.

SM 5.0 hull and domain shaders (plus legacy VS/GS tessellation stages) are
supported when linked through `native_dxil::tessellation` across both `Full`
and compact/multi-patch compact layouts. Non-counter UAVs are permitted in HS
and DS (UAV counters in linked tessellation stages and UAVs in linked VS/GS
remain rejected).

Examples outside this subset include SM5.1 register spaces, standalone hull,
domain and geometry stages outside the tessellation/geometry linkers, dynamic
descriptor selection, interfaces, double and minimum precision, mixing
comparison and ordinary access on the same texture/sampler, typed/texture
atomics, MSAA texture operations, cube arrays and volume textures, and
256-byte or pre-raster/root-descriptor UAV counters. Coarse derivatives use the
first active quad lane. Filter precision, divergent derivatives, exceptional
floating-point cases, sampler state combinations and every software view format
have not all been checked against other implementations.

## Reproduction

From the repository root on Apple Silicon, use an isolated target and cache.
The portable run exercises the frontend without the Metal feature. The default
integration suite also executes native readbacks on macOS. Check for a device
name in its output. Ordinary GPU tests print `SKIP` if no device exists.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/out/dxbc-test/shaders" PORT_PSO_CACHE="$PWD/out/dxbc-test/pso"
export PORT_SHADER_CACHE_FALLBACK=0
cargo test -p dxil-metal --target aarch64-apple-darwin --no-default-features \
  --lib --test native_dxbc -- --test-threads=1
cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxbc \
  -- --test-threads=1 --nocapture
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-apple-ios; do
  cargo check -p dxil-metal --lib --target "$target"
  cargo check -p dxil-metal --lib --target "$target" --no-default-features
done
```

Within `--test native_dxbc`, only the explicit differential test requires
DXILConv and MSC. It checks the reference producer and compares physical
results to CPU expectations. The optional manifest test reads local portable
PSO manifest directories, translates
original shaders against their deferred roots and creates Metal pipelines.
It reports unsupported pairs. Its graphics links exercise input layouts,
attachment formats and sample counts. They omit blend, depth state, draw
contents and actual game execution.

```sh
PORT_SHADER_COMPILER=msc cargo test -p dxil-metal --target aarch64-apple-darwin \
  --test native_dxbc -- differential_guest --ignored --test-threads=1 --nocapture
PORT_DXBC_PSO_MANIFEST=/path/to/ShaderCache/pso/pso_manifest:/another/pso_manifest \
  cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxbc \
  -- captured_shader_pipelines --ignored --test-threads=1 --nocapture
```

On an M3 Ultra with Metal API validation, the fixtures reproduced four signed
project D3D11 guest containers. The tests compared 64-element compute results
and 8 by 8 render outputs against CPU expectations and MSC, including all six
cube face centers and three array slices. They exercised grouped buffers and
gather and checked additional native cases including nonzero base IDs, static
samplers, arithmetic, null and shifted views, and linked register events.
The explicit-LOD test checks four combinations of sampler bias and view clamp.
The ordinary native suite also ran with an empty home and unavailable converter
paths. The dynamic loader trace contained neither converter library. This
checks direct frontend independence. Cache replay needs its own verification.

Across two local portable captures there were 33 distinct legacy bytecodes
and 34 shader/root pairs.
Standalone translation compiled 8 compute, 6 vertex and 19 pixel pairs and
declined one geometry pair. Metal created 8 compute pipelines and linked 70
graphics recipes. The offline Metal 4 compiler also accepted all 33 translated
sources for macOS and iOS. Only macOS ran on hardware. The frontend reused
118 constant-vector reads and proved
five programmable gather offsets. The captures exercised no integer folds or
eliminated arithmetic instructions. The synthetic tests exercise both. The
counts are evidence for those inputs only.

Separate local readbacks used the original bytecode and roots with synthetic
resources. One SM4 vertex shader paired with five captured pixel shaders used
the captured input layout, static sampler and RGBA8 target format. With blending
disabled, native and reference outputs each matched the CPU on all 20,480
pixels (five 64 by 64 targets). Four inputs to a captured compute shader
produced 256 words matching both the reference and an independent CPU
calculation. A kernel wrapper around the captured geometry body emitted three
expected records. Compute and geometry guards stayed intact. These
capture-specific probes are local experiments. The checked-in manifest test
needs no capture-specific code and stops at pipeline creation.

**Known differential mismatch.** Repeat the reference command with
`PORT_DXBC_COMPARE_SHIFTED=1` to include a nonzero texture-buffer alignment
offset. With a 65-element RGBA32Float view and offset one, native hardware
and software paths wrote elements 1 through 64 and preserved both guards.
The software reference agreed. The hardware-view reference wrote 0 through
63, changing the leading guard, and this opt-in assertion failed on the test
host. Keep the CPU expectation and investigate the reference path separately.
The ordinary native test always checks the shifted case.
