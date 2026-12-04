# D3D12 command failures at the guest boundary

The Win32 command list tracks whether it bound a native stage during this
recording. It checks the actual PSO or linked ray state, including the initial
PSO, `ClearState` and later switches. This works with a selection file and with
cache-only artifacts. An environment setting alone cannot identify the
producer of a particular draw.

## What the application sees

| Failure | Guest result |
| --- | --- |
| A root setter rejects an argument, or a draw, dispatch or other tracked encoder operation returns an error in a native recording | `Close` ends the Metal encoders and reports the first failure. Invalid arguments give `E_INVALIDARG`. Untyped encoder failures give `E_FAIL`. The device remains usable. |
| The application calls `Reset` on a list whose `Close` failed | The same HRESULT persists. The allocator is free for another list after close. |
| The application resets an allocator still in use for recording | `E_FAIL`. A second simultaneous recording with that allocator or a mismatched allocator type gives `E_INVALIDARG`. |
| An array passed to `ExecuteCommandLists` contains an open or foreign list | The queue logs and drops the entire call. |
| The application submits a failed list, submits after resetting its allocator, or uses the wrong queue type for a native or mixed batch | The queue drops the batch and removes the device with `DXGI_ERROR_INVALID_CALL`. |
| A native or mixed submission would commit the same recording twice, including reuse of a reference member across calls | Metal requires a fresh recording. The device reports `DXGI_ERROR_DRIVER_INTERNAL_ERROR` even if D3D could replay it after completion. |
| A mixed batch includes an earlier recording failure tolerated on a reference-only list, or the Metal backend rejects the prepared batch | No member executes. The device reports `DXGI_ERROR_DRIVER_INTERNAL_ERROR` with the first diagnostic retained on the host. |
| An accepted native `DispatchRays` reports a kernel fault | The device reports `DXGI_ERROR_DRIVER_INTERNAL_ERROR` before later signals on that queue. The GPU has already executed the batch. |

Microsoft documents the [Close errors](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-close),
[permanent Reset failure](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-reset)
and [whole-call and stale allocator rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists).
`ExecuteCommandLists` returns void. The specific reasons for renderer failures
and submission of a failed recording are Port Factory policy. Admission is
conservative and can reject legal D3D work. A rejection gives no evidence of a
physical GPU hang.

`GetDeviceRemovedReason` returns the first reason until the device dies. The
same diagnostic is logged and available through
`win32_rt::d3d12::device::Device::removal_diagnostic(&self) -> Option<&str>`.
[Device removal signals every guest fence](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-getdeviceremovedreason)
to `UINT64_MAX`. Check that sentinel after a wake. Existing events, blocking
null-handle waits and GPU waits can all finish. Later queue submission stops.
Queue signal and wait, CPU fence signal, allocator reset, healthy-list reset,
object creation and presentation report `DXGI_ERROR_DEVICE_REMOVED` once the
fault is known. A prior failed close keeps its original HRESULT. As with
[D3D12CreateDevice](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-d3d12createdevice),
creating another reference to the removed singleton fails until final release.

## Ordering and lifetime

* The first recording error survives command stream packets and PSO switches.
  Reference-only recording keeps the compatibility logging policy. Native
  `Close` and native or mixed execution wait for their own CPU replay sequence,
  with no list lock held across the wait. This makes late descriptor validation
  observable on return. A subsequent GPU fence signal can still be asynchronous.
* Each allocator has one recording lease and a reset generation. The caller
  checks the generation before handing work to the command stream. A later
  queued reset cannot retroactively invalidate an earlier submission.
* Both sizes of the COM batch use
  `d3d12_metal::metal::queue::Queue::try_submit_prepared_with_ray_fault(batch, on_fault)`.
  Its return is `Result<ExecuteResult, String>`. The observer implements
  `FnOnce(String) + Send + 'static`. Synchronous rejection leaves the Rust
  recording retryable, consumes no timeline value and never calls the observer.
  The existing Rust submission methods retain their behavior. See
  [native descriptor admission](NATIVE_DESCRIPTOR_ADMISSION.md).
* Observing native rays forces eager submission for an accepted ray batch,
  even when coalescing is enabled. Other batches keep their normal policy.
  Under queue submission ordering, after the buffers finish, the GPU signals a
  private shared event to 1 and waits for 2. A dedicated listener retires only
  this batch's status records, reports the first fault if any, and acknowledges
  with 2. The real queue timeline and subsequent signals follow that wait.
  Success needs no callback. Other live dispatches using the same state
  object do not imply a failure. The observer must return promptly, must not
  panic and must never acquire queue locks or wait on GPU work. An ordinary
  event listener can be waiting for later work, so it cannot service this
  acknowledgement.
