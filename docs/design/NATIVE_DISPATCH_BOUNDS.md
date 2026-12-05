# Fixed image use in a direct compute dispatch

A shader can select a different fixed texture for each value of a dispatch
thread coordinate. The native D3D12 renderer can leave a slot out of a
private table when **no invocation of this dispatch can use that slot**.
The decision is local to one argument of one recorded dispatch. The original
shader, heap, comparison rules and compiler policy stay unchanged.

For example, let a shader use `numthreads(2, 1, 2)` and switch on
`SV_DispatchThreadID.z`. One Z group launches coordinates 0 and 1. A read
confined to case 2 cannot run. Two Z groups can execute that read. A query
after the switch can run in either dispatch, even if a different use of its
handle is confined to case 5.

## What the compiler proves

[Dispatch](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-dispatch)
supplies group counts. On each axis the possible
[dispatch thread IDs](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sv-dispatchthreadid)
start at zero and end just before the group count times the threads per group.
The query accepts actual counts in 1 through 65535, checked products and the
exact threadgroup declared by the original compute program.

`native_dxil::DispatchUses` verifies the original DXIL with its root
signature. It recognizes an unchanged component of
[DXIL ThreadId, opcode 93](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
as a switch selector. Each axis gets an independent lower bound.

* A case edge contributes its unsigned label. Under the
  [LLVM switch rules](https://releases.llvm.org/3.7.1/docs/LangRef.html#switch-instruction)
  the default contributes the smallest unsigned value missing from the
  labels. Multiple edges can reach the same block.
* Unknown selectors, other axes and ordinary branches keep every possible
  successor. They add no bound. The query never reads CPU copies of shader
  data to choose a path.
* A path requires at least the largest bound along it. A priority queue
  takes the smallest such bound over all paths to each block, including
  loops. Infeasible paths can weaken this result safely.
* Handle creation and annotation are symbolic in this translator. Every
  consuming instruction counts, including repeated reads, dimension
  queries and uses after a join. The minimum over those uses must exclude
  the whole dispatch on at least one axis. A second range covering the same
  root entry prevents the proof.

The query checks both the source and the normal optimized graph. It requires
the same fixed argument in both, takes the weaker bound on each axis, and
checks the complete compiled binding plan before using row numbers. Translation
and reconstruction share the final sampler links. In particular, an empty
list of ordinary sample operands on a gather is distinct from a missing
list. The PSO retains the proof with its exact shader and Metal pipeline.
Cache hits rebuild it from the original request. No serialized reachability
bit, new shader format, library specialization or runtime compiler is needed.

## What the queue still checks

The renderer limits the exception to fixed, read-only, ordinary Texture2D
table SRVs. Indirect and predicated commands get no exclusion. Stages with
separate indexed, mip or conditional dispatch guards stay on their existing
paths. Samplers, constants, outputs and other independent accesses retain
their checks. A required texture containing a buffer address fails before
its byte count could be interpreted as a minimum LOD.

Under the live registry lock, submission checks the final heap, class,
bytes, creation status and generations. A mismatched typed buffer needs an
exact tracked SRV write, a live checked view, its complete physical range,
alias checks and ownership through completion. A failed write cannot become
a hole. Zero bytes in a managed slot can be omitted when excluded. A required
fixed image on this path needs a compatible explicit write to use a null.
A second table base or direct heap access to an excluded zero cannot acquire
a null from those bytes.

Only affected root tables need private copies. The queue copies the ordinary
entries and leaves a gap for the excluded physical write in a fresh range of a
[Metal buffer](https://developer.apple.com/documentation/metal/mtldevice/makebuffer%28length%3Aoptions%3A%29?language=objc).
This also keeps an incompatible object out of speculative descriptor fetches.
A different argument can still read the original typed buffer after its own
checks. Retrying the same recording resolves the new final writes and restores
the original pointers when no private copy is needed.

Applications remain responsible for the
[D3D binding tier and null descriptor rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html)
and [descriptor lifetime promises](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
Excluding a read does not establish that a particular application initialized
all required descriptors or respected static descriptor rules. If the shader
has an `undef` input on the default edge, an unreachable default cannot
contribute it to this dispatch. A reachable edge still needs the ordinary
definedness analysis. Matching bytes alone cannot establish a unique result
where the source permits several. For example, distinguish an unreachable
`undef` edge from a reachable normalization of a zero-length vector.
[Direct3D floating-point rules](https://learn.microsoft.com/en-us/windows/win32/direct3d11/floating-point-rules)
and the [DXIL precise qualifier](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#precise-qualifier)
matter independently of resource reachability.

## Reference capture and replay

Use the existing [dispatch recorder](../../crates/d3d12-replay/README.md).
Supply a fresh private output file and a full portable compute recipe key.
These settings apply to the recording process from startup.

```sh
export PORT_SHADER_COMPILER=msc
export PORT_D3D12_DISPATCH_CAPTURE="$file"
export PORT_D3D12_DISPATCH_RECIPE="$recipe"
export PORT_D3D12_DISPATCH_GROUPS=4,4,1
export PORT_D3D12_DISPATCH_INDEX=0
unset PORT_D3D12_DISPATCH_TEXTURE_SUBSET PORT_D3D12_DISPATCH_TRIGGER
```

Choose the real grid for the dispatch. The occurrence is zero-based after
recipe and grid filtering. Only direct, unpredicated work counts. Inspect
the recording log for selection, publication or the first refusal.

PFCDSP v1 retains whole allocation images and relocated original entries.
An excluded typed buffer keeps the existing buffer record with its D3D
creation fields and physical view. The wire format clears unused union
words and padding. Writes through a captured UAV to that
allocation, overlapping placements and changed buffer postimages are
rejected. A tracked explicit null keeps its original description. Descriptor
tag 12 represents an observed all-zero 24-byte entry. Its flag distinguishes
known untouched storage from unknown provenance. Tag 13 preserves an
explicit null for a 2D array, volume, cube, cube array, or a supported
2D description of a different numeric type. Neither tag
grants permission to read an incompatible entry.
Older readers reject unfamiliar tags. The recorder rechecks descriptor
provenance even if a later write has identical bytes.

Only replay trusted files. They contain executable Metal libraries.
Validation reconstructs the proof from the original DXIL, root, threadgroup,
grid and each relocation on capture, decode and execution. Ordinary replay
can use the exact recorded compatible kernel. Native replay requires the
exact strict artifact for the same request, including on cache hits. It
recreates managed writes and applies the live queue checks. The same rules
apply when alternating timed variants. Other libraries and linear remapping
cannot use the exclusion. Independent restrictions such as guarded array
replay still apply.

```sh
"$replay" --dispatch "$file" --inspect
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  "$replay" --dispatch "$file" --native --json
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$native_namespace" \
  "$replay" --dispatch "$file" --native --json
```

Use the same private shader cache and the exact native namespace in the
second process. Repeat with an empty cache and fallback disabled to check
that the miss fails. Inspect both comparisons and the changed byte count.
Replay compares every retained byte, including untouched resources.

## Reproducible controls

The authored `dispatch_axis`, `dispatch_axis_alias` and `dispatch_axis_samples`
HLSL files under `crates/dxil-metal/tests/fixtures` include their DXC commands.
Run the following tests from the repository root on a Metal 4 Mac with the
offline Metal compiler. The final test also requires Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_CACHE="$PWD/out/axis/shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/out/axis/psos"
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
target=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$target" -- native_dxil::dispatch --test-threads=1
cargo test --locked -p dxil-metal --test dispatch_axis --target "$target" -- --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target" -- \
  axis::dispatch_axis_submission --exact --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target" -- \
  axis::replay::original_writes --exact --ignored --test-threads=1 --nocapture
```

Check for actual GPU readbacks and clean validation diagnostics. The renderer
fixture exercises separate X, Y and Z limits, a slot shared by two tables
and a direct heap read, and a packed texture with a shared gather and sample
state. It also checks larger grids, stale and copied writes, alias rejection,
retries, queue lifetime, indirect work and fresh loose and sealed cache
processes. The capture fixture compares all postimages with the recorded
and native kernels, alternates timed variants, and requires an empty cache
to reject the same request.
