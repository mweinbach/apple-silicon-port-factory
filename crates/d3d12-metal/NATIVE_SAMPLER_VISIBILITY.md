# Samplers in recorded native commands

The native DXIL and DXBC paths load Metal sampler IDs through the final
descriptor tables. A guest can fill or replace a slot after closing a list.
The selected Metal state must already have been available when the runtime
encoded the draw or dispatch that will use it.

This restriction comes from an M3 Ultra readback on macOS 27.3. With the
same Metal ID, creating the state between two dispatches gave the expected
bilinear value of 2201.5 on the second dispatch. Introducing it after the
second dispatch gave 2202, even before closing the list. The two dispatches
shared a compute encoder. A separate fragment gather returned (5, 6, 2, 1)
when the state existed before the draw and (4, 4, 4, 4) when it arrived
afterward. The Metal API and shader validators did not flag either result.
The probes created many distinct states to expose the difference. An ID's
numeric value and the number of intervening creations are both unreliable
visibility tests.

Metal provides [explicit sampler binding](https://developer.apple.com/documentation/metal/mtl4argumenttable/setsamplerstate(_:index:))
in an argument table. That API assigns a binding slot. I found no documented
operation to refresh an indirect sampler ID for work already encoded.
[Residency sets](https://developer.apple.com/documentation/metal/mtlresidencyset)
take allocations. [Sampler states](https://developer.apple.com/documentation/metal/mtlsamplerstate)
do not implement that protocol.

## Admission

* The process sampler cache keeps states alive. Under the native registry
  lock, each distinct ID gets its first publication ordinal. Multiple
  descriptions may share one ID. The slot's description and shader contract
  still undergo their own checks.
* Each operation with samplers records the number published so far. Root
  binding can construct static samplers after Begin and before this point.
  A later operation on the same list can use additional states.
* At submission the final slot must name a known ID below that operation's
  cutoff in **publication order**. An older ID remains eligible after a
  write, copy or another publication. For a rejected new ID the caller can
  replace the slot with an eligible state and retry, or record the command
  again with the intended state available. Rejection precedes GPU submission.
* These are process-local runtime facts. A cache-only player obtains them
  when it constructs the Metal states. The shader wire format is unchanged.

## Reproduction

On Metal 4 run the following from the repository root.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- native_descriptor_submission --test-threads=1 --nocapture
```

`gpu_native_bindings/sampler_heap.rs` publishes one state after Begin and
another between dispatches. After Close it fills all slots with the second
state, checks rejection and untouched outputs, repairs the first table,
checks both complete readbacks and records again with the second state.
The same harness exercises lazy static tables, late swaps, copied slots and
ambiguous descriptions. It runs with fresh compilation, loose cache playback
and sealed cache playback. The regression checks admission even on devices
where a particular late state would happen to work.
