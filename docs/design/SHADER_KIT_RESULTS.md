# Earlier shader kit results on M3 Ultra

These counts and timings describe the original selection experiment.
See the [later coverage report](SHADER_KIT_COVERAGE.md) for the complete
Direct3D inventory and Vulkan results. Repeat the timing experiments
before applying the original selections to a new compiler or device.

The [shader kit](../SHADER_KIT.md) linked **5,883 of 7,750** captured
pipelines with the project compiler. Four selected compute passes ran in
their games from signed packages with shader conversion disabled. On
eight saved dispatches with exact output, only forest composition ran
consistently faster than the recorded implementation, by about 0.8%.

**This experiment used Metal Shader Converter (MSC) as the compatibility default.**
Use the native selections to reproduce the comparisons and investigate
individual passes. The measurements do not establish a frame-time gain.

These results use the release tools from `d1485b3a`, one M3 Ultra on macOS
27.3 (26C5047e), Xcode 27.3 and MSC 4.0.1. The
originals, input snapshots, signed apps and local GPU archives stay outside
the repository. Rebuild on the intended target when the compiler, policy,
tools, device or OS changes.

## Where the project compiler fits

For modern Direct3D, the project reads DXIL and DXBC directly. The readers
carry root layout, individual resource uses and linked stage requirements
through optimization, serialization and final queue checks. For example,
an immutable inline word can select a single descriptor at recording,
but an indirect command that can overwrite it still needs the full range.
A late heap write must pass the same live checks on a cache hit.

The [DXIL through SPIR-V experiment](DXIL_SPIRV_REFERENCE.md) provides
an independent comparison. Finding a Metal function that way still leaves
the Direct3D binding layout to verify. Vulkan starts with guest SPIR-V.
The optional paths optimize that program or emit Metal Shading Language
for supported stages. MoltenVK still implements the Vulkan device. Each
API owns its binding rules.

## How much compiled

The unit is a captured pipeline recipe, including its original stages, root
and fixed state. Both inventories passed framing and content checks, including
4,375 blob entries. Strict native translation, library creation and Metal
pipeline linking reached the same counts. Each cell gives linked recipes over
captured recipes. A dash means that capture had no recipes of that kind.

| Kind | Alan Wake 2 | Marvel's Spider-Man 2 |
| --- | ---: | ---: |
| Compute | 573 / 581 | 506 / 514 |
| Ordinary graphics | 752 / 780 | 3,876 / 5,673 |
| Geometry | — | 2 / 2 |
| Tessellation | — | 89 / 97 |
| Mesh | 85 / 103 | — |
| **All** | **1,410 / 1,464** | **4,473 / 6,286** |

Across both captures, **1,079 of 1,095 compute recipes linked**. The device built
1,402 and 4,381 pipelines respectively. Within those runs, it reused a
verified pipeline for another 8 and 92 recipes. The compiler explicitly
declined the remaining 1,867 recipes. There were no invalid inputs or build
errors. The survey issued **zero draws or dispatches**. A link can succeed
even when the actual heap has no valid
binding for a shader access. [Submission checks](NATIVE_DESCRIPTOR_ADMISSION.md)
still apply.

* Alan Wake 2 had 54 declines. The first failure in 20 was a derivative in
  potentially nonuniform control flow. Another 12 needed unproved uniformity
  for implicit sampling. See [convergence](NATIVE_DXIL_CONVERGENCE.md).
* Spider-Man 2 had 1,813 declines. In 1,710 the pixel shader could use an
  undefined value at a control-flow join. The [path analysis](NATIVE_DXIL_DEFINEDNESS.md)
  shows why assuming zero or assuming a fixed set of constant-buffer values
  would be unsafe. Another 90 needed an unwritten source alpha for blending.
  See [fragment output checks](../../crates/d3d12-metal/NATIVE_FRAGMENT_EXPORTS.md).

These two inventories do not measure every API. The [ray pipeline](NATIVE_DXR.md),
[inline ray queries](NATIVE_DXIL_RAY_QUERY.md) and [ordered fragments](NATIVE_RASTER_ORDER.md)
have separate tests and limits.

