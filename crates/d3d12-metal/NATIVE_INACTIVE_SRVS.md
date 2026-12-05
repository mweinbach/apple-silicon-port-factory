# Inactive SRVs in direct compute

A descriptor table can contain a real 2D texture where a compute shader
declares a 2D array. Reading it as an array would be unsafe. One useful
case is a loop that runs only when a constant buffer word is nonzero. If
every use of that SRV is inside the loop, the zero case can run with the
original table intact. A later dispatch with a nonzero word still needs
the right view. The same reasoning applies to a structured SRV whose
actual stride differs from its declaration.

This exception is local to a direct native DXIL dispatch. It covers only
those two kinds of mismatch. The texture dimension can differ in either
direction between 2D and 2D array. Even a one-slice resource with a
constant array index of zero still needs the declared view for an active
read. Direct3D [GPU validation](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-d3d12-debug-layer-gpu-based-validation)
checks shader use of incompatible descriptors. This exception grants
no permission to read such a view or leave a slot uninitialized.
The application's [descriptor population rules by hardware tier](https://learn.microsoft.com/en-us/windows/win32/direct3d12/hardware-support),
descriptor lifetime, resource ordering and synchronization obligations
still apply. See the Direct3D
[resource binding specification](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html)
and [root signature volatility rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).

## Compiler proof

The [analysis](../dxil-metal/src/native_dxil/inactive.rs) runs on the
verified compute entry used for emission. It recognizes equality and
inequality against zero on a fixed 32-bit lane of
[`CBufferLoadLegacy`](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst).
Each source must be a single, statically located table CBV. Both operand
orders work. An integer test can prove either edge. A binary32 comparison
can prove only the edge taken for an exact zero input.

