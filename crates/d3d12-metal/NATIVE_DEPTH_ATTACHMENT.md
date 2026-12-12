# Sampling a depth attachment during a draw

The [D3D12 resource state rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_resource_states)
allow `DEPTH_READ` together with shader read states when the view is read-only
or the pipeline disables depth writes. A draw can still test depth. The caller
must supply the appropriate resource transitions. A clear or depth write
requires exclusive write access. Discarded contents have no expected value.

Native admission recognizes an unflagged, exact, single-sample D32, D16 or
D32S8 view of matching typeless storage when the bound pipeline disables writes,
stencil and depth bounds. The ordinary shader view still has to pass the
[depth SRV checks](NATIVE_R32_DEPTH.md) or the
[packed plane checks](NATIVE_PACKED_DEPTH.md). A placed DSV replaced by a
temporary attachment for an inactive test retains its original binding
restrictions.

The command list records access for each draw. Two pipelines sharing a
Metal render archive can install different depth/stencil states. Open passes
and queued indirect batches compare that access when deciding whether to
reuse an encoder. The existing descriptor dependency orders earlier writes
and pending clears before a potentially overlapping load. Submission still
checks the final descriptor, subresources, resource lifetime and heap owner.
A color attachment or enabled writer still conflicts with a shader read.
The renderer preserves the physical tile store and its dependencies where
a later read can observe the contents. Apple's
[load and store rules](https://developer.apple.com/documentation/metal/setting-load-and-store-actions)
leave the contents undefined after a `DontCare` store.

[D3D11.3 section 17.13](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
requires an explicit read-only flag for simultaneous binding. The D3D11
shim marks the view's origin and applies the flags to Metal's
[depth write enable](https://developer.apple.com/documentation/metal/mtldepthstencildescriptor/isdepthwriteenabled)
and both [stencil write masks](https://developer.apple.com/documentation/metal/mtlstencildescriptor/writemask).
If a conflicting unflagged SRV reaches native admission, submission
still fails. Automatic D3D11 unbinding is outside this change. Native
recording also rejects a pipeline that would still write a flagged plane.

## Tracing an inactive DSV refusal

An inactive placed attachment still needs an exact view, compatible DXGI
family, sample count and Metal storage before the renderer may substitute
temporary storage. The draw error identifies the failing check. No new
attachment actions are issued for that rejected draw.

Set `PORT_D3D12_DSV_TRACE=1` before launch and retain `d3d` warnings and
errors in the local log. The diagnostic includes pipeline identity, the
original DSV words, the bound view after conversion, pending clears or
discard, and the last draw pass's actual color, depth and stencil
load/store actions. That pass can belong to an earlier draw. A failed native `Close`
also preserves the final output binding. `ExecuteCommandLists` reports the
rejected list and queue. Keep these logs private because they contain
process addresses.

D3D12 copies CPU descriptor values at `OMSetRenderTargets`. The trace
follows descriptor copies and keeps a snapshot through heap reuse or
release. `cpu_slot_at_replay` describes the metadata visible when the
diagnostic was formatted. It cannot change the bound view. `recent_recorded`
shows up to eight matching transitions, alias barriers, clears or discards
from the last 2,048 tracked events. The history includes wildcard aliases
and other lists in recording order. It establishes neither execution order
nor resource state at submission.

When a refusal log gives only the five indexed draw arguments, enable
`PORT_D3D12_DSV_TRACE=1` and set `PORT_D3D12_TRACE_INDEXED` to those
arguments in order. For example, `12,1,20,-2,0` means 12 indices, one
instance, first index 20, base vertex −2 and first instance 0. Only the
base vertex is signed. The values are decimal. Partial filters, wildcards
and out-of-range values disable this additional diagnostic.

An `indexed depth observation` includes the active pipeline separately
from the last pass. Look for the recipe, device key, stage producers,
original depth view, pending actions and transitions. `returned_ok=true`
also covers skipped and deferred work. A draw with the same arguments
can use another pipeline or resource. Follow the candidate keys through
submission and compare the attachments before drawing conclusions.

To follow particular pipelines, set `PORT_D3D12_TRACE_RECIPES` to one or
more comma-separated 32-digit hexadecimal **portable recipe keys** from
`records.p2m`. A malformed list disables this trace. Both switches default
off and work independently. Neither requires timing counters. With both
switches on, `attachments` describes the first observed operation for a
ticket and `final_bindings` shows the binding at the end of recording.
A rejection's `recorded_tickets` identifies earlier selected work on that
same recording, even if the guest later reuses the list address.

Join `recipe trace` rows by ticket within one process. The device archive
key, pipeline UID, shader keys and actual producer labels identify the
variant. A portable recipe alone does not specify the effective depth
state. The submission frame advances on Present and can differ from the
recording frame.

| Event | What the row establishes |
| --- | --- |
| `ready` | A device pipeline became available. This can include prewarming. There is no recording ticket yet. |
| `record` | The list reached draw, dispatch or indirect work setup for this contributor. A later error or reset can discard it. |
| `admitted` | The whole batch passed queue admission. The row carries the frame, queue, ordinal, command buffer and recorded counts. A worker may still be holding the batch. |
| `commit_attempt` | The submission path reached a physical Metal commit. Coalescing can group buffers and a temporal split can produce several parts. |
| `metal_complete` | Metal returned feedback. Success for a split requires success for every part. |

Only an admitted single-use native recording can attach feedback here.
Treat `feedback=false` or a missing callback as unconfirmed. Counts describe
recording, including possible indirect work. Even positive feedback cannot
establish the indirect count, fragment coverage, later validation results
or correct pixels.

### Check the recorded tickets

Use the [offline checker](../../scripts/check_recipe_trace.py) in the
checkout or the full shader kit. Keep the selected keys and input hashes
with each log. Pass a single raw process log, including any refusals.
The checker accepts the runner's `d3d` log format and plain test rows.
It processes the log one line at a time with a 4 MiB limit per line.
The initial filter can appear in a separate startup log. A filter present
in this file must match the requested set. Never combine process logs.

```sh
"$replay" --pipeline-keys "$cache" > expected.json &&
  python3 scripts/check_recipe_trace.py "$log" --keys "$keys" \
    --stage ps --require-attachments --pipeline-keys expected.json > trace.json
```

The recorded and final diagnostics can show different bindings, even
`final_close_dsv=None`. The checker verifies their presence and ticket
membership. Review the referenced lines to diagnose actual attachment
actions. The most recent pass can still belong to a previous draw.

`recorded_only` counts tickets without admission, including abandoned
recordings. `native_by_device` groups observed positive completions by
device key when every listed shader is native and the requested stage is
present. `different_primary` counts completed commands that disagree with
the supplied primary key or pipeline kind. Read these counters alongside
`passed`, the process exit, any inactive view messages and any parsing
errors. The report includes the first 30 parsing errors and their total.
An absent recipe, missing callback, repeated part, failed completion,
unexpected producer, primary mismatch or inactive view refusal keeps the
check from passing. A successful command trace cannot validate the signed inventory,
the index contents or the image.

## Focused checks on a Metal 4 Mac

Run from the repository root with the offline Metal toolchain available.

```sh
work=$(mktemp -d)
export CARGO_TARGET_DIR="$PWD/target"
export CARGO_BUILD_JOBS=2 PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_REQUIRE_NATIVE_TESTS=1
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings \
  -- --ignored resource_heap::placed_stencil::depth:: --test-threads=1 --nocapture
cargo test --locked -p win32-rt --target aarch64-apple-darwin --test d3d12_native_errors \
  -- --exact native_guest_errors --test-threads=1 --nocapture
cargo test --locked -p win32-rt --target aarch64-apple-darwin --lib \
  -- d3d11::tests::read_only_dsv_flags d3d11::tests::depth_stencil_less --test-threads=1
```

The guest COM fixture checks an indexed draw after copying, overwriting
and freeing CPU descriptors. It reads back the accepted color and guards.
It also rejects a normalized D24S8 view and an incompatible D32 pipeline
on D32S8 storage. A preceding valid draw on each rejected list must have
no admission or completion row. Cache-only children select the compatible
recipe from the fixture's own cold manifest.

The mesh fixture switches the write mask and checks equality, rejection,
late descriptor replacement and indirect root constants against color and
depth readbacks. The placed graphics fixture switches from testing to writing
and back with unchanged targets. The D3D11 test switches the read-only
plane while keeping the same depth/stencil state object. To exercise GPU
indirect command buffers separately, unset `MTL_SHADER_VALIDATION` and repeat
the renderer test with `PORT_EI_ICB=1 PORT_ICB_PREPASS_COMPUTE=1`.
