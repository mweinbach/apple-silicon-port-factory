# Proving one conditional image store

A confirmed write to a non-equivalent overlapping opaque texture can invalidate
the contents of a previously used image. This follows the
[D3D12 placed texture invalidation rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#placed-resource-memory-aliasing-and-initialization).
One real in-bounds write suffices for this part of the decision. A possible
read, a bound UAV or a write to a different output leaves the question open.
Comparing pixels can miss a store that writes the value already there.

The [placed image handoff](NATIVE_IMAGE_HANDOFF.md) still checks lifetime,
placement, ordering, conflicts and initialization. It warns when accepting
a transfer without an alias barrier. A positive check proves neither
inheritance nor full coverage. Where discard is permitted, the runtime
chooses transparent black for unwritten texels whose contents the source
leaves undefined. Ordinary submissions preserve previously defined texels
wherever the original shader leaves them untouched.

## What the compiler proves

[ImageStores](../dxil-metal/src/native_dxil/overwrite.rs) already requires
forward paths, fixed single-descriptor accesses, whole texels written at
dispatch XY, and at least one unconditional destination. The
optional [branch analysis](../dxil-metal/src/native_dxil/overwrite/witness.rs)
follows one in-bounds invocation at dispatch ID (0, 0, 0) in a direct 2D
grid. It records which conditional destinations each reached block writes.
It skips jumps and branches whose successors require the same remaining
steps. If a branch is uncertain, only stores reached so far count.
An unsupported necessary operation or more than 64 blocks disables the
optional analysis. A miss can coexist with writes elsewhere in the grid.

The compiler repeats the analysis on the source and lowered graphs, even
on cache hits. Both must give the same steps, operands and destination
bits to use this evidence. The original DXIL and root signature must still
match the complete binding plan of the actual library. Recording checks
the pipeline and group shape. Both historical and current uses require
a grid covering the destination. The original shader remains unchanged.

## What runs on the GPU

Submission places the final tracked CBV addresses and exact texture views
in [private arguments](src/metal/native/handoff/witness.rs). The ordinary
descriptor, range, placement and residency checks still apply. The check
requires distinct whole images. Any texel used in a condition must be a
stored IEEE float component of an identity 2D view at mip zero and slice
zero, without filtering or reinterpretation. An input must stay stable
between the ordered check and the original use. The check relies on the
same synchronization as the dispatch, including the D3D restrictions on
[updates to submitted descriptors](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1#descriptors_volatile).

[One utility invocation](src/metal/image_store.metal) follows only proved
edges. It reads operands from the GPU at that point in queue order. A
short-circuited edge does not authorize fetching its texel. The supported
[DXIL operations](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
have the following bounds.

* A scalar is a literal or one aligned CBV word, optionally multiplied by
  one normal literal. Accept signed zero for a plain comparison. Require
  every nonzero scalar input and factor to have magnitude between
  2⁻⁵⁰ and 2⁵⁰. A product requires two nonzero factors. The product and
  its reciprocal stay normal even with rounding.
* A texture coordinate must be zero directly or truncate a zero numerator
  divided by such a nonzero denominator. A dispatch ID component is zero
  for this invocation. Both division and reciprocal multiplication land
  inside the interval that truncates to zero. Reject offsets or other mips.
* Compare finite operands in numeric order, treating the two zeros equally.
  Bound a product by four adjacent binary32 encodings on either side of the
  utility result. For one normal multiplication this covers both rounding
  choices and the change in spacing at a power of two. This bound uses the
  [D3D floating-point rules](https://learn.microsoft.com/en-us/windows/win32/direct3d11/floating-point-rules)
  and the [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf),
  sections 8.2 and 8.4, including fast math. Widen tiny texels to the whole
  interval from −2⁻¹⁴ to +2⁻¹⁴ to include possible flushing. Continue
  only with disjoint intervals or identical exact singletons. Ordered and
  unordered comparisons agree on these finite operands.

## How the result is used

* **History.** An optional miss leaves ordinary work running. Even the
  first direct dispatch in a list can supply evidence. It keeps its direct
  grid and has no discard arguments. A positive bit becomes useful only
  after successful feedback for the actual recording and successful
  ordered reports for the batch. The lifetime check must place that write
  after every prior contact with the incoming owner. Completion of one
  segment cannot prove a write in a later segment. Recording, queue
  submission and a pending report are insufficient.
* **Current transfer.** Reusing a previously submitted destination with
  a conditional store also needs proof for the current dispatch. Admission
  rejects that reuse if bindings or the checker are missing. For such a
  transfer every selected initialization and the original grid start
  with zero indirect counts.
  The checker opens them only if it reaches **all** required stores.
  [Metal producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
  and separate encoders order input production, the check, typed
  initialization and guest execution. A denied check reports an ordered
  submission error. This gate covers the transfer itself. It cannot roll
  back other commands. The dispatch still needs an unconditional store to
  a conflicting destination. Under the separate existing rule for a fresh
  destination, discard can consume the previous alias even if every
  conditional store skips.
* **Retries and bundles.** Rebuild all counts, addresses and result state
  for each admission. A repaired ordinary retry cannot inherit an armed
  gate. Bundles may include one extra compute utility,
  `port_check_image_store_v1`. Its absence leaves ordinary execution
  available and supplies no conditional evidence. No guest library format,
  shader selection or configuration switch changes.

## Focused checks

From the repository root on a Metal 4 Mac, run the following commands.
The GPU test creates private caches and exercises fresh producer, loose
cache-only and sealed cache-only processes. Inspect stderr for the expected
negative checks and for unexpected Metal diagnostics separately.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
target=aarch64-apple-darwin
cargo test --locked -p dxil-metal --target "$target" --test image_stores -- --test-threads=1
cargo test --locked -p dxil-metal --target "$target" --lib -- overwrite::witness --test-threads=1
cargo test --locked -p d3d12-metal --target "$target" --test gpu_native_bindings -- handoff::placed_image_submission --test-threads=1 --nocapture
```

The [readbacks](tests/gpu_native_bindings/handoff/witness.rs) cover late
descriptor replacement, a queue wait, GPU writes to inputs, a dormant
branch, ambiguous comparisons, missing and stale evidence, and retry after
a rejected batch. They also check that a failed report suppresses evidence
from a real write in another recording of the same submission.
The [multiple-output test](tests/gpu_native_bindings/handoff/witness/many.rs)
requires two independent bits and places an unconditional output first.
Proving just one bit must preserve every prior image. The authored
[branch](../dxil-metal/tests/fixtures/image_witness.hlsl) and
[multiple-output](../dxil-metal/tests/fixtures/image_witness_many.hlsl)
sources include commands for rebuilding their DXIL fixtures.
