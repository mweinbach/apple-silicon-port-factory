# Shader release decisions on Apple Silicon

**Native is the default for macOS and iOS builds.** The policy change does
not establish parity. Unsupported shaders fail without Apple MSC fallback.
Use `PORT_SHADER_COMPILER=msc` for reference runs and `prefer-native` to
explicitly allow mixed compilation on macOS. Historical results below
describe the tested revisions, including workloads where MSC was faster.

Native DXBC supports compute, vertex and fragment structured UAV counters
(`dcl_uav_structured_opc`, `imm_atomic_alloc`, `imm_atomic_consume`, helper-lane
guarded in fragment shaders; root descriptors are disallowed by D3D12, linked
GS/HS/DS counters are rejected, and 256-byte NVAPI-ambiguous counter strides
remain declined), device-scope and value-returning SM 5.0 raw/structured UAV and
TGSM atomics, full compute `sync` barrier scopes, `ddx_fine`/`ddy_fine`, depth
comparison sampling/gather (`sample_c`, `sample_c_lz`, `gather4_c`,
`gather4_po_c`), indexable `x#` temporary arrays, and SM 5.0 hull/domain
tessellation (plus legacy VS/GS tessellation stages) across both `Full` and
compact/multi-patch compact layouts with non-counter HS/DS UAVs. Native graphics
pipelines support static partial sample masks across DXIL (including composition
with explicit `SV_Coverage`), DXBC, null-PS pipelines (including geometry,
tessellation and mesh), and single-sample raster-order views (ROVs) when
`SampleMask & 1 == 0`. Runtime HLSL source compilation (`D3DCompile`,
`D3DCompile2`, `D3DCompileFromFile`) uses a built-in pure-Rust compiler on macOS
and iOS (when not sealed) supporting SM 4.0/4.1/5.0 VS/PS/GS/HS/DS/CS,
`rootsig_1_0`/`1_1`, embedded `[RootSignature]`, dynamically-indexed local
arrays (`x#`), comparison sampling, fine derivatives, all six memory barriers,
all nine `Interlocked*` intrinsics (including original-value output and
`RWByteAddressBuffer` methods), and compute/vertex/pixel UAV counters. Profiles
and constructs outside that subset (SM 6.x DXIL emission, `lib_*` /
`ID3D11Linker` / `D3DLoadModule`, SM 1–3, SM 5.1 register spaces, IEEE `double`,
and HLSL SM 4/5-disallowed recursion) fail honestly or fall back to optional DXC
on macOS unless `PORT_HLSL_COMPILER=native` is set.

Keep the previous signed package and caches until a candidate passes cold
preparation, a fresh cache-only launch and representative gameplay. Verify
live bindings and output on each target device.

The original M3 Ultra qualification ran on macOS 27.3 with locally signed
apps and guest tools from `82ae2cd1d`. The newer compiler and replay executables
at `29d0a3954` include a separate opt-in threadgroup optimization and
`d3d12-replay --compare-standalone` (`legacy-rust:crates/d3d12-replay/README.md`).
The trace checker introduced at `28ebaad8d` reads saved process logs. The recapture
planner at `9e6d94f5c` checks register ranges and capture budgets. Running a
newer checker against an existing app leaves the app's compiler and
runtime unchanged.

Keep all reports with the exact executable and input hashes. Repeat the
relevant checks after changing the toolchain, target SDK, device or OS.
The [earlier coverage report](design/SHADER_KIT_COVERAGE.md) explains
the original controls and recording limits.

