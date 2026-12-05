# Sharing a Metal render pass across native direct draws

The native recorder used to request a full dependency for every group with
descriptor checks. That flushes deferred clears and ends an open render
encoder. Doing this per draw can dominate both recording and GPU time, even
when the only writes are updates to the same attachments.

## Ordering argument

1. The first eligible draw takes the usual full dependency. The renderer
   requires that subsequent draws find the same open pass with a full
   queue wait. Its device-visible [consumer barrier](https://developer.apple.com/documentation/metal/synchronizing-passes-with-consumer-barriers)
   covers earlier passes for every draw in this pass.
2. Only ordinary single-sample direct draws with read-only vertex and
   fragment shader inputs can join. This includes indexed draws. There
   must be a bound attachment and a nonempty set of checks. A UAV, even a
   load-only UAV, or an acceleration structure disqualifies the group.
   Private GPU reports have distinct storage for each logical draw. Vertex
   reporting commands retain their own dependencies.
3. The recorder compares the actual pass views and the attachment operands
   in the [admission plan](NATIVE_DESCRIPTOR_ADMISSION.md). This includes
   registration identity, subresources, slots, read-only status and use of
   real or transient depth storage. A matching host address alone cannot
   identify an allocation. The pass stores a range in the plan and takes
   no extra resource leases.
4. Each draw still validates its final inputs against all its writable
   attachments. This includes guarded index exclusions and
   [placed allocations](NATIVE_PLACED_RESOURCES.md). With an identical
   write set, this also excludes cross-draw feedback. The proof works for
   [volatile descriptor updates](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1)
   after recording. Vertex and index addresses, root arguments, liveness,
   admission failures and resource retention remain per operation.
5. Reads can overlap. Metal orders [attachment accesses](https://developer.apple.com/documentation/metal/resource-synchronization)
   in primitive order per fragment. The encoder receives each original
   draw with its own state and timing attribution.
6. On closing a shared pass the renderer emits a device-visible all-stage
   [producer barrier](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers).
   A later pass can overwrite an input selected only by an early draw.
   This barrier covers that case even if the consumer has narrower waits.
   Unrelated draw work leaves the shared pass before issuing commands.

An intervening barrier invalidates reuse even when the normal barrier logic
keeps the encoder open. Pending clears, a UAV hazard, staged indirect draws,
visibility or timestamp work and changed attachments also prevent joining.
The normal path handles these cases. Neither the opening dependency nor the
closing producer grants permission to alias. Explicit application barriers
keep their original scope. Forced per-draw timing, legacy barriers, disabled
stage masks and GPU NaN capture keep the original per-group dependency.

## Reproduction

On a Mac with Metal 4 and the offline Metal tools, run the focused test
with encoder counters enabled. Use a fresh shader directory and the
producer's namespace for a second, cache-only process.

```sh
k=$(mktemp -d)
export CARGO_BUILD_JOBS=2 PORT_ENC_STATS=1 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE="$k/shaders" PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE="$k/pso"
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
run_draws() {
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
    --test gpu_native_bindings -- indexed_draw::physical --ignored --exact \
    --test-threads=1 --nocapture
}
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess run_draws 2>"$k/build.log"
unset PORT_SHADER_COMPILER
export PORT_SHADER_FINGERPRINT="$(awk '/^namespace / {print $2}' "$k/build.log")"
PORT_SHADER_BACKEND=cache-only run_draws
PORT_PASS_TIMING=2 PORT_SHADER_BACKEND=cache-only run_draws
```

The direct draw cases in `tests/gpu_native_bindings/indexed_draw` compare
readbacks and pass counts with explicit splits. They exercise changed roots,
late descriptor replacement, pending clears, moved targets, overlapping
placements, retired index storage, independent GPU faults, depth-tested
blending and UAV writes. The guarded failure cases assert the diagnostic.
They make no claim about pixels from a rejected invocation.

The broader `native_descriptor_submission` test also includes these cases
in its loose and sealed cache-only players.

When measuring a workload, also count actual encoder closes. A pass log
can exhaust its timestamp slots. A truncated log cannot establish how many
passes the renderer encoded.
