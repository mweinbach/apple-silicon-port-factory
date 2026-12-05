# Diagnosing a native texture overlap

A command can reach the same texture through several shader registers, heap
slots or attachments. Native queue admission checks the visible subresources
together across the linked stages. If two incompatible intervals intersect,
the queue rejects the submission before executing it.

## Reading the error

The existing `native descriptor admission for group containing` text names
the first checked shader in the group. A vertex shader there can accompany
a conflict entirely in the fragment stage. For a same-command texture
overlap, read the two operands **after** the mip, slice and interval report.

* `owner` identifies the retained registration within this process.
  `Generation` distinguishes lifetimes even if an address is reused.
  Two different Metal views can belong to one registration. Overlap of
  distinct placed allocations is checked separately.
* Each reported shader operand gives its stage, shader key, expected resource
  kind and the concrete descriptor slot checked for that interval. For tables,
  the register and space identify the shader binding, the offset counts bytes
  in the root argument image, and the index counts entries from the table
  base. Direct heap indices count entries from the bound heap base.
* `Attachment(0)` through `Attachment(7)` identify color slots.
  `Attachment(8)` denotes writable depth/stencil. A read-only depth/stencil
  input counts as a read. The half-open intervals in the original message
  count slices at the indicated mip.
* A fixed descriptor or a root-selected descriptor identifies one checked
  slot. Neither proves invocation, control flow, texel coordinates, or a
  hardware load. A candidate in a range can be **unselected**. For example,
  an [indirect command](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing)
  that patches a selector can require checking its entire bounded range.
  Reading argument bytes on the CPU while recording cannot prove what a GPU
  producer will supply.
* The sweep reports one incompatible pair. Equal-start intervals can appear
  in either order. Other conflicts can remain. A missing operand proof stays
  unavailable. The diagnostic never guesses a binding from nearby slots.

## Investigating a failure

Compare the guest attachment captured at bind time with the final checked
SRV or UAV. Track descriptor copies and the table base in effect for this
command. [CPU-only target handles](https://learn.microsoft.com/en-us/windows/win32/direct3d12/non-shader-visible-descriptor-heaps)
can be reused after the recording call. Visibility of shader descriptor edits
depends on [root signature volatility](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
[Direct heap selectors](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html)
can also depend on inline root words. Compare the selected views' absolute
mips and slices, including any single-slice reinterpretation.

Under [legacy D3D12 resource state rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-resource-barriers-to-synchronize-resource-states-in-direct3d-12),
a render-target write state excludes a simultaneous shader-resource read
state on the same subresource. Read-only depth can have compatible read
states. [Enhanced barriers](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#single-queue-simultaneous-access)
also impose layout and access restrictions. In the single-queue
simultaneous-access case, concurrent readers must stay outside the region
written by the single writer. A list of possible views alone cannot establish
that the application executed conflicting accesses or prescribe a returned
value. Guarded selection still requires its own proof.

## Sampling a writable color image

There is one bounded compatibility case. The strict native renderer can
give a direct draw a **fresh copy of the image just before that draw**.
The fragment shader reads the copy through a private table. All attachment
writes still go to their original targets. Later invocations of that draw
cannot see earlier invocations' writes through this input. D3D12 supplies
no portable result for simultaneous sampling and rendering to this
ordinary subresource. A warning identifies the first admitted use in the
process. Admission alone says nothing about which fragments executed.

The source must be the exact writable R32_FLOAT target at slot zero,
single sampled, with one 2D slice and mip. The linked fragment output
must include red and the pipeline must allow that write without blending.
Only one fixed sampled float table binding with its original identity
view can use the copy. All checked vertex and fragment accesses must be
read-only shader inputs. Record every candidate on the original image
until both stages have been checked. A second conflicting binding,
another reader that needs the original view, a different placed owner,
a guarded selection without proof, or a UAV gets no such exception.
Predicated and indirect commands also stay outside this case. An indirect
group can contain several draws. One copy before the group would give
later draws stale data.

Recording consults the managed descriptor write history only to decide
whether to encode a copy. Ordinary disjoint draws keep their pass. An
armed draw first drains earlier segments and clears and ends the pass.
Metal [consumer](https://developer.apple.com/documentation/metal/synchronizing-passes-with-consumer-barriers)
and [producer](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
barriers order stores, the full blit, subsequent sampling and reuse of
private storage. The new render pass must load and store its real attachments,
including depth and stencil when present. The renderer declines to arm
this path for pending discards, transient depth substitutions and active
query state that could depend on the pass boundary. These internal
dependencies grant no guest transition or alias permission.

Submission checks the live attachment, descriptors, placement and all
other accesses again. The source ID, tracked publication and registration
must agree. If the final input is disjoint it keeps the ordinary view,
even though the encoded copy still runs. An overlap that first appears
after recording without a copy boundary still fails. Retries rebuild the
private table from the original root and current admitted slots. Only
the private copy's read interval changes physical identity. Copies are
local to one exclusively claimed recording and pinned through completion.
The application remains responsible for synchronization between queues.
Each armed draw costs a pass boundary, queue dependencies and a full
read and write of four bytes per pixel. Equal extents in one recording
reuse storage and one view slot. Every draw refreshes the contents.
Separate in-flight recordings need separate storage.

## Implementation and checks

[The interval sweep](src/metal/native/aliases.rs) keeps the original mode and
range checks. [Each texture span](src/metal/native/aliases/span.rs) uses
32-bit slice bounds and carries the group check number and concrete slot.
A compile-time size check prevents growth of the sorted records. The
diagnostic joins them to the group's immutable checks and the submission's
pinned allocation only on failure. It does no second descriptor read,
shader translation, GPU work or additional resource retention. A retry
constructs fresh intervals.

The [Metal regression](tests/gpu_native_bindings/view_lod/heap/overlap.rs)
moves a late conflict between two shader stages and then repairs it. A second
case changes the conflicting heap slot within an indirect range. The direct
draw can prove the narrower selection. The test checks rejection guards,
descriptor contents, a released input and corrected pixels. It runs again in
fresh loose and sealed cache-only processes, including a deliberately absent
shader.

The [draw test](tests/gpu_native_bindings/draw_feedback.rs) compares every
pixel with a CPU model that mirrors coordinates and reads the previous
draw's completed color. A second attachment exposes the sampled value.
It covers queued clears and indirect producers, overlapping scissors,
depth and stencil, and writes before and after explicit queue fences.
Negative cases include two candidate inputs, a vertex consumer of the
same slot, changed or released descriptors, an unproved placement change
and a duplicate submission. Repairs reuse the rejected recording where
possible. The isolated replay also checks view allocation and recycling,
the warning after admission, and a real cache miss in each player.
These checks establish the stated Metal behavior. They supply no D3D12
reference value for simultaneous feedback.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::aliases --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  view_lod::heap::overlap::cache_replay --exact --ignored --nocapture --test-threads=1
PORT_SHADER_COMPILER=native cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_native_bindings -- draw_feedback::physical --exact --ignored --nocapture --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  draw_feedback::cache::replay --exact --ignored --nocapture --test-threads=1
```