The [LLVM comparison predicates](https://llvm.org/docs/LangRef.html#fcmp-instruction)
for ordered and unordered equality agree when both operands are zeros,
as do their inequality counterparts. Direct3D
[compares the two signed zeros equally](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/eq--sm4---asm-).
The proof accepts precisely `0x00000000` and `0x80000000` for this
floating-point test. It never depends on denormal flushing or on how a
fast comparison treats a NaN. A subnormal, infinity, NaN or ordinary
nonzero value cannot authorize this exclusion.

For each candidate branch the compiler walks from entry with one successor
forced on every visit, including loop back edges. It compares reachable
uses with the unrestricted walk. A row qualifies only if every use
disappears. All handles for that row count, including queries. Handle
creation and annotation alone have no descriptor access in this emitter.
The shader keeps its original branches, loads, coordinates and results.

One comparison can protect several singleton read-only SRVs. Each row
needs a complete proof of its own. Rows can use independent predicates
in the same dispatch. Where several proofs cover a row, the compiler
prefers integer tests, then the test covering the most rows. It never
assumes a loop bound or combines partial proofs for one row. It declines
varying selectors and combinations with
[mip projection](NATIVE_MIP_PROJECTION.md) or GPU-selected raw or texture
tables.

The [prefix check](../dxil-metal/src/native_dxil/guarded.rs) excludes
effects and synchronization before each check and all the way to
return on paths that skip it. It also excludes barriers widened by emission.
That lets every lane reaching a failed check return before any shader
write or rendezvous. A lane may exit early without reading the CBV.

## Submission and execution

Recording reserves private arguments. Submission rechecks the final table
entries, original writes, backing generations, residency, physical ranges,
numeric formats, sampler requirements and aliases. Even an excluded row
participates in the ordinary overlap and placement checks. A mismatch
needs exact provenance and a complete, aligned predicate CBV. See
[creating descriptors](https://learn.microsoft.com/en-us/windows/win32/direct3d12/creating-descriptors).
Every retry rebuilds the private arguments. Compatible views retain
ordinary execution, including the active arm. Indirect dispatch has no
exception.

An earlier GPU copy in the same command list can replace the predicate
on each submission. Reading bytes on the CPU would predict the wrong
branch. The tests also stress the runtime with a mapped upload behind
a queue wait, as described for
[`ID3D12Resource::Map`](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12resource-map).
Applications must still honor the data lifetime promised by their root
signature.

When a mismatch needs the proof, the GPU tests the actual integer operand
at the comparison. For binary32 it checks the raw word at the original
load and passes those same bits to the shader. This can protect a comparison
much later in the shader, even after other reads. It can conservatively
reject an execution that reaches the load and skips the comparison. No
load moves across a branch. A second load from the same address after a
write cannot borrow the earlier load's proof. The analysis follows the
definition actually consumed by the comparison.

The source is uniform for the dispatch under normal
D3D synchronization. A private unused slot keeps even the address of the
incompatible Metal descriptor out of the excluded operations. No executed
source read may use that slot. Guest descriptors, CBV data and resource
views stay unchanged.

Only groups with mismatched views need reports. For example, a compatible
array can be sampled when an independent zero loop count protects a
mismatched structured view. When both views differ, both checks apply.
Rows with the same predicate share a group. If that group needs exclusion,
every executed check for it must pass.

Thread zero reports a checked value or an early exit per group. Any failing
lane atomically reports failure, including when thread zero skipped the check.
Failure takes precedence across all groups because it can prevent later
checks from running. Missing or contradictory reports also fail.
Completion checks the report before guest signaling and synchronous replay
checks it before returning a sample. The D3D bridge reports device removal.
Direct queue users without a fault callback must drain the queue and check
`take_submission_error`. Other work already submitted cannot be rolled back.

## Cache and dispatch snapshots

Native binding tag 9 stores the comparison direction, table address within
the root layout, descriptor index, word offset and membership of each row
for a single integer condition. Its argument and report layouts are
unchanged. Tag 12 supports multiple conditions or a signed-zero test.
Each linked row records its comparison kind, source and group. Group
numbers follow first appearance. The loader checks that numbering,
the links and the compute stage. Older rows remain readable and confer
no new permission. Rebuild an older cached library to use any additional
proof. A cache hit still checks fresh descriptors and the GPU operands.
Neither a passing value nor a private address is cached.

Snapshots can also contain an original reference library with no native
binding metadata. The [snapshot verifier](src/metal/dispatch_snapshot/inactive.rs)
derives the proof from the original DXIL before optional optimizations.
This read-only query emits no code. Recording checks the physical view and
relocation provisionally. For every required group, publication requires
the GPU-copied preimage at the exact CBV offset to select the safe edge.
The postimage must agree bit for bit, including the sign of zero.
A writable alias of any predicate or excluded resource rejects
the capture. Capture therefore requires the safe word even if every lane
happened to exit early. It still checks descriptor changes and placement.

Encoding, loading and replay repeat the checks. The file format stays the
same. As elsewhere in dispatch replay, use trusted captures whose recorded
library corresponds to the identified source. A conditional capture can
run that library with its recorded layout, or a native candidate subject
to full live admission. It cannot authorize an arbitrary replacement or
linear layout. Older reference buffer relocations can describe the Metal
bytes without a D3D stride. When the verifier knows the declaration, a
partial last element still reveals a mismatch and needs the original view.
Native replay requires that view even for whole elements. This recording
support changes no live reference execution policy.

## Interpreting readback

For a differential check, run the same inputs again with a compatible
descriptor in a separate test table. Within each compiler, require the
excluded case to preserve all defined results of that control. Also test
an active, compatible branch with nonzero inputs. Keep the cross-compiler
byte comparison separate.

In particular, [DXIL fast arithmetic](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
can allow a multiply and add to round together or separately. Check the
actual instructions for [precise restrictions](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/precise).
Even a small intermediate difference can straddle a half-float conversion
boundary. Reproduce the difference with finite inputs and explicit rounding
choices before attributing it to arithmetic. A close result alone proves
neither equivalence nor a unique portable answer for nonfinite inputs.
The exact comparator continues to report differences.

## Reproduce

The public [integer loop](../dxil-metal/src/native_dxil/fixtures/inactive.hlsl)
and [independent branches](../dxil-metal/src/native_dxil/fixtures/independent.hlsl)
fixtures include their DXC commands. Run from the workspace on a Metal 4 Mac with
the offline Metal compiler. The last test also needs Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::tests::inactive mip_projection indexed_raw indexed_texture wire::bindings --test-threads=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin -- \
  dispatch_snapshot metal::native --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  --ignored --exact inactive::replay::captured_predicate --test-threads=1 --nocapture
```

The descriptor harness runs fresh compilation, loose cache-only and sealed
application cache-only processes. It checks exact integer readbacks, GPU
copies into the predicate, late slot and upload changes, a failure outside
thread zero, publication before a guest fence, retired backing, aliases,
repaired reuse and indirect refusal.
The independent fixture always requests array slice zero. It rejects an
active read through a 2D descriptor and accepts an actual one-layer array
descriptor on the same storage. It also tests both signs of zero, subnormal
and nonfinite control words, and an earlier failure that prevents another
check from running.

The capture test records each mismatch separately and both together. It
compares every resource in both replay paths, alternates timed variants,
rejects edited evidence and verifies that a failed preimage check publishes
no file.
