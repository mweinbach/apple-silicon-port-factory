# GPU-selected reads in native draws

Native DXIL can keep a sparse managed SRV table when the compiler checks every
consumer of a selected range. Binding tag 15 records the participating stage
and repeats the raw and Texture2D links. Older entries keep their original
admission rules. Tag 11 is specific to compute.

## Recording and execution

The renderer copies the recorded root twice. The bound template tags one
aligned table pointer per participating stage. These tags point at a private
array of directories for pre-raster and pixel reads. The shader recovers the
original image for all ordinary tables and root descriptors, including other
uses of a selected table. Inline constants always come from the bound image.
ExecuteIndirect can therefore patch different words in each expanded command
without changing the expander or guessing any selector on the CPU. A tag in a
table consumed by an unaware stage is rejected.

Admission occurs under the live registry lock. Each ordinary input and
descriptor retains its existing validation, including sampler publication and
attachment ranges. Managed reads reuse the compute directory rules for typed
explicit nulls, live views, heap generation and conflicting buffer or texture
access. The compiler proves the common table end and rebasing. Each executed
instruction checks its own absolute register bounds before forming a pointer.
Only a compatible explicit null can select the null record. The remaining
holes and rejected views fail on use. Unmanaged tables require complete
ordinary admission.

## Reuse during submission

The [queue](src/metal/native/indexed/cache.rs) keeps a bounded set of
recent managed ranges while it holds the registry read lock for one
submission attempt. Draws and dispatches in different lists can share
immutable pages. Each use must resolve the same pinned heap generation
and physical interval, match the view checks and see the same texture
pool chunks. The queue checks each tracked destination against its final
bytes and creation result. Copies with the same generation, bytes and
applicable view checks can then share the live publication check. A
retry starts over.

Before looking up a texture range, the queue resolves every original
[sampler link](src/metal/native/packed_filter.rs) against the current
operation. Each image row adds restrictions from its first register to
the common end of the range. The key records the relative slots where
the cumulative checks or fault reasons change. Equal starts preserve
the original order when choosing the first reason. Shader-local sampler
row numbers and redundant boundaries can differ between consumers.
Within one scan, the index of the applicable checks also distinguishes
copies of a publication on opposite sides of a change.

Each operation supplies its own ordinary accesses. When the conflicting
spans change, the queue checks every candidate view again, including
previously excluded views. It can keep the packed pages if the resulting
mask is identical. Shader keys, register numbers, table offsets, roots
and fault words belong to the consumer. Resource contents and GPU
ordering still follow the commands, including writes read by later draws.

