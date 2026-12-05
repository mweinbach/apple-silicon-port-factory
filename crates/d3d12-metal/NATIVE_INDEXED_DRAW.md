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

The backing objects, private images and GPU reports survive the recording.
Within one admission under the registry lock, repeated draws can share
immutable pages when the stage, access, heap, table and conflicting spans
match. Each operation still checks placement history and owns its report.
Every retry rebuilds the inputs from final writes. An error is sticky across
all commands in an indirect operation and is observed through ordered queue
completion or synchronous feedback. Graphics reports signal faults only.
A zero count, culling or early tests can leave a stage completely idle.
An empty report proves no execution count. An unsuccessful submission can
have earlier writes, just as a failed dispatch can.

## Participating lanes

Metal requires a void vertex function for buffer writes. A read-only vertex
entry can therefore use sparse raw SRVs only when the compiler proves a
repeatable sequence of checked reads. Selectors and branches that change
the sequence must come from exact integer inputs and computations. Paths
that rejoin before the next check may still compute ordinary floating
outputs. Loops, dependencies on unproved values and effects stay outside
this vertex proof.

Both entries in the same library use the original body and arguments.
The first runs without rasterization and reports denied selections. The
renderer issues the same draw, including the same GPU count, root patches,
vertex fetches and index offsets, for the rasterizing entry. Vertex barriers
order the report. A failed check clips all vertices, and the real entry
also checks each lookup before dereferencing it. The visibility query stays
bound. Only the rasterizing draw produces samples. The extra device PSO is
part of the recipe's required archive keys even with lazy ICB creation.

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
helper derivatives, and ordered negative controls on a Metal 4 device.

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

Repeat with GPU instrumentation disabled to exercise eligible ICB expansion.
The `native_descriptor_submission` test also runs the draws in fresh loose
and sealed cache-only processes.
