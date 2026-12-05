# Sampling a single cube from an array view

In native DXIL compute, vertex and fragment shaders, a fixed `TextureCube<float4>`
binding can receive a tracked SRV that describes an array of exactly one
cube. The runtime exposes the six selected faces to the shader as a real
Metal cube. A warning identifies the first use of this interpretation.

This is a compatibility choice. Microsoft defines different
[cube](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_texcube_srv)
and [cube array](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_texcube_array_srv)
views. [GPU validation](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-d3d12-debug-layer-gpu-based-validation)
checks incompatible shader accesses. We know of no portable D3D result
for accessing the mismatched dimension. When the first face is zero,
use a matching cube SRV over the same faces as the control. For a shifted
view, compare against sampling element zero of a correctly declared
array and independent per-face values. An observed output from a
mismatched draw or dispatch alone cannot establish correctness.

## What the queue checks

* The original access must be a fixed, singleton, read-only, sampled
  float cube in a root table. Ordinary matching bindings keep their
  existing semantics. Other stages, indexed cube selection, comparisons
  and storage access cannot request the projection.
* The final tracked write must select one complete aligned set of six
  faces in a square, single-sample texture. Check the original bounds
  before normalization, including the remaining-mips sentinel. Reject a
  nonzero minimum LOD, a clamped range, a depth view, a missing write or
  any disagreement with the live format, range or component mapping.
  Six arbitrary 2D slices and larger cube arrays do not qualify.
* [Metal texture views](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3A%29)
  can share the same backing across these texture types. The slice
  interval counts faces, while the array length counts cubes. Check the
  new cube's parent, type, format, swizzle, levels and first face before
  publishing its ID. The original storage still supplies the bytes.
* Recording reserves a private root for potentially affected work.
  Submission restores its original contents on every attempt and
  resolves the final volatile descriptors under the registry lock.
  Only affected tables need private copies. Copy the admitted entries,
  leave unrelated holes alone and replace only the selected texture IDs.
  Two root parameters can point to the same heap slot and receive
  different types. Contradictory uses of one slot within a single
  parameter fail, including across vertex and fragment stages.
  A guarded indexed compute range cannot be copied into that table.
  [Indexed draws](NATIVE_INDEXED_DRAW.md) can use the same parameter
  only with a separate checked directory for the sparse range. The
  tagged argument still points to the updated ordinary image.
  Normal alias, placement, residency and lifetime checks still apply.
  The queue retains the root, tables, backing and views through completion.

[ExecuteIndirect](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect)
inherits descriptor tables. An unexpanded dispatch uses the private root
directly. When the GPU expands commands it uses that same template and
patches only the specified inline constants in the command's copy.
The original argument buffer, command count, [predication](https://learn.microsoft.com/en-us/windows/win32/direct3d12/predication)
and subsequent root resets still apply. Each indexed command keeps its
own report and points to the corresponding patched root. A suppressed
command cannot excuse an incompatible fixed descriptor.

This change needs no new shader, cache entry layout or utility kernel.
Existing entries must carry the same fixed access proof. A private table
does not authorize indirect array UAV projection, inactive exclusions
or mip narrowing.

This preserves the guest heap and shader argument layout. Applications
still have to honor the [D3D descriptor and data lifetimes](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).

## A different binding can be inactive

The cube remains a real input. A separate mismatched SRV needs its own
[inactive access proof](NATIVE_INACTIVE_SRVS.md). For an integer zero
or nonzero test, the compiler can now handle a divergent path that
writes before peers reach the comparison. It must prove that forcing
one edge removes **every** use of the row, including loop visits. The
predicate must come from a fixed CBV word and the same CBV must already
be read unconditionally at entry before effects. The queue also checks
the live aligned extent, write provenance and absence of writable aliases.

Only a requested exclusion enables this extra GPU read. Each lane checks
the exact word before any effects and feeds those bits to the original
load wherever it executes. Failure returns before writes and fails the
submission report. This may conservatively refuse even if every lane
would skip the comparison. Matching inputs keep the original load and
can execute either branch. No CPU prediction or per-program constant
is involved. Rebuild cached native shaders when the compiler fingerprint
changes. The existing conditional argument and report formats still apply.

## Capture and replay

For direct compute only, the reference capture observer preserves the active fields of the original
array descriptor, the physical view and the resource bytes. It warns about
the mismatch and leaves the executing dispatch unchanged. Both descriptions
must agree with a single sampled source binding. A conditional exception
also requires a passing, unchanged predicate in the GPU copies. Capture
publication, file loading and replay validate the proof from the original
DXIL and root. No new snapshot tag is needed.

`d3d12-replay --dispatch FILE --inspect` identifies a required cube
projection. Use `--native` for execution. Recorded, linear and substitute
libraries cannot consume this input. Normal and timed native replay
require the exact rebuilt or trusted cached artifact, live admission and
any applicable GPU reports. Snapshots combining this exception with
indexed omissions are rejected. Comparisons still count every different
byte and fail on any difference from the observation. To test parity,
make an isolated control with dimensions matching all declarations,
leaving every other input and the original shader intact.

## Public checks

On a Mac with Metal 4, the offline tools and the reference converter,
run the following from the repository root.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
  -- native_dxil::tests::inactive_srv --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --ignored --exact cube::replay::projected_capture inactive::replay::captured_predicate \
  --test-threads=1 --nocapture
```

The [cube fixture](tests/gpu_native_bindings/cube.rs) computes expected
float bits independently from [BC6H](https://learn.microsoft.com/en-us/windows/win32/direct3d11/bc6h-format)
unsigned mode 11 blocks. It checks all faces and levels, a shifted and
swizzled subview, late writes, retries and release behind a queue wait.
Indirect tests cover the original work arguments, GPU-written count
and constant patches, an argument overlap and both outcomes of a
high-word predicate. The [indexed dispatch](tests/gpu_native_bindings/cube/indexed.rs)
reads the projected cube and a sparse raw buffer table. It checks
per-command patches, the earliest fault, independent writes, suppressed
commands and rejection when copying a table would require reading holes.
A neighboring array UAV must keep its matching shape on indirect work.
The direct control also checks its one-layer view.
The [draw fixture](tests/gpu_native_bindings/cube/draw.rs) checks both
stages, an independent array use, a neighbor beyond a hole, and a
contradictory root slot on direct and indirect draws.
The [replay test](tests/gpu_native_bindings/cube/replay.rs) records a mismatch,
checks that the observer accepted its metadata, then discards the command
without submitting it. A second recording runs with matching dimensions.
It supplies the byte oracle for native replay of the array in isolation.
The [conditional tests](tests/gpu_native_bindings/inactive.rs)
also exercise a GPU-written predicate and check for partial output on
refusal. These tests establish the chosen interpretation on Metal.
