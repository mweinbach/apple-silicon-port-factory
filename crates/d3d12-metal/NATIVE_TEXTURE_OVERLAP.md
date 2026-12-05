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
value. The diagnostic leaves the existing refusal and all guarded
selection rules in place.

## Implementation and checks

[The interval sweep](src/metal/native/aliases.rs) keeps the original mode and
range checks. [Each texture span](src/metal/native/aliases/span.rs) uses
32-bit slice bounds and carries the group check number and concrete slot.
A compile-time size check prevents growth of the sorted records. Only the
failure path joins them to the group's immutable checks and the submission's
pinned allocation. It does no second descriptor read, shader translation,
GPU work or additional resource retention. A retry constructs fresh intervals.

The [Metal regression](tests/gpu_native_bindings/view_lod/heap/overlap.rs)
moves a late conflict between two shader stages and then repairs it. A second
case changes the conflicting heap slot within an indirect range. The direct
draw can prove the narrower selection. The test checks rejection guards,
descriptor contents, a released input and corrected pixels. It runs again in
fresh loose and sealed cache-only processes, including a deliberately absent
shader.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::aliases --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  view_lod::heap::overlap::cache_replay --exact --ignored --nocapture --test-threads=1
```