See the [standard compiler recheck](#standard-compiler-recheck-at-258de3361)
for current archive digests and the latest matched input inventories.

## Portable compiler at `a6c4f8b2b`

The standard build has compiler identity
`ef6f0ca6d70aa6e957b9bada6be158e1`. Its two arm64 archives were
unpacked and tested with repository access denied. The following
SHA-256 values identify the compressed files.

| Archive | SHA-256 |
|---|---|
| Standalone compiler | `ad57911016a192c06406b7d697ca13a2e6ccf63be10fa96bae2825957647f578` |
| Shader kit | `bd69ce7994bc0138ed56084e9a353a0531715d81af4e65c63fc96af73339a17f` |

For each archive, the macOS 27, iOS 26 and iOS Simulator 26 targets
each passed 11 library checks and seven cache-only requests. Each also
reproduced a standalone Vulkan program. These are offline compiler and
package checks. They do not exercise a physical iOS GPU or the Vulkan
command bridge.

This full kit predates the static ARM64 host added in `a17f3ef5f`.
When using that earlier kit with a newer app packager, pass
`--no-static-aot` to retain its original CPU path. For static app builds,
use a full Runtime SDK containing `libport_ios_host_ios.a` and `libaspf_cryptokit.a` from the same build
as `port-runner`. Verify the archive, the linked modules and the signed
app separately. The compiler-only archive excludes the host library.

A separate build uses compiler identity
`dd097795efe97b5493a179343c12e246` with the
[checked rank profile](CHECKED_GRADIENTS.md) and mesh routing.
The [draw comparison](FRAGMENT_PERFORMANCE.md#replaying-sparse-page-ranks)
includes a forced fallback on both routes. Its scope is the measured
fragment and accompanying mesh work. Keep the checked route opt-in and
use a separate device archive. Verify each shader key in the completed
route log before assigning it any performance benefit.

## Compiler and package recheck at `e0f0c6b056`

This revision produced two separate tool sets. The standard compiler
used identity `d596e3e0856dd5a62d6b96cd3e77c203`. A build with 44
explicit options used `57b7709246786fb1d3b60fcb5d569dc1`. The latter
includes the [82-branch shared gradient builder](FRAGMENT_PERFORMANCE.md#comparing-two-entries-with-82-branches).
It excludes the experimental visibility test. Both builds recorded
11 executable digests and checked the compiler identity in the ten
executables that embed it. A later compiler build needs its own evidence.

The standard portable distribution passed the standalone compiler
and shader kit archive checks. The compiler archive SHA-256 begins
with `b549224a9d88c43a` and the kit archive with `5da859c0c3897c6c`.
Check the full digest in the corresponding sidecar before extraction.
The signed Direct3D example reused three shader files and two archived
pipelines with zero builds.

* The scalar Vulkan profile validated and linked 587 original paths.
  The two prepared profiles each linked 592 paths in 35 groups. Five
  alternate paths are exclusive to preparation. The 592 correspond to
  516 distinct linked entries. In each profile, 484 package requests
  linked against 446 libraries. Packaging and sample linking alone
  do not exercise Vulkan command translation.
* The two signed offline Vulkan playback layouts each checked 768
  compute words, two frame hashes and four pixel values. They loaded
  eleven libraries, created six device pipelines and reported zero
  conversions and zero source compilations. The standalone guest
  regressions also repeated the SM1–3, SM4, D3D11 and WGL runs.
* All 50 compute captures kept their previous status in the standard
  build. Of 21 exact matches, 15 changed the destination and six left
  it untouched. The other 27 differed and two stopped at access guards.
  Six captures had different native resource bytes between revisions.
  Five had different mismatch counts. No prior match changed. The
  strict output gate still fails.

The experimental build has a separate, locally signed Alan Wake 2
package. It passed 19 package checks. Cold preparation created 1,596
device pipelines from the 1,465 recipes and their companion stages.
A fresh process verified all 4,782 shader requests and all 1,465
recipes, with 1,596 archive hits, ten memory hits, zero misses and
zero builds. Its device index also contains 84 utility pipelines.
This result covers package preparation and reuse for this game.
The Spider-Man 2 totals below remain tied to the earlier package.
The new compiler has no corresponding full-game result for it.

## Translation and packaging at `1afc05c1f`

The default compiler identity was `df03ebad2402521bde5c71710dad657d`.
The macOS 27 translation check compared every input with its recorded
counterpart and required every stage of each linked request. All inputs
matched. The standalone and linked columns count different work.
A request may occur more than once and several stages may share a library.

| Capture | Standalone records | Distinct standalone requests | Linked recipes | Stages in linked recipes |
|---|---:|---:|---:|---:|
| Alan Wake 2 | 4,782 | 2,133 | 1,465 | 2,349 |
| Spider-Man 2 | 20,694 | 5,520 | 6,303 | 12,261 |
| Total records | 25,476 | | 7,768 | 14,610 |

The translation pass stops at source generation. A separate archive
check verified the portable compiler and full kit. Their SHA-256
digests start with `d91a82957a7df5e2` and `3f5e7172fec7dc07`
respectively. Use the complete digests in the local sidecars.

The locally signed Spider-Man 2 app passed 20 package checks. It
contains 5,562 native DXIL libraries and 50 native DXBC libraries.
The package excludes the conversion daemon, Metal Shader Converter,
DXILConv and device archives. The launcher verified all 20,694
standalone requests, 6,303 recipes and 84 utility variants without
converting a shader. Its preparation run reported 6,089 device builds
and the verification run reported 6,089 recipe archive hits. A recipe
count cannot stand in for a count of pipeline builds.

Keep these results tied to this build. Independent cold and warm
launches, a missing-entry control and real gameplay on the target
machine are still required for deployment. Later experimental
compiler options need their own package and readback checks.

## Standard compiler recheck at `258de3361`

The standard arm64 compiler identity is
`1d8984fd7f72d5bc20d79f086f57b360`. The full kit pins 11 executables
and the static host library from the same build. Check the compressed
files against these SHA-256 digests before extraction.

| Archive | SHA-256 |
| --- | --- |
| Standalone compiler | `f87b84e6cd1cc82406b6a81ad7391579555807538481fa8b354148450cbd38a8` |
| Shader kit | `661df4e2bc891f4eb034f0cc7f7b6e138ae91d499bc8db772035826e515a6cfd` |

With repository access denied, each relocated archive passed 11 library
checks and seven cache-only requests per target and reproduced a Vulkan
program on each target. These checks used macOS 27, iOS 26 and iOS
Simulator 26 offline toolchains. The execution results below use an
M3 Ultra.

* **Direct3D translation.** Both inventories retained their original
  request and recipe inputs. Alan Wake 2 translated 4,782 standalone
  requests and all stages of 1,465 recipes. Spider-Man 2 translated
  20,694 requests and all stages of 6,303 recipes. The totals count
  records, including repeated stages. Translation ends at source
  generation. Verify the library and device stages separately.
* **Dispatches.** The [pinned comparison](../scripts/compare_dispatches.py)
  with `--require-pins` against `e0f0c6b056` preserved the classification
  of all 50 captures. Fifteen matched with changed output, six matched
  without a change, 27 differed and two refused a missing texture.
  Six of the mismatching captures had different readback bytes between
  builds. Keep the per-run bytes and error codes. An unchanged count
  cannot establish output equivalence.
* **Guest graphics.** In each validation mode, five SM1–3 tests,
  seven Direct3D 10 tests, seven Direct3D 11 tests and one WGL test
  passed. Five separate archive tests passed. The advanced guest
  matched 1,024 pixels per mesh, geometry and tessellation case,
  24 DXR payloads and both guards, and 16 inline queries.
  Its loose and sealed archive replays each recorded 17 shader disk
  hits, 13 pipeline archive hits and zero builds.
* **Vulkan.** Scalar layout linked all 587 independently valid
  originals, covering 511 distinct inputs and 33 of 34 groups.
  Prepared and optimized profiles each linked 592 paths, 516 distinct
  inputs and 35 of 35 groups. Preserve the five invalid originals and
  the original group failure. Separately, each Win64 binding mode
  matched 30,720 compute texels and 1,179,648 pre-present pixels over
  16 frames. The signed timeline replay also passed. These are checks
  of the command bridge on one program.

### Signed playback and the link archive

In the signed Direct3D example, the Windows guest checked three pixels
and all 64 four-component compute results. Preparing the device built
two guest pipelines and 84 runtime pipelines. Playback used three
persisted native DXBC libraries and two archived guest pipelines with
zero builds.

The signed Vulkan fixture verified 768 compute words in every mode.
Metadata and both offline modes also matched the reference frame
hashes before and after a resize and four pixel samples. The stock
mode covered compute. Each row gives one playback process. Replaying
the event stream separately reproduced the counters and checks.

| Mode | Conversions | Source compiles | Library loads | Device pipelines |
| --- | ---: | ---: | ---: | ---: |
| Stock | 0 | 1 | 4 | 4 |
| Metadata | 0 | 1 | 10 | 6 |
| Offline | 0 | 0 | 11 | 6 |
| Offline with argument buffers | 0 | 0 | 11 | 6 |

Both offline modes still created device pipelines. Keep that work
separate from warm archive hits.

The standalone link archive
`port-factory-vulkan-links-258de3361e.tar.gz` has SHA-256
`70ae2f8a8c23df3aa114cda8e9ef1e7ec2c948c3f23601e180501a97b99df279`.
From its unpacked directory, run
`python3 verify.py "$KIT/bin" --profile all` with the matching shader kit.
On M3 Ultra the three profiles reproduced the link counts above from
packaged libraries. This exercises direct Metal pipelines. It does not
validate SPIR-V again, submit Vulkan commands or check pixels.

Keep the [lighting experiments](COMPUTE_FILTERS.md) isolated from this
standard build. Rerun the readback and timing gates for the exact
compiler, device archive and pipeline selection used by the game.

## What ran

The original per-API qualification follows. Keep these results scoped to
the builds and workloads listed above.

| API or stage | Evidence on the test Mac | Decision |
| --- | --- | --- |
| Direct3D 8 and 9 | Five shader-model 1–3 guest tests per validation mode, plus prepared pair replay. The [batch scanner](OFFLINE_SHADERS.md#scan-an-offline-batch) also accepts framed vertex and pixel programs in strict mode. | Opt in for verified function pairs, vertex layouts and draw states. Keep the original tokens and pair record. |
| Direct3D 10 and 10.1 | Seven guest tests per mode and separate prepared SM4 playback through the private D3D11 device. | Qualify each feature level and requested interface. |
| Direct3D 11 | Seven guest tests per mode plus prepared D3D11 and external SDL playback. This subset excludes the windowed and stress tests. | Keep native DXBC opt-in. Require the generated root signature and the full pipeline inventory. |
| Direct3D 12 graphics and compute | The two [capture inventories](SHADER_KIT.md#check-a-direct3d-capture) cover 7,768 linked recipes and 25,476 standalone requests. The independent output gate still has 27 differences and two guarded faults. | No general native selection. Qualify rendering, output and cost per workload. |
| Mesh and amplification | Direct mesh, amplification plus mesh, and counted amplification plus mesh each matched 1,024 expected RGBA8 pixels. | Use only within the verified stage, argument and indirect command contracts. |
| Geometry and tessellation | Geometry, triangle tessellation, triangle tessellation with geometry, and quad tessellation each matched 1,024 expected pixels. | Keep stage, patch topology and host-side expansion requirements explicit. |
| DXR and inline ray queries | A guest matched 24 ray payloads and both guards. Sixteen queries matched through table and root SRVs. Damaged shader identifiers were rejected. | Limit use to verified state objects, records and acceleration structures. |
| Desktop OpenGL | A programmable WGL guest exercised live and cached objects in both modes. Prepared playback reopened a sealed program. | Retain the [programmable subset](OPENGL_PROGRAMMABLE.md) behind its opt-in switch. |
| Vulkan through the Windows bridge | Both binding modes matched a CPU reference for 30,720 compute texels and 1,179,648 pre-present pixels each over 16 frames. A signed app, stock driver and rollback reproduced the same bytes. | Choose the bridge and store as a pair. Require the exact layout and driver contract. |
| Direct SPIR-V programs | With scalar layout, all 587 independently valid original paths linked, with 511 distinct linked inputs and 33 of 34 groups. The prepared and optimized sets each linked 592 paths, 516 distinct inputs and 35 of 35 groups. | Keep the five invalid originals and the incompatible original group as negative controls. A direct program needs a matching Metal host. |
| Portable sources | The relocated kit exercised WGSL, staged GLSL and SPIR-V with validation and cache reuse. | Check each entry point, target and binding layout. Execution needs a compatible host. |
| iOS and Simulator | Distinct SDK builds checked the target platform and minimum OS. Each target reopened cached libraries and reproduced a standalone Vulkan program offline. | Device execution, OS compatibility and live frame performance still need physical tests. |

For the [Win64 Vulkan guest](VULKAN_PACKAGING.md), an API observer saw
ten guest library loads and one utility source compilation with the ordinary
driver. The sealed driver loaded all eleven libraries with zero source
compilations. Both created eight device pipelines. Damaged and missing
libraries, the wrong descriptor layout and the wrong Y convention failed
before shader submission. The ten timeline modules exercise a subset of
the full sample inventory. The CPU model matched all 26 saved streams
of that same program at 4,841,920 bytes each. The checks cover 16 frames
per stream and include a fresh signed launch and rollback.

A separate signed Vulkan test checked 768 compute words in all four
modes. The metadata and two offline modes also checked two frame
hashes and four pixel samples across a resize. Both offline modes
reported eleven library loads, zero conversions, zero source
compilations and six device pipelines. The two tests exercise
different workloads.

For the advanced Direct3D guest, the ordinary loose and sealed warm
processes each reported 17 library disk hits, 13 pipeline archive hits and
zero builds. A separate instrumented loose run built 12 local device
pipelines. Keep validation runs out of warm-cache performance figures.

The legacy guest archive tests recorded both fresh local pipeline work
and warm replays. The SM1–3 tests built 42 device pipelines during
preparation and later reported 63 archive hits across 12 replay reports.
The SM4 tests built ten and reported ten hits across five replay reports.
The D3D11 and WGL archive tests had 58 and 15 archive hits respectively
with zero pipeline builds. None of those archive tests compiled a shader.
Repeated reports measure reuse. Count each covered input once.

### What the game packages establish

Each signed application passed an empty device-cache preparation followed
by a fresh, offline cache-only verification on the same M3 Ultra. Both
phases had zero shader compilations. Warm verification had zero pipeline
compilations and no misses. Recheck the signed application and archive
on every destination Mac.

| Game | Shader requests | Portable recipes | Cold device builds from recipes | Warm archive hits | Warm in-memory hits |
| --- | ---: | ---: | ---: | ---: | ---: |
| Alan Wake 2 | 4,782 | 1,465 | 1,596 | 1,596 | 10 |
| Spider-Man 2 | 20,694 | 6,303 | 6,089 | 6,089 | 214 |

Alan Wake 2 requested 141 additional indexed-vertex checks. Ten device
key uses were duplicates. Spider-Man 2 had no additional checks in this
inventory and reused 214 keys. Both device indexes also contained 84
utility pipelines apiece. The totals above exclude those utilities.

During offline preparation, the two builds used a 32 MiB limit on retained Metal source
and library entries. They reused 2,700 exact source matches across 7,748
stored entries. This saves offline compiler invocations. Every request
still needs its own resolution. Worker memory, external compiler processes
and driver allocations fall outside this limit.

We timed offline device-key verification of the same signed packages
with the verifier from each tool revision. The output matched byte for
byte on each input. Spider-Man 2 fell from 4.55 to 4.02 seconds across ten
paired trials. The median paired saving was 14.6%, larger than the
7.0% maximum absolute change in the A/A controls. For Alan Wake 2 the
16.0% saving fell inside a 22.3% control range. These measurements cover
`--pipeline-keys` on this Mac. They exclude rendering and shader preparation.

The [standalone import path](SHADER_KIT.md#check-a-direct3d-capture)
reuses verified stages. In two smaller Mac preparations the pipeline
phase made 4 Metal compiler calls instead of 54, and 3 instead of 68.
All 38 and 42 recipes linked on the device. Those counts exclude the
cost of building the import set. They do not predict a full build time.

Keep strict binary comparisons when changing compiler options. In the
Spider-Man 2 package comparison, 10,200 requests referred to changed
Metal libraries. Two readers agreed on the complete inventories and
the 1,702 distinct pairs of changed library contents. After matching
numeric temporaries and labels one to one, the remaining disassembly
changes moved sampler and descriptor address calculations. The checks
required identical bases, indices and uses, and preserved the order of
memory operations. This explains the observed text differences. The
library bytes still differ, and each executable needs its own device tests.

A library hit, a pipeline load and a submitted drawing command answer
different questions. Use `--pipeline-keys` to check the primary device
pipeline and its companions. For a selected draw, keep both the portable
recipe and the completed device key. The full kit's
`scripts/check_recipe_trace.py` checks one process at a time, including
all recorded stage producers and Metal completion feedback. With
`--require-attachments`, the `attachment_recordings` field groups
contributors by their recorded ticket lists. Each list must have one
consistent close snapshot, submission and sequence of commit parts.
The work counts sum the selected contributors on fully completed lists.
A positive completion cannot establish how many fragments ran or what
they wrote. Without attachment diagnostics the checker leaves those
counts at zero. A reused command buffer address cannot identify a list.

Both Spider-Man 2 city runs presented 11,775 frames. The earlier signed
build completed **343 pipeline tickets on 207 command-list recordings**
for three of five selected recipes between presents 10,599 and 10,808.
Of the 207 lists, 71 had a single selected contributor and 136 had two.
The contributors recorded 623 draws and no indirect commands. The new run found
all five during preparation and traced none at runtime. Both runs warned
about a missing aliasing barrier after a whole depth copy and unspecified
stencil contents. The historical command list failed at close after
present 10,821. It has no recorded recipe identity. Keep the
attachment rejection (`legacy-rust:crates/d3d12-metal/NATIVE_DEPTH_ATTACHMENT.md`)
open. Similar frame numbers do not establish that the same draws ran.

A separate check matched 6,646 active fragment stages to their linked
Metal return types, color slots, depth outputs and early-test flags.
It used the original signature, pipeline write masks, target formats,
DXIL disassembly and DXBC declarations. The stages included 106 requests
for early fragment tests and 423 depth exports. All 35,052 deliberately
changed metadata cases failed. There were 90 requests without a declared
source alpha. Matching static metadata cannot establish a value for those
channels or prove fragment coverage.

The forest and shore runs each presented 3,515 frames without shader
or pipeline compilation. One mesh recipe averaged 46.29 and 40.56 ms
of exclusive GPU time respectively in their 304-frame windows. These
validation runs used screenshots. Use separate launches for timing.

For the first pair of separate timing launches on each route, the default
native build ran first. The second build enabled 14 experimental options.
Both measured the same 304 frame numbers under scripted controller input.
Times below are means in milliseconds. The mesh column counts exclusive
time for the tracked mesh and fragment pipeline.

| Route | GPU, default | GPU, trial | Frame, default | Frame, trial | Mesh, default | Mesh, trial |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Forest | 104.46 | 67.75 | 106.72 | 95.67 | 46.22 | 16.37 |
| Shore | 100.14 | 67.04 | 107.05 | 98.90 | 40.80 | 13.93 |

The tracked recipe issued one draw per frame. Its mesh library was
byte-identical and its fragment library changed. The two builds used
different runner binaries from the same revision. The total draw and
compute pass counts varied, even between launches of the same build.
Keep these results exploratory. They cannot isolate an individual pass,
prove visual agreement or establish a win over Apple's converter.

A separate 208-frame swing diagnostic recorded 4,778 invalid timestamp
pairs and 650 overflows with ordinary pass timing. A fresh run with
`PORT_PASS_TIMING_COMPUTE_BOUNDARIES=1` and
`PORT_PASS_TIMING_MAX_SLICES=3` reported zero of each. That mode brackets
compute work at command-buffer boundaries. Validation, screenshots and
mixed work prevent a per-shader performance claim.

## Trace the remaining differences

Start with the [dispatch checker](../scripts/check_dispatches.py) and keep
the three raw reports, the empty-cache control, exit codes and stderr for
each capture. Use [compare_dispatches.py](../scripts/compare_dispatches.py)
with `--require-pins` on newly recorded comparisons. Matching totals can
hide a change of bytes or a different failing resource.

The strict baseline had **15 productive matches, six unchanged matches,
27 mismatches and two missing-texture refusals**. The two refusals
correspond to omitted descriptor ranges in the captures. The game may
have populated those slots. Use `--plan-texture-recapture` with
[the locator](../scripts/locate_dispatch.py) to plan a new capture. Keep
the originals and both negative results. If bytecode and descriptor
records independently identify a bounded sequence of slots, add
`--retain-texture-range START COUNT STRIDE` and check both projected
limits before recording again. A plan leaves the original failure exit
intact. It cannot reconstruct a missing texture.

For a discrepancy, inspect the snapshot and run the
repeat procedure (`legacy-rust:crates/d3d12-replay/README.md`). The replayer restores
the same input before each execution. Preserve the exit status when the
report contains a mismatch. The locator maps the first differing byte to
a resource, its possible bindings and texture coordinates where available.

A separate test restored each admitted capture four times in ordinary
mode and three times under shader validation. Six of the 48 admitted
native inputs varied between runs. Three of 37 admissible recorded inputs
also varied. All 255 instrumented pipeline executions confirmed that
validation was enabled. The two lighting results were stable and still
differed from their recordings. Variability alone cannot distinguish
atomic ordering, multiple writers and a recording defect. Check the
first differing operation against the original bytecode and an independent
implementation.

For one atomic list builder, a new recording recovered all 14 texture
descriptors. On this input and the archived capture, an independent CPU
model selected the same 1,159 of 5,618 active entries. It verified all
68 reservations, order within each 32-lane reservation, counters and
untouched storage. The order of reservations varied. Twelve deliberately
corrupted results per input failed the model. This explains the observed
permutations on the tested opaque BC1 textures. Keep both byte differences
visible and check whether downstream consumers depend on the ordering.

### How the native path compares with Apple's converter

On the M3 Ultra, Apple Metal Shader Converter 4.0.1 was consistently
faster than the default native compiler in 11 of 15 productive,
byte-exact compute captures. Native had no repeatable wins. The other
four results were inconclusive. The 15 captures cover 14 distinct
DXIL and root-signature pairs. The test regenerated
the converter libraries and verified their identity against the captured
kernels. It excluded six unchanged outputs, 27 mismatches and two
refusals. There is no corresponding speed claim for the other APIs.

Each run restored the complete input for every dispatch. Two runs
used opposite input order and 60 measured blocks each after six warmups.
For 14 captures each block shuffled two reference submissions, two
native submissions and a trial. The two pairings had to agree in both
runs. The sign interval for the paired median had to clear both 95% A/A
control ranges, with a per-comparison error budget of 0.05/120. A
capture with an additional namespace requirement rejected both combined
attempts. Each arm then ran in its own process with its required
namespace and a wrong-namespace control.

The largest repeatable relative gap in this set was foreground
reactivity. Native took 248.04 and 247.79 µs. The corresponding converter
times were 36.25 and 36.35 µs. These are medians of restored dispatches,
including encoder overhead. A dispatch timing cannot predict frame rate.

A separate test distinguishes first conversion from cached lookup.
For each input and compiler, a fresh process created an in-process
shader pipeline with disk caching disabled. Across ten balanced pairs,
the median sum of 14 first compilations was 28 ms for Apple's converter
and 4.16 seconds for native conversion. Including all 14 setup costs
increased the medians to 68 ms and 5.24 seconds. All 448 first compilations
across warmup, measured and control blocks reproduced the expected
libraries. This test leaves system caches in place. It excludes device
pipeline creation, GPU execution and graphics stages.

Sharing one pipeline across all 14 inputs reduced the total including
setup to 25.01 ms for the converter and 4,174.16 ms for native. With
setup excluded the totals were 22.36 ms and 4,100.27 ms. Apple was
faster in every batch pair. Once cached in memory, the combined lookup
times were 19.70 and 20.52 µs respectively. This second experiment
also verified all 448 first compilations and 128 memory hits per compile.

In a separate test the first DXIL-to-MSL translations for the same inputs
took 8.75 ms in total. The Metal source and binding data matched across
20 additional translations per input. This measures the front end alone.
Investigate the cost of invoking the offline Metal tools and building
each library before optimizing the translator for throughput.

### Checked fragment builds

The [checked gradient profiles](CHECKED_GRADIENTS.md) are experimental.
On two development routes the checked-views profile reproduced all
six attachments on eight productive indirect draws and reduced the
median paired draw interval by 42.21% and 35.03% relative to the
ordinary short-blends build. The [measurement details](FRAGMENT_PERFORMANCE.md#replaying-the-compiler-generated-filter-entries)
include the cost of the GPU check and a forced fallback. These results
do not establish a whole-frame win, stable converter output or equivalent
coverage on a second title. Keep the existing deployment decision.

### Which changes helped

The [fragment comparison](FRAGMENT_PERFORMANCE.md) measures indirect
G-buffer draws. It separates branches in the entry point from those
in the helpers it calls. Reducing the entry from 82 branches to 80
cost time on seven of eight draws. Checking the texture bindings on
the GPU before selecting a narrower filter reduced time on both
routes, including the cost of the check. These draws compare native
variants against signed native output. They do not establish Apple
output parity or a whole-frame improvement.

The lighting and depth results below concern separate compute shaders.
Two sealed M3 Ultra dispatch trials kept 60 measured blocks apiece and
reversed the shader order. An experimental combination of compiler passes
reduced depth time from 22.75 to 15.63 µs and from 22.54 to 15.29 µs
with exact readbacks. Recorded times were 14.21 and 13.75 µs. Lighting
time fell by 71–76%, but the two lighting dispatches still took 4.30–4.90 times
the recorded GPU time and retained both byte mismatches. Keep these
options off. The combined trial cannot isolate individual passes.

A separate threadgroup optimization (`legacy-rust:crates/dxil-metal/src/native_dxil/memory/vectors.rs`)
groups four aligned words after proving the address and use constraints.
In two prototype runs on a mip-generation dispatch it reduced native time
from 104.02 to 70.75 µs and from 103.87 to 70.35 µs. All 96 pairs
in each run improved and both outputs were byte-exact. The recorded
kernel took 51.56 and 50.75 µs respectively. Across the 50 strict replays
at `29d0a3954`, only that dispatch changed library bytes when enabling
`experimental-shared-vectors`. Each capture kept its original status
and all 50 deliberate cache misses failed. Separate compilation of 31
affected sources reproduced all 93 library hashes on a second build
for macOS, iOS and Simulator. Keep the pass opt-in pending broader
device and frame tests.

#### How much of the depth gap remains?

On one original `darknessFadeAwayDepthCS` dispatch, the guarded
level-zero path (`legacy-rust:crates/dxil-metal/src/native_dxil/texture/lod.rs`)
saved about a third of native GPU time. The compiler (`legacy-rust:crates/dxil-metal/src/native_dxil/optimize.rs`)
found one explicit level-zero sample outside a loop. The shader checks
the live texture and sampler before using the hardware path and keeps
the full filter for other bindings.

Two separate M3 Ultra runs at `e0f0c6b056` varied only
`direct_zero_lod` between the native columns. Both kept `group_guards`
off. Times are median µs per dispatch. Each percentage compares the
guarded path with the indicated baseline within each block. Brackets
give the 95% interval for the median paired change.

| Seed | Recorded | Native | Guarded | Change vs native | Change vs recorded |
| --- | ---: | ---: | ---: | ---: | ---: |
| 147511 | 13.38 | 22.00 | 14.75 | −32.89% [−33.21, −32.37] | +10.28% [+9.63, +10.97] |
| 897617 | 13.65 | 21.98 | 15.04 | −31.78% [−32.21, −31.23] | +10.13% [+9.45, +10.77] |

Each series included 22 entries, counting three repeat controls and
16 other experiments. After preflight and five warmups, each series
measured 102 blocks, reversing the order in adjacent pairs. All entries
matched four resources covering 4,802,068 bytes. The guarded library's
repeat intervals included zero in both series. Keep
`experimental-sample-lod` opt-in. The remaining gap to the recording
survived both runs, and this test measures no whole-frame effect.

## Dependencies by phase

| Path | Conversion or preparation | Prepared playback |
| --- | --- | --- |
| Native Direct3D | The project reads supported SM1–3 tokens, DXBC and DXIL, emits MSL and uses Xcode's Metal compiler and library tools. Strict native inputs can be processed with MSC and DXILConv unavailable. | Portable Metal libraries, binding metadata and captured recipes. Cold preparation creates local device pipelines. Warm launches must reopen them with zero shader and pipeline builds. |
| Compatibility and mixed Direct3D | Keep Apple Metal Shader Converter for the MSC route, the converter helper where selected and DXILConv for its legacy path. Mixed preparation still needs its fallback producers. | A verified precompiled package reopens the signed namespace without those build tools. A loose build can still need them. |
| WGSL, GLSL and portable SPIR-V | The portable compiler uses Naga and the project binding and stage logic. The direct program workflow also requires SPIRV-Tools validation. Desktop OpenGL has its own preprocessing, limits and linker. | Reopen the matching library and interface. The host must still bind resources and create compatible device pipelines. |
| Vulkan commands and presentation | The Windows bridge handles guest entry points and surfaces. MoltenVK handles commands, resources, synchronization and presentation. Passthrough SPIR-V uses SPIRV-Cross. Direct mode uses project transformations, Naga and the Metal interface. | The verified sealed route loads packaged guest and utility libraries. MoltenVK remains present, including reflection code from SPIRV-Cross. Local Vulkan pipeline creation is a separate counter. |

See [Vulkan packaging](VULKAN_PACKAGING.md) for the two cache-only settings
and negative controls. The [direct program format](VULKAN_PROGRAMS.md) and
[guest store](VULKAN_STORE.md) require different inventories. A shader
compiler cannot replace the Vulkan command implementation.

## Release and rollback checks

1. Pin the input manifests, tool hashes, SDK, driver, device and namespaces.
   Keep separate cache roots for the baseline and candidate. Start with
   one worker on a busy build machine. Use `--jobs` where the command
   supports it and `PORT_PREWARM_SHADER_THREADS` for offline prewarm.
2. Prepare the device from an empty local pipeline cache. In a fresh process
   deny converter and source-compiler access and disable cache fallback.
   Verify the complete shader and pipeline hit counts. Prove that a missing
   library, damaged record and incompatible target each fail.
3. Run the original workload with validation. For timing, disable tracing,
   screenshots and validation, restore identical inputs and enforce the
   [measurement protocol](SHADER_KIT.md#optimize-a-pass). Require two scenes
   including a held-out route, ten A/A pairs and ten balanced A/B and B/A
   pairs per scene. Check the paired confidence bounds, matched work and
   regression limits. Require 10% median group savings and either 0.25 ms
   per frame or 2% whole-frame GPU savings beyond noise.
4. On a failed check, retain the failing package and reports, restore the
   previous signed app with its own matching cache and run the same
   cache-only verification again. A fresh device can require cold preparation
   of that previous package. Never combine indices from different namespaces.