## What ran in the games

Each [signed mixed app](../PORTABLE_SHADER_COMPILERS.md) pinned two complete
compute recipes. Its other requests used compatibility. The builder kept the
original requests, target libraries and exact recipe decisions together.
Apple's Metal tools built the libraries before playback.

| Verified item | Alan Wake 2 | Spider-Man 2 |
| --- | ---: | ---: |
| Native / MSC libraries in the inventory | 2 / 3,785 | 2 / 15,376 |
| Standalone requests reopened | 4,089 / 4,089 | 18,225 / 18,225 |
| Pipeline recipes reopened | 1,464 / 1,464 | 6,286 / 6,286 |
| Additional utility entries | 71 | 71 |
| Observed gameplay window | Forest, frames 8,500–8,769 | Street, frames 3,700–4,099 |

The launcher and workspace verifier used empty private homes, disabled
fallback and a sandbox that denied bundle writes, external network access,
converter libraries and compiler executables. The first run prepared local
device pipelines. The second process reopened them with zero conversions
and zero pipeline builds. Both full bundle checks and strict recursive
signature checks passed. The original portable inputs stayed read-only.

For gameplay, the embedded player ran headless against private game copies
with separate saves and caches. It used its signed inventory under the same
tool restrictions. A separate reference run used fresh MSC libraries.
The frame report matched the original compute shader and root,
the recipe, the compiled stage and the actual producer for every selected
row. The following counts are dispatches in the recorded contributors of
each window. They can vary with the route and scheduling.

| Original entry | Recipe prefix | Fresh MSC | Signed native |
| --- | --- | ---: | ---: |
| `composeSceneAndUICS` | `8386d09b` | 270 | 270 |
| `darknessFadeAwayDepthCS` | `f72e1934` | 270 | 270 |
| `CS_FogApplyOpaque` | `4424ebcf` | 790 | 730 |
| `CS_GenerateReactiveMask` | `75a53c41` | 400 | 400 |

The two street runs followed different routes and issued different numbers
of fog dispatches. Comparing frame times would confound the compiler change
with the change in workload. The runs establish which implementations
executed. The byte comparisons below cover individual saved inputs.