The queue pins admitted owners and checks whole
[placed allocations](src/metal/native/registry/placement.rs) in first-slot
order. A successful storage access consumes any earlier alias permissions
for those bytes. Until another [aliasing barrier](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#advanced-model),
the same set remains active. The queue retains it for simultaneous checks
against later operands. After a barrier it applies the ordered checks
again, even for identical pages. Memoryless attachments still participate
in overlap checks. Incomplete operations retain the conservative check
at every binding.

The backing objects, private images and GPU reports survive the recording.
A draw error is sticky across all commands in an indirect operation.
The queue observes it through ordered
completion or synchronous feedback. A report identifies a denied register.
If multiple invocations fail, their order is unspecified.
A zero count, culling or early tests can leave a stage completely idle.
An empty report proves no execution count. An unsuccessful submission can
have earlier writes, including depth updates from forced early tests.

## Participating lanes

Metal requires a void vertex function for buffer writes. A read-only vertex
entry can therefore use sparse raw SRVs only when the compiler proves a
repeatable sequence of checked reads. Selectors and branches that change
the sequence must come from exact integer inputs and computations. Paths
that rejoin before the next check may still compute ordinary floating
outputs. Loops, selectors that depend on input-layout fetches, unproved
values and effects stay outside this vertex proof.

The offline library also contains a mesh entry that emits zero primitives.
It checks the same registers using the original integer operations, with
loads and branches restricted to their dependencies. It reads the effective
GPU arguments, patched root and, where needed, the submitted index view.
Zero work and strip cuts perform no lookups. An axis independent of vertex
or instance ID only needs one check. The compiler can therefore check a
draw-uniform trace once for a list, even with a large index buffer. Repeated
indices can repeat immutable checks. All submitted non-cut vertices are
eligible, including incomplete primitives. Direct3D allows partial work
to be discarded early or late in the pipeline. See the [functional
specification on assembly, vertex invocation and statistics](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).

The rasterizing draw retains the full vertex program and the original
arguments. [Intra-pass barriers](https://developer.apple.com/documentation/metal/mtl4commandencoder/barrier%28afterencoderstages%3Abeforeencoderstages%3Avisibilityoptions%3A%29)
order its reads of the report. A failed vertex check clips the affected
draw, and the rasterizing entry still checks each lookup before
dereferencing it. Both passes share the active visibility slot. Only the
rasterizing draw produces samples. Indirect vertex checks use the existing
per-command expansion, preserving GPU count, predication and root patches.

The extra device pipeline is a required archive key even with lazy ICB
creation. Existing libraries with a void vertex companion keep their original
encoder path. On the tested device a rasterization-disabled vertex pipeline
can be created but misses strict archive lookup after reopening. Such a miss
remains an error. Rebuild from the original input for the mesh companion.

Mesh admission requires independent invocations up to cooperative export.
A failed lookup exits the invocation body, marks the group and still reaches
the export barrier. The group publishes no primitives on failure.

Pixel helpers cannot publish stores. While another derivative can still
need a neighbor, all lanes stay at the quad vote, including parked lanes
and lanes discarded by the source. A covered peer can report a denied
selector. This conservatively checks reached helper inputs through the last
possible derivative, including every iteration of an enclosing loop. At the
last widened selection, helpers still supply their actual coordinates for
each elected pair. Their own unobservable results need no selection. Later
independent checks use the invoking lane. A skipped branch never dereferences
its selector. Independent shader effects still require ordinary admission.

These rules follow the [Metal Shading Language specification, sections
5.11, 6.10 and 6.11](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
and [Direct3D resource binding and divergent indexing](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#shader-derivatives-and-divergent-indexing).
The existing [fragment gradient rules](../dxil-metal/src/native_dxil/FRAGMENT_GRADIENTS.md)
still apply. Direct interpolants can provide the real missing-neighbor
coordinates. A temporary on a partial quad can have an unspecified gradient.
Unmarked divergent descriptor indices also lack a portable result guarantee.
Successful device execution does not establish a unique reference value
for those cases.

## Physical checks

Use private empty shader and pipeline caches. The authored source records
the DXC commands in `indexed_draw.hlsl`. The focused test exercises dynamic
managed tables, different commands in one indirect operation, late writes,
helper derivatives, GPU copies into argument and index buffers, strip cuts,
occlusion and fault delivery before a fence signal on a Metal 4 device.
It also changes the attachment between draws, rejects feedback and checks
a read of the previous draw's pixels after a transition.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 \
MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 \
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_native_bindings -- indexed_draw::physical --ignored --exact \
  --test-threads=1 --nocapture
```

Repeat with GPU instrumentation disabled, `PORT_EI_ICB=1` and
`PORT_ENC_STATS=1` to check which indirect draws actually used an ICB.
The `native_descriptor_submission` test also runs the draws in fresh loose
and sealed cache-only processes.

For the device archive, keep API validation on and GPU instrumentation off.
The following check reopens both eager and lazy variants. It omits the
companion from a second archive, requires a strict miss, repairs the single
missing pipeline and verifies strict hits after reopening.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=0 \
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib \
  -- requires_the_vertex_check --ignored --test-threads=1 --nocapture
```