* The observer owns per-device state through an `Arc`. It never dereferences
  a released COM device or looks up a replacement. Singleton acquisition and
  final removal are serialized and a zero reference count cannot be revived.
  Queues, lists, allocators and fences check the device identity on `GetDevice`.
  Other existing child classes retain their previous singleton lookup.
  The fence registry publishes the reason before any wake. Under its lock,
  `d3d12_metal::metal::fence::Fence::signal_device_removed(&self)` advances
  the completion cache and shared event directly. It never drains a commit
  worker. Releasing a COM fence with a pending wait keeps that registration
  until the target passes or the owning device state dies. Last Metal fence
  drops happen outside the registry lock.
* Only guest fences receive the terminal value. Resource and allocator
  retirement still follow actual queue progress. Treat the terminal value
  as a removal notification. Already committed GPU work, including work on
  other queues, cannot be rolled back.

## Boundaries

This covers errors returned by the implemented recording and admission paths
and the native ray kernel's diagnostic bits. It does not add a general D3D
debug layer, DRED, cancellation, physical device-loss detection or recovery
from a Metal queue that never advances. Existing unimplemented COM traps
remain. Applications still own resource lifetimes and must wait for GPU
completion before recycling allocator storage. Calls already returned before
an asynchronous fault can have succeeded. Use a fence and check device health.
After a descriptor admission failure the guest needs a new device even when
a Rust caller could repair and resubmit the original descriptor.

## Reproduce on macOS with Metal 4

Run from the repository root with the Metal compiler installed. Leave
`PORT_SHADER_COMPILER` unset for the COM test to include the selected mixed
cases when Apple's converter is available. The test prints explicit skips for
unavailable hardware or optional tools. The following commands keep writable
artifacts under the worktree.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/guest-shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/target/guest-psos" TRANSLATOR_HOME="$PWD/target/guest-drive"
PORT_REQUIRE_NATIVE_TESTS=1 cargo test --locked -p win32-rt --target aarch64-apple-darwin \
  --test d3d12_native_errors -- --test-threads=1 --nocapture
for mode in 0 1; do
  PORT_ASYNC_COMMIT=$mode PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
    cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
    --test gpu_dispatch_rays -- --include-ignored native::controls \
    dispatch_rays_basic dispatch_rays_collection --test-threads=1 --nocapture
done
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_native_bindings -- --test-threads=1 --nocapture
cargo test --locked -p win32-rt --lib --target aarch64-apple-darwin \
  -- d3d12:: misc::dstorage --test-threads=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin \
  -- metal::fence:: metal::queue:: --test-threads=1
for target in aarch64-apple-ios x86_64-apple-darwin; do
  cargo check --locked -p win32-rt --lib --target "$target"
done
```

The ARM64 COM test calls the runtime vtables directly. It compiles project
DXIL, checks the producers and replays with fresh cache-only processes. It
uses two independent guarded readbacks, changes a volatile structured view
after close, and checks both two-list and nine-list batches. A private marker
proves actual progress past GPU waits. On ray-capable hardware it checks a
valid miss, a bad shader identifier, queue teardown during execution and
replacement of the original device before the callback. A subprocess deadline
bounds blocking waits. These tests exercise the graphics runtime without a
Windows PE launch or a game scene.

### Optional captured compute shader

The COM test also accepts the same trusted [single-UAV input](NATIVE_DESCRIPTOR_ADMISSION.md#external-compute-recipes)
as `gpu_native_bindings`. Inspect the shader first. One group must need only a
single raw or four-byte structured table UAV, and its complete write footprint
must fit the supplied expected words. Pass the portable PSO manifest directory,
hexadecimal recipe key and comma-separated decimal output. Keep these private.

```sh
export PORT_TEST_UAV_MANIFEST="$manifest" PORT_TEST_UAV_KEY="$key" PORT_TEST_UAV_WORDS="$words"
PORT_REQUIRE_NATIVE_TESTS=1 cargo test --locked -p win32-rt --target aarch64-apple-darwin \
  --test d3d12_native_errors -- --test-threads=1 --nocapture
```

Each child loads the original root and shader blobs read-only, builds through
the COM entry points with runtime PSO options, dispatches one group and checks
every output and both guards. A second device deliberately replaces the view
with a stride-eight UAV after close. It must report removal and leave readback
untouched. The replacement is a negative test even for roots that forbid
descriptor changes. No original gameplay bindings are inferred.

## Local evidence

On an Apple M3 Ultra with macOS 27.3, the COM test passed with Metal API and
GPU validation (`MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1`). It ran one
original compute shader from each of two portable manifests. The structured
view wrote one word and the raw view wrote four. Both matched the inspected
DXIL and separate MSC readbacks. Both rejected replacements preserved every
guard and payload word.

For each input the test exercised native and selected mixed policies with
all four combinations of inline or threaded command replay and inline or
worker commit. The cold processes reported four and five conversions respectively.
The three cache-only processes per policy reported the corresponding disk
hits and zero conversions. The project ray fixture produced the expected miss
and a separate identifier fault (`0x2`). These results cover two small external
dispatches and the project controls on one GPU family.