In the fresh MSC windows, the frame reports identified 89 distinct forest
compute recipes and 137 street compute recipes. Of those, 86 and 134
respectively also linked in the strict native survey. These counts cover
identified contributors only. One encoder can contain several recipes, so
the [frame report](../SHADER_KIT.md#optimize-a-pass) cannot always assign
a separate GPU time to each recipe.

## What matched on real compute inputs

The four gameplay cases above and four other captures changed output bytes
and reproduced every recorded resource. Each passed the recorded library,
the [linear MSC layout](LINEAR_COMPUTE.md), native with optional rewrites
disabled and native with them enabled. The rebuilt default library also
matched the production native bytes. Checks included the original shader,
root, recipe, pre-dispatch resource image and post-dispatch hashes.

The exclusions matter when choosing a pass to optimize.

* Both native versions of `CS_ToneMapCreateLookup` differed in five output
  bytes. Keep it on the reference path. The [precision investigation](UNORM_PRECISION.md)
  covers the affected inputs. The comparison still requires exact output.
* The forest blur (`3f7d5c4d…`) was a larger individually timed compute
  contributor than either selected forest pass in the reference window.
  Even the embedded library missed its recorded output on two different
  snapshots. Two replays of one snapshot disagreed with the capture in
  different numbers of bytes. This prevents attributing a difference to
  translation. Establish the allowed outputs or isolate the dependency
  before comparing speed.
* Six other snapshots changed no bytes. A no-op could pass them. The street
  reactive-mask capture changed 58,582 bytes and supplied a useful check
  where the startup capture of that same recipe had changed none.
* The street frame report also showed `CS_ToneMap`. A separate diagnostic
  build logged why recording that occurrence failed. The second UAV had
  texture ID zero. The recorder could not establish its identity and
  refused the snapshot. This is separate from the lookup-table mismatch.

## Paired dispatch measurements

Two release runs used seeds 42 and 2026, with the input order reversed in
the second run. Metal validation was off. Each run randomized the order
inside five warm-up blocks and 40 measured blocks per input. Every dispatch
restored the recorded inputs and checked the outputs. Both runs reported
normal thermal state and low power mode off at the start and end of each
case. A separate calculation checked all 4,384 sample records and
recomputed the 96 paired distributions and intervals across the two runs.

Times below are median microseconds for one GPU submission, including its
encoder overhead. The two times in a cell are runs 1 and 2. Percent saved
is computed within each pair as the difference divided by its baseline
time, then summarized by the median. Positive means faster. Brackets give
a two-sided 95% interval for that median using order statistics. The ratio
of the two displayed median times can differ from the paired result.

| Original entry | Recorded MSC (µs) | Native (µs) | Saved %, run 1 | Saved %, run 2 |
| --- | ---: | ---: | ---: | ---: |
| `composeSceneAndUICS` | 46.83 / 46.46 | 46.37 / 46.02 | +0.8 [+0.6, +1.2] | +0.8 [+0.4, +1.1] |
| `darknessFadeAwayDepthCS` | 7.48 / 7.96 | 8.06 / 8.60 | −7.3 [−9.6, −6.7] | −7.0 [−7.8, −5.6] |
| `CS_FogApplyOpaque` | 17.06 / 16.35 | 32.48 / 31.27 | −93.7 [−98.5, −87.4] | −91.6 [−97.9, −85.7] |
| `CS_GenerateReactiveMask` | 17.17 / 17.23 | 17.48 / 17.37 | −1.2 [−3.2, +0.7] | −1.6 [−2.2, +0.7] |
| `convertBuffers` | 183.38 / 183.60 | 185.10 / 185.48 | −0.9 [−1.1, −0.5] | −1.1 [−1.4, −0.8] |
| `CS_AverageLumFinalize` | 7.92 / 7.65 | 10.73 / 10.42 | −35.2 [−39.7, −30.6] | −35.8 [−38.3, −32.1] |
| `CS_ProxyLightInitFreeOffsets` | 19.15 / 23.17 | 20.29 / 25.19 | −6.7 [−7.3, −4.5] | −9.0 [−10.5, −7.7] |
| `CS_WindReadbackDownsample` | 10.83 / 13.83 | 11.25 / 14.69 | −4.1 [−6.9, −0.4] | −6.3 [−8.5, −5.1] |

Forest composition saved about 0.8% in both runs. MSC with the linear
resource layout alone saved 0.8% and 1.0% on the same input. Neither
reactive-mask interval rules out zero. The other six native entries were
slower in both runs. Fog is the largest regression. Each native dispatch
took roughly 15 µs more than the recorded one. Keep the recorded
implementation for that pass.

The linear layout merits a separate test on luminance. With MSC it saved
16.0% and 19.7% on this input, while native took about 35% longer than the
recorded path. This comparison changes how resources are bound. It cannot
attribute the gain to a compiler rewrite.

### What the compiler rewrites changed

Both native modes use Apple's optimizing Metal compiler. Disabling the
optional [project passes](../../crates/dxil-metal/src/native_dxil/README.md)
holds the imported program, resource ABI and Metal build options constant.
Five of the eight inputs produced identical Metal library bytes in both
modes. Treat their differences as noise controls. The three below produced
different bytes. Percent saved here compares native with rewrites enabled
against native with them disabled.

| Original entry | Rewrites off (µs) | Saved %, run 1 | Saved %, run 2 |
| --- | ---: | ---: | ---: |
| `composeSceneAndUICS` | 46.50 / 46.04 | +0.3 [+0.0, +0.4] | −0.0 [−0.4, +0.2] |
| `darknessFadeAwayDepthCS` | 8.50 / 9.00 | +4.5 [+3.0, +6.3] | +2.9 [+1.6, +4.3] |
| `CS_FogApplyOpaque` | 35.25 / 33.42 | +5.5 [+2.0, +10.6] | +7.6 [+4.4, +9.5] |

In each of these three cases the compiler removed one per-thread texture
fence after a final store. It checks all outgoing paths, including loop
edges, for later effects. It retains the ordering for atomic and globally
coherent stores. The fog shader also narrowed 18 reads, so its comparison
does not isolate fence removal.

The depth and fog intervals favored the rewrites in both runs. Composition
showed no consistent improvement. Repeating the recorded path against
itself gave intervals containing zero on all eight inputs. Even so, the
identical native wind libraries appeared to save 5.0% and 2.1% in the
two runs. That difference cannot come from a change in emitted code. It
shows why small effects need another control, such as swapping the labels
on identical libraries and repeating the experiment in a fresh process.

For the next compiler experiment, start with fog. Compare memory traffic,
occupancy and generated code on the same dispatch. Then repeat the
measurement on different fog inputs. A faster native variant would still
need to beat the recorded one in representative frames to justify changing
the selection.

The intervals describe these two samples. They do not adjust for testing
multiple entries or establish repeatability across scenes. The recorder,
CPU binding work, prewarming and readback fall outside the measured GPU
interval. Frame overlap and CPU limits also affect any game-level benefit.

## Other entry points and platform checks

* Windows x86-64 guests exercised [D3D8/9](../SM13_ARTIFACTS.md),
  [D3D10](../D3D10.md), [D3D11](D3D11_NATIVE_DXBC.md),
  [programmable WGL](../OPENGL_PROGRAMMABLE.md) and
  [Vulkan shader processing](../VULKAN_SHADERS.md). These are bounded
  program and readback tests. Programmable WGL is opt-in.
* The release self-test built and extracted 11 libraries and repeated seven
  exact cache reads per target on macOS 27, iOS 26 and iOS Simulator 26.
  Running the extracted tools outside the checkout with source-tree,
  network and converter access blocked reproduced those checks.
* Signed macOS package tests and playback of both original v1 inventories
  passed. The mobile packaging test built and checked device and Simulator
  packages. Separately, all four selected game kernels compiled with their
  original roots into iOS 26 and iOS Simulator 26 libraries.
* Physical GPU execution here covers one Mac. Mobile packaging, offline
  Metal compilation and host checks do not exercise an iPhone, Simulator
  GPU or another Mac GPU family. Windows comparisons that use the stored
  WARP vectors have no new Windows hardware result.

## Repeat the checks

Start with the [build and self-test](../SHADER_KIT.md#build-the-tools-together).
Use a private copy of each capture and a fresh output directory. With `bin`
set to the absolute tool directory and `PSOS` to one captured
`pso/pso_manifest`, run the [coverage tool](../../crates/d3d12-metal/examples/native-coverage/README.md).

```sh
"$bin/native-coverage" --mixed-fingerprint --json "$PSOS" > translation.json
MTL_DEBUG_LAYER=1 "$bin/native-coverage" --pso --mixed-fingerprint --json "$PSOS" > links.json
```

Read the counts and first blockers. Add `--require-all` for a job that must
fail on any unsupported recipe. Use the full keys from your manifest when
building a [selection and package](../PORTABLE_SHADER_COMPILERS.md). Keep
destination archive verification separate from shader instrumentation.
Follow the [dispatch recorder](../../crates/d3d12-replay/README.md) and
[measurement procedure](../../crates/d3d12-replay/MEASUREMENT.md) to
collect your own private cases. To reproduce the timing settings, set
`SNAPSHOT` to a captured dispatch. Use a release build with validation off
after verifying outputs with validation on.

```sh
"$bin/d3d12-replay" --measure-dispatch "$SNAPSHOT" --linear-msc \
    --warmup 5 --trials 40 --seed 42 > run-1.json
```

For the second run, reverse the list of snapshots, use `--seed 2026` and
save separate reports. Retain failures alongside the timings. The
[selection review](../../tools/shader-promotion/README.md)
requires a frozen experiment and independent gameplay evidence before
approving a change. Use `PORT_SHADER_COMPILER=msc` to reproduce the original reference configuration.
