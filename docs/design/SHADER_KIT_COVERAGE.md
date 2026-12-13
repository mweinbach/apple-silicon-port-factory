# Native shader coverage on M3 Ultra

The [shader kit](../SHADER_KIT.md) translated, compiled and linked **7,750
of 7,750** captured Direct3D pipeline recipes. With scalar block layout
enabled, **587 of 587 valid** files in the pinned Vulkan sample set
participated in a Metal link. Five other files failed independent SPIR-V
validation. A separate build covers all 592 sample paths using five
documented replacement inputs.

Combining the two original Direct3D captures with later gameplay
recordings grew the inventory to **7,763 recipes and 25,471 standalone
requests**. All 7,763 linked and all 25,471 requests opened from cache.
The larger counts include the originals. They describe those particular
recordings. A later route needed [five more fragment programs](#five-more-fragment-programs).
We recovered five matching recipes and linked all five on the same GPU.
We report them separately because the failed player logged their keys
without recording the complete pipeline descriptions.

**Execution still has gaps.** Of [50 distinct Direct3D recordings](#what-the-captured-dispatches-returned),
21 matched the saved bytes, 27 differed and two triggered the expected
missing-texture faults. The inputs deliberately exercise difficult
cases. These counts cannot predict the fraction of correct frames.

These tests used an Apple M3 Ultra, macOS 27.3 build 26C5047e and Xcode
27.3. Each count answers a different question. The device can open a
function before it has a compatible partner. A pipeline can link before
the guest supplies a descriptor. A dispatch can complete and return
different bytes. Keep the checks in that order when qualifying a new title.

| Question | Evidence |
| --- | --- |
| Can I build the original Direct3D pipelines? | [Recipe counts and source assumptions](#direct3d) |
| What can I ship to another Mac? | [Portable libraries and device preparation](#what-the-player-needs) |
| What ran in the games? | [Forest and city runs](#interactive-checks) and [resource reuse during resizing](#what-happens-when-the-resolution-changes) |
| Which results differed? | [Dispatch readbacks, rejected bindings and reproduction](#what-the-captured-dispatches-returned) |
| Did the changes improve speed? | [Paired timings on matching outputs](#timings-on-matching-outputs), [filtering costs](#cost-of-texture-filtering) and [the earlier study](SHADER_KIT_RESULTS.md) |
| What does Vulkan support? | [Original and prepared inputs](#vulkan), [host choices](#which-vulkan-path-to-use) and [Windows playback](#what-ran-through-the-windows-bridge) |

## Direct3D

| Private capture | Earlier native links | Native links | Standalone requests | Distinct standalone keys |
| --- | ---: | ---: | ---: | ---: |
| Alan Wake 2 | 1,410 / 1,464 | 1,464 / 1,464 | 4,089 / 4,089 | 1,440 |
| Marvel's Spider-Man 2 | 4,473 / 6,286 | 6,286 / 6,286 | 18,225 / 18,225 | 3,051 |

The [earlier run](SHADER_KIT_RESULTS.md) measured the same recipe streams.
Both columns count complete original recipes, including their recorded
indirect variants. The additional 1,867 links required work on compute
synchronization, missing PHI values, fragment gradients, color exports,
raster order and Metal control flow. No game shader was substituted.
The standalone stream also contains repeated requests and historical
key formats. Its denominator is independent of the pipeline stream.

Compute coverage rose from **1,079 to 1,095 of 1,095**. The complete
breakdown counts each recipe once.

| Pipeline | Alan Wake 2 linked / captured | Spider-Man 2 linked / captured |
| --- | ---: | ---: |
| Compute | 581 / 581 | 514 / 514 |
| Ordinary graphics | 780 / 780 | 5,673 / 5,673 |
| Geometry | — | 2 / 2 |
| Tessellation | — | 97 / 97 |
| Mesh | 103 / 103 | — |

Use the [capture check](../SHADER_KIT.md#check-a-direct3d-capture). Pin
the two record streams by SHA-256 and keep the blobs beside them.

| Capture | Stream | SHA-256 |
| --- | --- | --- |
| Alan Wake 2 | `records.aw2m` | `dac447f16f1bbad63c9a5aefb4805369eae9d9fc0aa72874c3f4a1fd14d59604` |
| Alan Wake 2 | `records.p2m` | `5933d927713d53db383c952212bbfc54a6a62ccbee2e19a0070ca98907543659` |
| Spider-Man 2 | `records.aw2m` | `b7fe4bb4597f8651c540f52899ea3a7b201dab83c585f66875bd800bf1b98e93` |
| Spider-Man 2 | `records.p2m` | `ff3f0bff11cf639918105890b522769645f1d742142306d3b27dd25b35e5503d` |

**Read the source notes.** They occur on 125 and 1,825 recipes respectively.
One shader can have several notes. Use `native-coverage --deny-source-notes`
when a review requires zero notes. In particular,

* Selected [undefined PHI inputs](NATIVE_DXIL_PHI_REFINEMENT.md) and
  [unwritten color lanes](../../crates/d3d12-metal/NATIVE_FRAGMENT_EXPORTS.md)
  receive explicit values. Later stores still execute. Blend equations can
  observe the chosen alpha.
* [Workgroup synchronization](NATIVE_DXIL_COMPUTE_SYNCHRONIZATION.md) records
  padded barriers, serialized stores and selected shared memory values.
  [UAV ordering](../../crates/dxil-metal/src/native_dxil/memory/UAV.md)
  describes the required publication chain. Source races and unspecified
  values need independent controls.
* [Pixel gradients](../../crates/dxil-metal/src/native_dxil/FRAGMENT_GRADIENTS.md)
  can require neighboring helper lanes. A direct input can have a defined
  derivative where a conditional temporary has an unspecified neighbor.
  Keep these components separate in comparisons.
* Twelve standalone Spider-Man requests need a specific
  [ordered vertex partner and draw state](NATIVE_RASTER_ORDER.md).
  A standalone explicit integer mask transports register bits without
  inferring a signed target format.

[Descriptor admission](NATIVE_DESCRIPTOR_ADMISSION.md) checks the final
views, lifetimes and aliases. On supported indexed paths the GPU also
checks the actual selection. Wait for the completion result. A successful
link, an earlier table or a CPU read of a volatile constant cannot replace
these checks.

We reopened all 1,473 and 3,405 shader cache entries produced by the two
pipeline streams. Among their DXIL bindings, just one direct heap access
had no finite descriptor count. It samples a 3D texture in a conditional
compute loop. GPU data selects the slot and can also keep the sample
from running. The compiler leaves the count unspecified. At submission
the renderer builds a private directory from the final tracked views.
The shader checks the selected absolute slot before fetching it. An
explicit null, an omitted slot and a skipped operation have different
meanings. The [volume tests](../../crates/d3d12-metal/tests/gpu_native_bindings/indexed_volume.rs)
exercise those distinctions and check the error before fence progress.
The [direct heap guide](../../crates/d3d12-metal/NATIVE_INDEXED_VOLUME.md)
lists the supported operations and the checks on cached shaders.

The first attempt to use that shader in the city exposed another
constraint. Two possible entries can refer to overlapping placements.
The renderer excludes a candidate that conflicts with a required
operand or lacks the necessary ordering. If remaining candidates
conflict with each other, it excludes both. Selecting an excluded slot
still faults. Across two diagnostic runs ten dispatches completed with
this check. None took the conditional texture read. We exercised the read
separately with controlled inputs to the original pipeline.

### What the player needs

Across both standalone inventories, 4,360 distinct input byte strings
produced 4,491 request keys and 4,158 distinct Metal library hashes.
Different options can produce identical library bytes. Keep the exact
request keys and their metadata. The isolated player opened the named
Metal functions from disk for all 22,314 requests, including repetitions.
Native DXIL handled 22,134 and native DXBC handled 180. Removing the cache
made every request miss. Of the original requests, 4,077 carry source notes.

We repeated library production for iOS 26 and iOS Simulator 26. On each
target all 7,750 recipes compiled through the library step. The standalone
check read all 22,314 artifacts from disk with source builds disabled.
An empty cache missed all 22,314. These mobile checks stopped before
function loading, pipeline linking and execution on a device. Use
`--libraries-only` with the capture check to reproduce this scope.

We also built separate, locally signed native apps from the two complete
captures. Each app carries portable libraries and manifests. We denied
access to conversion tools and external converter libraries, started with
empty user caches and verified the signature after playback. Preparation
includes the renderer's utility compute pipelines. The destination builds
its own device archives. Run both the cold check and the separate strict
verification described in [the packaging guide](../SHADER_KIT.md#prepare-another-machine).
Check actual archive hits, memory reuse, misses and compilations.
An entry in an index alone cannot establish that Metal reopened a pipeline.

The first preparation used the bundled libraries without any shader
compilation. A separate verification process then made the following
lookups. It had zero misses and built zero pipelines.

| Capture | Bundled libraries | Standalone library hits | Recipes verified | Device archive hits | Device memory hits |
| --- | ---: | ---: | ---: | ---: | ---: |
| Alan Wake 2 | 2,136 | 4,089 | 1,464 | 1,596 | 9 |
| Spider-Man 2 | 5,596 | 18,225 | 6,286 | 6,072 | 214 |

Count device lookups separately. A recipe can need several pipelines,
including a companion that checks a vertex shader's indexed reads.
Several recipes can also reuse one pipeline. The archive additionally
contains the utility pipelines. A later draw can require a variant
that never appeared during capture.

For example, on this device a rasterization-disabled vertex helper could
run but could not reopen from a serialized archive. Bundled counted draws
can use a prebuilt compute expander, which can split an encoder. Direct
requests for a missing vertex pipeline still fail. GPU shader instrumentation
also produced an incompatible archive on this OS. We used API validation
for archive checks and ran shader validation separately for execution tests.

We kept later gameplay records separate from the original captures.
One comparison added 693 standalone requests and one pipeline for Alan
Wake 2, plus 2,428 standalone requests for Spider-Man 2. Every added
request produced the same library bytes as an existing pipeline stage.
The extra pipeline also mapped to existing device keys. This is why
counting new manifest records alone can overstate the amount of work
left for an offline build.

Other routes needed additional libraries. A longer city run finished 11,775
frames and compiled 11 shaders while playing. Its frame report identifies
two graphics recipes outside the original set, including two new shader
keys. Across the isolated recordings we found 36 further requests and
12 further graphics recipes. The [capture merger](../SHADER_KIT.md#combine-direct3d-captures-from-several-runs)
reproduced both independently assembled inventories byte for byte,
including the referenced blobs. Only Spider-Man 2 needed new libraries.
The original counts above stay fixed so we can compare compiler revisions
on the same inputs.

| Combined recordings | Standalone requests | Linked recipes |
| --- | ---: | ---: |
| Alan Wake 2 | 4,782 | 1,465 |
| Spider-Man 2 | 20,689 | 6,298 |

Capture indirect work as well as pipeline creation. Two controlled mesh
draws needed indirect variants absent from their original records. Strict
playback rejected the missing variants. Adding the two records from those
draws and preparing the archive again gave three device hits per process,
including the compute helper, with zero compiles. Keep these additional
records separate when reporting the original 7,750.

### Five more fragment programs

The expanded signed city package passed its start-up checks. One run
completed 11,775 frames. Another reached a different area and made
232 failed requests for five distinct fragment programs. The run ended
at frame 10,821 when an indexed draw failed the check for an inactive
depth/stencil view. The log does not identify the active pipeline or
the exact view on the rejected draw, so the cause remains open.

We matched each input hash and length to original program bytes in the
local game files. We then looked for a previously recorded pipeline with
the same vertex stage and state. For each miss, exactly one distinct
serialized description using the recovered fragment program reproduced
the full recipe key. All five linked on the M3 Ultra and reproduced the
exact missing shader keys in the same compiler namespace. Four recipes
have 52 source notes in total for undefined inputs to PHI nodes.
`--deny-source-notes` rejected the set.

We checked the five recipes against the same device archive twice,
with the build tools unavailable. The previous shader cache supplied
all four vertex programs but missed all five fragments. No pipeline
passed. A fresh process using the recovered libraries reopened all
nine stages and all five pipelines with zero compiles. An empty cache
missed all nine stages. The [capture check](../SHADER_KIT.md#check-a-missing-fragment-shader)
shows how to compare a new recording to a reported miss.

The four vertex requests were already in the combined recordings.
Adding the five new requests and recipes brings the two-game inventory
to **25,476 standalone requests and 7,768 linked recipes**. This includes
the five descriptions recovered by key. These checks establish which
libraries were missing. They cannot establish raster coverage, pixel
values or the result of the rejected draw.

We also built the libraries for all 7,768 recipes for iOS 26 and iOS
Simulator 26. Each target used its own cache. The replay opened every
standalone request from disk with zero compiles, and the empty cache
rejected every request. Each set of checks included the four repeated
vertex requests, which we counted only once in the total of 25,476.
Neither check linked device pipelines or ran the shaders on iOS.

### Interactive checks

We used private copies of the games and save data. The Alan Wake 2
forest rendered, responded to movement and camera input and displayed
the movement tutorial. With conversion tools unavailable, the signed
app presented 3,137 frames, loaded 1,479 shader libraries from disk
and reused 1,635 archived pipelines. It built no shaders or pipelines
during playback. We prepared its device archive before launch.

One pass sampled the floating-point bits of a
single R32_UINT image while also reading its integers. The
[paired view](../../crates/d3d12-metal/NATIVE_PAIRED_R32.md) preserves
the integer load and gives only the sample a float view. The observed
177 × 99 input contained all zeros. A separate marker and nonzero test
checked all 17,523 pixels against a matching float view. This is an
explicit compatibility choice for a mismatched declaration.

In this scene, many draws need the same large descriptor tables. The
renderer now shares verified pages during submission. It checks the
current writes, generations, conflicting spans and placement order.
The GPU still checks selected slots and reports faults for each operation.
We repeated the same forest input with warm caches before and after these
changes. No run in this table compiled a shader or a pipeline.

| Development build, in run order | Still frame interval | Moving frame interval | GPU busy while moving |
| --- | ---: | ---: | ---: |
| Before sharing across operations | 831 ms | 881 ms | 117 ms |
| With shared tables and placement checks | 141 ms | 164 ms | 95 ms |
| Repeat of the earlier build | 588 ms | 664 ms | 101 ms |
| With the additional descriptor scan changes | 110 ms | 127 ms | 103 ms |

Each row uses the median of 20 still and 42 moving frames around the
same controller input. The development player ran headless at optimization
level 1, with Metal instrumentation off. Other builds ran on the Mac.
The long intervals and variation matter. GPU work overlaps CPU work, so
these measurements cannot isolate shader execution time. They cover one
route and include changes elsewhere in the renderer.

We also joined the last run's [frame report](../FRAME_RECIPE_REPORT.md)
to the recorded recipes, including one additional live record. Nine of
the 42 moving frames had retained encoder details. In those nine examples
one mesh pipeline accounted for a median 38.8 ms of exclusive encoder
time. This includes raster and pixel work. Mixed encoders accounted for
a median 15.7 ms. Isolate the individual dispatches before attributing
that time to a compute program. Retained examples can differ from the
full window, and the independent medians do not sum to a frame interval.

We repeated the same route after adding the packed texture filters. Two
shaders can impose the same checks even if their sampler rows have
different numbers. Including those numbers in the cache key made the
renderer scan large tables repeatedly. It now checks each consumer's
samplers first and shares the result only when the effective restrictions
agree. Each submission checks the tables afresh and retains its pages
until the GPU finishes.

In two development builds differing only in this reuse logic, the median
interval fell from 316 to 108 ms while stationary and from 332 to 118 ms
while moving. Another run of the faster configuration measured 107 and
119 ms. All three processes loaded their shader and device caches with
zero compiles. The same sampling windows and shared-machine limitations
apply. These are still long frame intervals.

In Spider-Man 2 a development player reached the city, swung between
buildings and landed in traffic. Two builds completed the 4,225-frame
route without diagnostic patches. The first loaded 3,277 shaders from
disk and reused 3,235 archived pipelines. The build with the additional
fragment read checks loaded 3,221 shaders and reused 3,177 archived
pipelines. Each run allowed compilation, built zero shaders and built
48 device pipelines. The same controller inputs can produce different
camera paths and resolution changes. Other runs stopped at descriptor
or placement checks. One successful route cannot establish that all
those paths work.

With the original 6,286 recipes in a signed app, we repeated the
4,225-frame route in strict cache-only mode. Screenshots showed the
city, a swing over the rooftops and a landing at street level. The
player loaded 3,460 shader libraries from disk and reused 6,121 archived
pipelines. It built no shaders or pipelines during playback. We prepared
the device archive before launch, as in the forest test. In all eleven
reported Gather pairs, the GPU read two independent empty grids.
Those pairs required no change in image ownership.

The expanded signed app completed 11,775 frames. We saw the swing,
pedestrians and traffic at street level, and a return to the rooftops.
It recorded 3,470 shader disk hits and 6,133 pipeline archive hits with
zero builds. All 19 reported Gather pairs had two empty grids. The
frame report covering frames 11,200 through 11,699 retained none of
the 12 added recipes. The cache totals alone cannot tell us which
recipes contributed to a draw.

The [repeat that stopped at frame 10,821](#five-more-fragment-programs)
completed twelve pairs of empty dispatches and one nonempty pair
before the first cache miss. The image grew from 484 × 272 to 528 × 296.
The GPU read 258 writer groups. The first list word selected the tile
at (0, 64). The reader used its own argument buffer and launched 468
groups. The ordered checks succeeded. The run did not record the full
tile list, the preceding dispatch count or the values read from holes.

We repeated the controller sequence with a development player that
could record and compile shaders. It took a different route and finished
11,775 frames. All 3,321 shader records and 3,386 pipeline records were
already in the expanded capture. None matched the five recovered
programs. The player built 11 shaders and 60 pipelines during the run.

For frames 4,000 through 11,699, we checked the device keys, both stage
keys and their producers against the twelve added city recipes. The
recorded events showed a first submission for three of them. Two also
appeared among the highest-ranked GPU contributors. A submission alone
does not tell us whether a fragment shader ran or what it wrote.

The same executable and controller plan can also complete at the menu.
We saw this on a repeat after the first launch refused to reuse an image
without a confirmed intervening write. Two later instrumented runs
stopped at different checks. One had a one-dimensional view in heap
slot 83 where a fragment shader expected a two-dimensional array. The
other reached gameplay, then tried to clear a larger render target
overlapping an earlier image. Two compute bindings and three fragment
bindings in that list referenced the earlier image. All three fragment
bindings used the same descriptor slot. Both lists were refused before
submission, so the bindings establish no shader execution.

The city draws include a [minimum mip level of four](../../crates/d3d12-metal/NATIVE_VIEW_LOD.md)
on a sampled array. This GPU rejects the hardware view clamp. The compiler
records the sampler rows used with each eligible image. At submission the
renderer checks the actual image, its mip range and all those samplers.
An older library can use a private sampler copy when the original shader
proves exclusive use of the pair. Controlled draws with the two
original pipelines matched all 46 independently predicted results.
The default converter gave the zero-minimum control for the observed
descriptor. Each fragment shader retains six gradient qualifications.
The tests use uniform decisions within each group of four pixels.

Another pair of city pipelines samples three images through the direct
descriptor heap. Each image can have a different minimum even when
all three select the same sampler. Dropping mip levels to enforce a
minimum changes the footprint used for anisotropic filtering. In a
two-tap control the expected value was 0.875. Dropping levels gave
1.0 and ignoring the minimum gave zero. The compiler keeps the full
view and applies the selected image's minimum before choosing the
levels for each tap. The same rule applies when fixed table images use
independent samplers. A shared Metal sampler ID cannot identify the
original biases. Across eleven original recipes, 105 controlled draws
matched the predicted pixels and padding. Another 34 cases failed
admission as expected. Reopening the eleven device pipelines required
zero builds.

Two other city pipelines use explicit gradients on three BC4 arrays.
Their observed minimum levels were 3, 0 and 3. One array also supplies
the mip count and the layer count at the last level. The compiler
preserves both queries. A controlled draw matched all 16 pixels on
both targets for seven input variants per recipe. Removing the first
minimum changed the output word. Removing the third suppressed writes.
Reopening both shader libraries and both device pipelines reproduced
the pixels with zero builds. Queries for dimensions below the minimum
remain unspecified.

Four more pipelines use [a separate dimensions query](../../crates/d3d12-metal/NATIVE_HEAP_DIMENSIONS.md)
on a BC7 array selected from the heap. A clamp on that view can coexist
with queries for the mip count and the layer count at the last level.
The sampled view still needs its own permission. With controlled inputs
the original shaders returned 0, 16 and 0 visible samples at floors 0,
2 and 4. All depth values matched. An incompatible sampler limit failed
before submission. Restoring the descriptors let the same recorded draws
run.

The city streams textures with fractional minima too. In two runs the
bound BC5 array had seven levels and a minimum near 0.04121 or 0.07980.
The earlier renderer refused both. The [current sampler path](../../crates/d3d12-metal/NATIVE_VIEW_LOD.md)
clamps the request before splitting it into mip taps. This keeps the
interpolation endpoints on physical levels. Sampled views require proof
that the compiled shader does this. Reopening an older library still
refused both values. Two rebuilt pipelines passed controlled draws with
both minima, including fresh cache replay. A later city trace showed
successful admission of two arrays near 0.02772 in that fragment. This
establishes the bound descriptors. The trace cannot tell which lanes
sampled them. Positive subnormal sampled limits still decline because
the device can flush them to zero before choosing the filter.

One [fragment](../../crates/d3d12-metal/NATIVE_HEAP_LINES.md) selects
a 128 × 16 BC1 sRGB array through the direct heap
and samples it as a one-dimensional texture. Direct3D gives no portable
answer for this dimension mismatch. The native renderer warns and samples
the middle row coordinate of the first visible layer through a private
2D view. A separate build of the original fragment using the converter's
explicit array option gives the same coordinates, including layer zero.

We checked the limits of the scene evidence in two diagnostic runs with
the original converter shader. GPU copies around 39 affected draws showed
the expected root bytes and no changes to targets 0 or 3. In a separate
run, counting visibility queries reported zero passing samples on all 58
affected draws among the first 1,000 inspected. Other draws in those two
command buffers recorded 333,687 passing samples. A fragment can still
sample before discard. These observations cannot establish a pixel value
for the mismatched view.

The vertex stage can also request an array while the game binds an
ordinary 4 × 4 RGBA8 image. After checking the final descriptor the
renderer warns and exposes [one array layer](../../crates/d3d12-metal/NATIVE_VERTEX_ARRAY.md)
over the same storage. It still refuses this conversion on a view with
a nonzero minimum. A city run reached the warning. Either sample in
that vertex shader can be conditional. In controlled draws with eight
original pipeline recipes, changing the image changed 344 of 1,024
depth words per recipe. All 52 output planes matched draws using an
explicit one-layer view. A two-layer control separated the two reads.
The matching results support this choice on Metal. The mismatched
Direct3D binding has no portable expected value.

A different [binding mismatch](../../crates/d3d12-metal/NATIVE_RAW_VERTEX.md)
affects vertex data that the shader actually reads.
The vertex stage declares a raw buffer while the guest supplies a typed
R16G16_SINT view. A diagnostic draw copied the GPU descriptors, index
buffer range, constants and source data before and after execution. The
copies agreed. The 240 indices selected all 160 vertices numbered 0
through 159. The branch conditions and offsets in the original shader
select four raw words for each, covering the first 2,560 bytes of a
4 MiB view. All 160 records were distinct and nonzero. Native checks
the tracked backing and bounds, reads the words directly and warns about
the declaration mismatch. This choice has no guaranteed Windows result.

An independent GPU readback recovered all 640 words through both a raw
view and the observed typed view. With the captured indices and buffer
bytes, a controlled camera and known peer inputs, the original shader
covered the predicted 41 pixels. Changing one word raised the count to
44 through both views. The separate draw with 288 indices lacks an index
capture, so its exact range remains unknown.

One rejected city draw exposed a different problem. The guest copied a
descriptor twice before binding it to a 168-index draw. Both copies,
the final fragment input and writable color target zero referred to
the same 968 × 544 R32_FLOAT image, mip and slice. The five other
texture inputs had different owners. The pixel shader takes 16
displaced samples before its discard. The guest had transitioned that
image to render-target state. The [D3D12 state rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_resource_states)
do not define simultaneous sampling in that state. Other runs bound a
different input to the same shader.

For a [checked direct draw](../../crates/d3d12-metal/NATIVE_TEXTURE_OVERLAP.md)
the renderer can warn, end the pass, copy the actual image on the GPU
and publish that copy through a private table. The draw writes to the
original attachments. Each such draw sees preceding writes but cannot
sample its own writes. A later descriptor change still has to pass
admission. This costs a pass break, storage and a full image copy.
The rejected recording gives no reference pixels for this choice.

In a later instrumented city run, two consecutive draws bound the
private copy. We read back the table address and slot from the
GPU, checked the successful submission and compared both copies with
the original target immediately before each draw. Each copy matched
all 2,106,368 bytes, with 397,396 distinct 32-bit values. Another
run gave a third exact copy with 491,583 distinct values. All five
color attachments and both depth and stencil stayed byte-identical
across each draw. The captures establish the bindings and copy
contents. They cannot tell us which fragments sampled the texture.
With controlled inputs, the two original pixel programs did change
the expected packed normal when we varied that input. The extra
readbacks and pass breaks make the city capture unsuitable for timing.

A separate [ordering regression](../../crates/d3d12-metal/tests/gpu_native_bindings/handoff/sample/transitions.rs)
reproduced with an ordinary image and defined accesses. After a compute
write, two transitions through a shader read state led to an immediate
copy. No intervening shader ran. In one baseline run 36 of 36 immediate
copies returned stale texels. A later download after completion was
correct. Retaining the original producer inside one list still left a
failure when we recorded the consumer list first and submitted it last.
The [planner](../../crates/d3d12-metal/src/metal/cmdlist/transitions.rs)
now carries the missing dependency through encoder and list boundaries.
All 216 copies and controls passed in the focused rerun. Tracking costs
memory per list and can add waits or retain a barrier-only command buffer.

During city loading, [successive draws can share a render pass](NATIVE_DRAW_PASSES.md)
when their attachments and read-only inputs allow it. In a controlled
512-draw test, sharing reduced both the pass count and full waits from
512 to one. Readbacks agreed. Two diagnostic city runs each recorded
208,712 direct binding groups across 32 busy presentation intervals.
Forcing separate passes averaged 6,563 draw passes per interval. Sharing
averaged 182. The detailed work counts differed in every interval and the
screenshots showed a loading indicator. These runs only illustrate the
change in pass count. They do not measure gameplay speed.

### What happens when the resolution changes

Some city submissions use different textures at the same heap offset.
For example, a compute pass reads 120 × 68 × 64 history volumes before
the next pass writes 115 × 65 × 64 volumes there. The trace shows state
transitions with no intervening aliasing barrier. Under the
[D3D12 advanced placement model](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource),
two accesses through different owners of those bytes need a barrier
inside one execution of the command lists. The differently shaped
opaque textures also fail the
[conditions for inheriting data](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance).
Any execution that supplies missing ordering is a compatibility choice.
An exact replay of an isolated dispatch cannot validate that choice.

The native renderer reports each such transfer on an accepted submission.
It still checks the final descriptors, protects the old allocation until
its last use and orders the GPU work on both sides of the transfer. A
state transition alone gives no permission to reuse storage. The kind
of write matters.

* For the volume copy, both the original and optimized shader must cover
  the entire new image. When coverage depends on an offset in a constant
  buffer, the GPU checks the actual origin. Failure suppresses the copy
  and fails the queue. The source and destination must also pass the
  ordinary checks for simultaneous accesses. When resolution increases,
  the [growth check](../../crates/d3d12-metal/NATIVE_IMAGE_GROWTH.md)
  covers the extension through the end of the allocation,
  including padding. Pending work, an occupied range or an outstanding
  grant there can rule out reuse. A registered image at the same base
  can be idle. The renderer checks its identity and history before
  allowing growth past it. A return to a previously used smaller
  volume also requires a complete replacement and ordered queue
  history. The larger owner still occupies the suffix.
* An [occlusion pass](../../crates/d3d12-metal/NATIVE_SAMPLED_HANDOFF.md)
  samples an intermediate image and overwrites every channel of a
  differently sized destination. An earlier indirect pass may read the
  old owner and write that intermediate. The renderer checks the live
  link even if the indirect dispatch ends up empty. It requires a
  confirmed earlier write to the old owner and ordered histories on the
  same queue. For this complete overwrite, the incoming image may have
  been used more recently. Its previous bytes cannot contribute through
  the destination. This gives no guarantee about the intermediate if
  the earlier pass read undefined bytes. Across two city traces we
  joined four such transfers to the prior write, the live operands
  and successful completion. Three had a more recent use of the
  incoming image. All four reduced the resolution. The GPU tests also
  exercise growth, including two sizes with the same allocation size.
  If a later contact with the old owner establishes no write, a shrink
  can sometimes use a confirmed whole clear on a third, non-equivalent
  placement. The renderer still checks the earlier write, the sampled
  input and the full direct overwrite.
* A [full color clear](NATIVE_PLACED_COLOR_CLEAR.md) supplies its own
  replacement value. The renderer can apply the requested clear after
  a qualified read of a different image at the same placement. An
  [indirect dispatch](NATIVE_PLACED_INDIRECT_CLEAR.md) might read the
  old image even when the host cannot
  tell how many groups will run. The renderer orders the full clear
  after that possible read, including across a checked temporal pass.
  A typed UAV clear needs both the recorded staging view and the final
  shader-visible descriptor. A smaller clear leaves the old allocation's
  remaining range occupied. No value transfers between the two images.
  In one city run we traced a 528 × 296 to 484 × 272 change through
  both clear descriptors, the actual submission, successful completion
  and the resulting write history. We did not read back those pixels.
  Two other clears in a rejected submission established no writes.
* A [fragment shader](NATIVE_PLACED_FRAGMENT_CLEAR.md) can also sample
  a packed color image before a whole render-target clear replaces it.
  In a city trace two draws bound the same image at t32. A request to
  clear a larger image at that placement stopped the submission. The
  renderer now checks the issued draw, its linked stages and the final
  whole view. It orders the actual clear after the possible read. A
  controlled draw with an empty scissor passed no samples and left its
  output intact. The clear still had to run. Neither a binding nor a
  later clear establishes the values returned by an earlier sample.
* A [returning R16_FLOAT attachment](NATIVE_RENDER_LOAD.md) can request
  a load even though another image at the same address has invalidated
  its contents.
  For a narrowly checked direct triangle, the renderer can count
  passing samples. It checks that the original shaders and draw state
  require a red write for a passing sample. A positive count proves
  a write only after every part of the submission succeeds. Even a
  count equal to the pixel count cannot prove that every pixel changed.
  Overdraw can leave holes. When that write follows every use of
  the returning image, the renderer can choose zero for its unspecified
  contents at an ordered temporal pass boundary. It issues an actual
  clear before the original load, warns and protects the larger placement
  in either resize direction. Two instrumented city runs each grew
  from 484 × 272 to 528 × 296 and shrank back. For all four switches
  we joined the last use of the returning image to a later witnessed
  write, the initialization before the load and successful completion
  of all three parts. The traces do not establish which pixels changed
  or how many groups the intervening indirect dispatch launched.
* A [conditional store](../../crates/d3d12-metal/NATIVE_IMAGE_WITNESS.md)
  may skip most of the image. The renderer can initialize discarded
  storage to transparent black for a fresh target or one whose contents
  an earlier incompatible write has invalidated. The second case needs
  successful GPU completion and a confirmed write after the target's
  last use. A possible write alone proves nothing. When a branch at
  the origin supplies that proof, a GPU check reads the actual inputs.
  If a required check fails, it suppresses the initialization and guest
  dispatch and fails the queue. Later encoded commands can still run.
  A smaller new image can occupy a proven prefix. The remaining bytes
  stay occupied and give no further permission to reinterpret the old
  image.

See the [image ordering checks](../../crates/d3d12-metal/NATIVE_IMAGE_HANDOFF.md)
for the allocation and queue requirements. The image history experiment
below shows how the choice of black can affect later sampling.

The renderer also checks work outstanding on other queues. In one
refused submission a copy queue held two aliasing barriers with both
endpoints null. None of its storage overlapped the proposed replacement
or the intermediate. Treating those barriers as accesses to every heap
blocked submission on the direct queue. They still order accesses within
the submission.
Across submissions the renderer now checks actual ranges, named
endpoints and any work whose storage it cannot bound. A separate test
held a copy queue open across the transfer. Adding an overlapping named
endpoint restored the refusal.

A sparse dispatch illustrates the danger of assuming a complete write.
In the original stream the queue refused an overlap before submission.
We then requested explicit ordering and discards for selected histories
in two diagnostic runs. Both ran 5,827 groups from a GPU tile list.
Of those tiles, 41 fell completely outside the image and 84 crossed an
edge. The shader covered 367,616 of 474,720 pixels. In both outputs all
107,104 pixels outside that set kept their prior bytes. Eight retained
color pixels were nonzero. A separate earlier clear still defined the
other output. Each transfer therefore needs evidence for its own target.
The changed runs cannot tell us what the refused submission would have
written.

The [tiled transfer](../../crates/d3d12-metal/NATIVE_TILED_HANDOFF.md)
checks the live indirect arguments and tile list on the GPU. At least
one tile must reach the image. In a reconstruction, initializing the
invalidated color to black reproduced every written pixel and the
entire independent output. Eight unwritten pixels differed from the
diagnostic recording. Changing those eight alone had no effect on the
next dispatch we checked. Changing all the holes to a different finite
color changed 5,708 pixels in one output and 263 in the other. A
projection of the later shader's reads identified 5,102 relevant holes.
Changing only those reproduced both perturbed images. Changing only
the other 102,002 reproduced both original images. The discard choice
can therefore affect later work.

In a separate refusal the destination had last been touched at startup.
Its possible reader had no qualifying newer write. We found an actual
whole UAV clear of a larger image at the same offset, after the last
destination enqueue. We traced 1,699 apparent gaps in this history to
offscreen presents with unplaced back buffers. The
[independent clear check](../../crates/d3d12-metal/NATIVE_TILED_HISTORY.md)
requires continuous tracking, a retained larger placement, successful
completion of the clear and ordering on the same queue. Generic raw
submissions break that proof. A verified private present still goes
through normal submission. This history supplies no tile coverage.
The GPU must separately check the actual list. Only a full sampled
overwrite can use a smaller independent clear.

Two later city runs exercised the **larger** clear rule four times in
three submissions. Each time we joined the exact reader, destination
and clearing allocation to the same queue. The last destination enqueue
preceded the actual whole UAV clear. We checked the visible handle,
completion, live placement registrations and reservations, then the
new GPU tile result and submission outcome. The lists contained 1,568,
1,401, 3,901 and 3,901 entries. Each had an in-bounds tile. These checks
establish the ordering and a real write. They cannot establish values
in unwritten pixels. Both runs later stopped at separate color clears.

A second dispatch writes zero to one target using the same tile list.
It leaves the same 107,104 holes. Black initialization differed from
32,864 of those retained pixels. Replaying with the recorded initial
values reproduced both writers' outputs. Both initializations agreed
on every selected store and on the independent peer. These tests used
reconstructed inputs. The earlier reader still differed from its
historical output at 3,250 pixels even with explicit ordering.

An indirect command can also do no work. In 16 diagnostic pairs a
later writer and reader used **different** argument buffers. Each GPU
grid was (0, 1, 1) and all output bytes survived. Those recordings had
additional alias barriers and discards. The original submission failed
before execution, so the corresponding live counts were unknown.

We then ran with the original guest commands and checked the arguments
on the GPU at each command. When a supported indirect dispatch could
only proceed safely with zero work, the renderer held its launch count
at zero and required a valid empty grid in the completion report.
A missing report or nonempty grid fails the submission. Empty work neither
initializes the output nor transfers ownership. As with other late GPU
errors, there is no rollback of commands already queued.

At each of eleven reductions from 960 × 540 down to 484 × 272, we
observed two nonempty tiled writes followed by two empty commands.
All 44 GPU checks passed. At the first reduction the two
writers each had 5,850 groups. Both later grids were (0, 1, 1) at
different addresses. This run subsequently rejected an overlapping
3D texture candidate. The results apply to the completed submissions.

During two later increases from 484 × 272 to 528 × 296, the GPU read
nonzero counts for the same writer. It observed 86 × 1 × 1 in one run
and 545 × 1 × 1 in the other. The older renderer withheld both launches
and reported device removal. Neither report tells us the next grid or
which tiles were in bounds.

For eligible [adjacent Gather dispatches](../../crates/d3d12-metal/NATIVE_GATHER_PAIR.md), the
renderer can prepare for both outcomes. It requires a confirmed write
to the overlapping image since the destination was last used. The GPU
must also find an in-bounds tile in the writer's current list. Only then can the
renderer initialize that destination to transparent black and run the
original shader. The next dispatch checks its own arguments when it
reaches the GPU. If the first grid was empty, the second must be
empty too. If the additional proof is unavailable, both commands
still have to prove zero work independently.

We exercised the original shaders with constructed lists at both
nonzero counts. The selected entry at index 64 was in bounds. The
guarded outputs matched explicit ordering and black initialization.
Changing the explicit fill to 0.75 changed 1,024 downstream color bytes
and 128 single-channel bytes in each case. The choice of fill can
therefore affect later output. These controls cannot recover the list
contents of either failed submission.

Across two later instrumented runs we observed three pairs with
(0, 1, 1) at distinct addresses for both commands. All six checks and
their physical submissions succeeded. These observations exercise the
empty path only. They give no evidence of a nonempty transfer at either
of the earlier failures.

The second run then returned from 528 × 296 to 484 × 272. We confirmed
a whole clear of the larger image after the last use of the smaller
one. The first implementation only allowed a nonempty pair during
growth. Its empty check observed 405 × 1 × 1, kept the launch at zero
and reported device removal. All three physical parts of the submission
completed successfully. The ordered check still failed. Neither the
actual tile list nor the following grid is known for this instance.

We also observed a nonempty pair in a signed city build with the
growth-only implementation. The image grew from 484 × 272 to 528 × 296.
The GPU saw four writer groups. The first list entry selected the tile
at (520, 0), inside the destination. The reader fetched its own grid
at a different address and launched 48 groups. Both checks completed.
The two shader libraries matched the release inventory byte for byte.
A later command on a different heap required an empty grid and
reported 154 groups.
The renderer withheld that launch and stopped playback. The earlier
success tells us nothing about the later list or the values of pixels
outside the tiles.

The renderer now checks returns to a smaller destination as well.
It checks the entire larger allocation, including padding and the part
beyond the smaller image. Any retired placement on that heap prevents
this optimization because the renderer cannot reconstruct its history.
The renderer considers at most one pair per submission, giving growth
priority. If the placement history is insufficient, both commands
still have to prove zero work. A nonempty grid with no in-bounds
writer tile remains an error.

We ran the three original programs with constructed grids of 2, 405
and 6 groups. The writer found an in-bounds tile at list index 64.
Across 24 trials in each of three processes, all 279 image readbacks
matched the independent calculation or the corresponding explicit
control. Both fresh cache-only players loaded three libraries and
compiled none. Changing only the explicit fill from zero to 0.75 changed
440,064 bytes in the incoming image, 1,024 downstream color bytes and
128 single-channel bytes.

In a separate instrumented city run, 14 shrinking pairs and three
growing pairs completed. Every command in those pairs read (0, 1, 1)
from its own argument address. No pair ran a shader or changed image
ownership. A later, unrelated submission failed the ordered completion
check after 4,570 frames. Metal reported success for its command buffer,
but the renderer withheld all five write confirmations. The trace lacks
the callback timestamps needed to explain the failure.

We repeated the route with timestamps for callback arrival, processing
and completion. All 39 sampled checks passed, including eleven empty
pairs on the way to a smaller image. The longest sampled wait from
the ordered report to the final decision was 2.96 ms. This measures
callback timing on the instrumented run. The earlier failure remains
unexplained. The repeat stopped at the incompatible view in slot 83
after 4,836 frames.

Depth provides a useful example. A whole copy reads the smaller packed
depth and stencil image. A depth clear then names a larger overlapping
image. A later compute shader needs stencil from the smaller image.
The intervening draws use memoryless attachments and have depth and
stencil tests disabled. The renderer can [defer the clear](NATIVE_DEPTH_COPY_REUSE.md) until after
those reads when it proves that no intervening operation needs the
larger allocation. It initializes an unspecified replacement stencil
to zero only on this path and reports the choice. A later read could
observe that value.

We also ran a diagnostic control that gave the larger depth image its
own storage and added explicit ordering for other overlaps. We read
both planes on the GPU at the copy and at the shader. The source, copy
and shader input agreed on all 1,898,880 pixels. No stencil value had
bit 7 set. The mask output was zero throughout, so checking only that
output would have missed many possible corruptions of either plane.

In a second diagnostic run the two depth images shared the original
heap and offset. We kept extra barriers for other images so the queue
could run. Again, both planes agreed at the copy and the shader. This
time eight pixels had bit 7 set. The shader returned 77 at exactly
those pixels and zero elsewhere. The runs used different frame inputs.

Two further shared-placement checks joined both actual GPU addresses,
the final descriptors, the constant buffer and the order of the clear.
The selected dispatches read zero and nine set bits respectively.
Both masks matched at every pixel. In the latter run we also read all
10,368,000 bytes of the replacement planes after the clear. Both were
zero. These checks cover the selected order within one recording. In
58 of 629 traced transfers the old stencil read appeared in a later
submission, after the renderer had already issued the overlapping clear.

We checked this order in another diagnostic run with the other history
transitions still explicit. A signal separated the submissions. In 19
sampled pairs, the independent copy retained both planes, but the older
placement had changed by the time the shader read it. The output
matched the damaged stencil bit test at all 10,005,248 pixels. It
differed from the prediction using the copy at 389,120 pixels. Delaying
the clear within one list cannot protect these reads. The source gives
no portable inheritance guarantee across this overlap.

For a later read-only submission the renderer now requires evidence
that the independent whole copy is intact, the larger replacement
still contains the exact clear and both operations are ordered on the
same queue. It copies both planes back to the smaller placement, runs
the original work and repeats the identical whole clear on the larger
placement. It checks the physical completions and GPU reports before
publishing success. This compatibility behavior keeps the original
bindings and reports the additional work. Unsupported reuse can still
fail. An error cannot undo work the GPU has already received.

We checked 83 such recoveries with logging alone and 46 in a second
run with readbacks. These diagnostics kept the extra transitions on
other history images. In the second run every restored plane matched
the independent copy. Every replacement depth and stencil byte
matched the requested depth and chosen stencil before and after the
read. In 23 cases we also followed the exact slots and constants to
the shader. Its mask matched the copy-based prediction at all
12,111,616 pixels, including 1,416,110 set results. These runs had
different inputs. They check the chosen behavior against each run's
own preserved image.

### What the captured dispatches returned

The [replay tool](../../crates/d3d12-replay) restores the recorded inputs,
runs the kernel and compares every retained byte, including unchanged
ranges. The following checks use original dispatches. They cover particular
inputs. The compiler and renderer tests also use authored resources to vary
branches, descriptors, scheduling and error paths.

Across both investigations we checked 50 distinct files covering 40
recipes. The [batch check](../../scripts/check_dispatches.py) counts
files by SHA-256, so two copies of one blur recording count once.

| Saved inputs | Native match | Different bytes | Missing texture fault |
| --- | ---: | ---: | ---: |
| Earlier timing investigation, including excluded inputs | 13 | 4 | 0 |
| Targeted cases below | 8 | 23 | 2 |
| Total | 21 | 27 | 2 |

Only 15 of the matches include a byte that changed during the original
dispatch. Six unchanged captures would also match a no-op. Each
classification held in a fresh cache-only process, though some failing
images varied between runs. All 50 empty-cache controls refused the
requested shader. Guarded replay skipped the original library in 13
cases. Of the other 37, the original library itself differed on three.
We keep those failures too.

One previously timed city fog dispatch now **fails by 1,171 bytes** out
of 137,100,288. We kept its original expected image and excluded it from
the new timing set. The change first appeared when native code started
filtering two 32 × 32 × 64 `R11G11B10_FLOAT` volumes from their individual
texels. The recorded library and a fresh linear converter build both
matched. With the optional optimization passes on or off, native
differed in 1,134 output words. Each of the 1,135 differing channels
moved by one packed code.

An independent calculation using the original inputs reproduced all
262,144 native words. Changing only the two filtered values per pixel
to direct Metal sample readbacks reproduced every captured word. A
separate shader exposed the samples themselves. Across 1,572,864 RGB
components per implementation, native agreed with the calculation and
the converter agreed with direct Metal. At pixel (416, 0) both paths
used weight 17/32, yet the red result crossed a packing threshold.
Exact rational arithmetic also confirmed the native samples at all
disputed pixels. The full dispatch uses fast arithmetic, so this
experiment explains these bytes without establishing a unique result
on other hardware.

In the targeted set, eight of thirty-one byte comparisons matched exactly.
Twenty-three differed. Each outcome repeated with a fresh cache-only player.
Two more recordings deliberately omit needed textures and fail on the
GPU. Empty shader stores miss all thirty-three requests. These counts
describe the selected cases, which include known failures.

| Dispatch | Exact native comparison with the recorded GPU bytes |
| --- | --- |
| Mip generation | Matched all 19,726,188 bytes. Changing the GPU-visible level to one outside the proof faults before the guest signal. |
| Wind, both predicates zero | Matched all 145,753,216 bytes, including 476,255 changed bytes. |
| Two-channel half-float blend | Matched all 10,819,482 bytes. The 553 changed bytes only affect signs of zero. A separate nonzero control checks the rounded pairs and their dependent mask. |
| [Unsigned pair sort](NATIVE_RG32_BUFFER.md) | Matched all 142,606,336 bytes, including the 49 changed bytes in an 8 MiB typed buffer. An independent sort reproduced all 26 pairs, including the order of equal keys. |
| Single-plane compression | Matched all 139,838,557 bytes. The output changed by 8,192 bytes. Five unused texture slots held typed buffers. |
| Volume history copy after a resolution change | Matched all 141,872,128 bytes in isolation. The two destinations changed by 2,448,173 bytes and matched the corresponding sources. This test starts from the recorded inputs and omits the preceding use of the same heap memory. |
| Image history copy | Matched all 143,003,876 bytes in isolation, including the original contents of pixels the shader left unwritten. |
| Stencil mask | Matched all 145,611,008 bytes in isolation. The dispatch replaced 116,080 nonzero bytes with zero. |
| Volume history update | Mismatch in 16,594 and 13,427 bytes in the two outputs. The original library reproduced all 148,147,200 bytes. |
| Image history update | Mismatch in 97,820 bytes of one output. The original library reproduced all 146,487,268 bytes. |
| Motion blur downsample | Mismatch in 427 color bytes and 373 bytes of a two-channel output. The original library reproduced all 161,795,232 bytes. |
| Motion blur temporal update | Mismatch in 9,360 bytes in the packed color target. The original library reproduced all 144,361,568 bytes. |
| Weather particles | Mismatch in 192 of 585,365,056 bytes, all in one buffer. The capture contains a cube view mismatch, so the checked reader skips reference execution. |
| Three history outputs | Mismatch in 21 packed color bytes and 2 and 1,106 bytes of two masks. The original library reproduced all 140,893,708 bytes. Both paths overwrite all three images. |
| Wind, earlier input | Mismatch in 757 red half-floats, one representable step each. |
| Direct lighting | Mismatch in 2,823,399 of 208,679,032 bytes, across two outputs. |
| Shading | Mismatch in 83,639 of 586,316,824 bytes, across two outputs. |
| Skinning | Mismatch in 1,799 bytes. Each changed packed field moved by one code across 1,785 affected vertices. |
| Bounds | Mismatch in 31,236 bytes, affecting 19,209 of 27,154 records. |
| Triangle selection | Mismatch in the output order. All 1,159 members, counters, guards and the order inside each of 68 wave reservations agreed. |
| Packed 2D outputs | Mismatch in values and membership. Native returned 833,768 records and the original library returned 841,235. Even the original library changes the output order on replay. |
| Packed volumes | Mismatch in 18,701 and 147,079 bytes in two images. The original replay matched all 637,302,024 captured bytes. |
| Single cube | Mismatch in 1,898,748 of 590,892,544 bytes. The shader declares a cube and receives a one-cube array. |
| Fog with a cube and a single-layer view | Mismatch in 194,741 of 570,099,264 bytes on the 8 × 8 × 32 dispatch. The two output volumes differed in 194,713 and 28 bytes. |
| Array mip stores | Mismatch in the texture. The recording left all 134,916,800 bytes unchanged. Native wrote lower levels. |
| Two-channel array mip stores | Mismatch. The same kernel on an RG8 image left all 145,402,562 captured bytes unchanged. One native run differed in 2,794,154 bytes of the lower levels. |
| Packed RGB array mip stores | Mismatch. Three native executions differed in 1,042, 1,114 and 1,102 of 136,314,392 bytes. All differences were in the texture. |
| Light-shaft integration | The original library reproduced all 147,707,904 bytes. Native differed in five bytes of the output. All three inputs matched. |
| Six image faces | Mismatch in 390,361 of 136,838,592 bytes, confined to the compressed output. Each of the 24,576 written blocks differed from the observation. |
| Single cube sampled as an array | Mismatch in 82,786 of 136,401,728 bytes. Both inputs matched. All differences were in the output mip chain. |
| Half-resolution normals | Mismatch in 6,983 bytes in one half-float output. The other eight resources matched. The recorded library reproduced all 141,820,000 bytes. |

Run `d3d12-replay --dispatch FILE --native --json` to save the
[per-resource comparisons](../../crates/d3d12-replay/README.md#save-an-exact-comparison).
Both a completed mismatch and an execution error fail the command.
The following controls help explain the differences. They leave the
original verdicts intact.

* **Volume history.** The update reads two 120 × 68 × 64 histories.
  Replacing either one changed all 478,400 voxels of the corresponding
  115 × 65 × 64 output on both backends. The other output stayed
  unchanged. Changing only the columns and rows outside the new extent
  still affected 41,920 voxels. Setting the blend weight to zero removed
  both dependencies. Every differing packed component in the original
  comparison moved by one representable step.
* **Stencil mask.** The shader loads bit 7 from every stencil texel.
  None of the 1,898,880 texels in the recording had that bit set.
  A replay that returned zero for every read could therefore pass this
  comparison. Setting the bit in a checkerboard on a copy of the input
  produced 949,440 output bytes of 77 and as many zeros on both paths.
  Changing the mask weight to 0.25 changed those 77s to 64s. These tests
  start with a complete texture. Preservation across overlapping
  allocations needs a separate check in the command stream.
* **Image history.** The copy writes depth at every pixel. A tile test
  skips color at 267,488 of 474,720 pixels, as two different starting
  colors confirmed. Starting the color target at transparent black
  changes 8,900 retained pixels on both backends. The update samples
  depth at a point and blends neighboring colors. In a control with the
  earlier hardware filter, changing just one old color at negative depth
  affected a sample whose point depth was positive. Each dispatch was
  recorded separately. These checks cannot identify which changes reach
  a frame.

  The earlier filter differed from the recording in 43,813 bytes. A
  midpoint test explains why a smaller mismatch can still hide a defect.
  Between 0.5 and 0.50048828125 the hardware returned the upper endpoint
  on an RGBA16 float texture. The exact midpoint, 0.500244140625, is
  representable in the shader's float result. All 255 interior weights
  on the tested grid lost precision. The [native half filter](../../crates/d3d12-metal/NATIVE_HALF_FILTER.md) reproduces
  those weights and the independently calculated history image, while
  increasing the byte count in the table. We retain the strict failure.
* **Weather particles.** The cube and the overlapping color history
  feed a different output from the buffer that failed comparison. Of
  the 192 differing bytes, 188 come from threads that index past a
  256-byte constant buffer view. Changing the next 96 backing bytes
  left the native result unchanged. Moving those bytes into a valid
  cell in separate controls reproduced the corresponding recorded
  values. This is evidence about the observations. It gives no reason
  to let the native reader escape the view. Four low bytes still differ
  for accesses inside the view but beyond the declared two cells.
* **Three outputs.** Complementing each destination before dispatch
  left the results unchanged. Setting motion to zero produced three
  zero images. On the recorded input the packed color differences
  affected 19 pixels. Every differing mask byte was zero with the
  converter and one with native.
* **Wind.** The [inactive view checks](../../crates/d3d12-metal/NATIVE_INACTIVE_SRVS.md)
  read the actual uniform on the GPU. Supplying compatible views preserved
  each backend's result. On finite controls, separate and contracted
  multiply-add models predicted the two outputs. The earlier capture also
  contains nonfinite constants. Its largest observed difference was
  0.000030517578125.
* **Skinning and bounds.** Source-order binary32 arithmetic reproduced
  every native output byte. Contraction, reassociation and independently
  measured fast operations on this device reproduced the recorded bytes.
  These models infer how the results arose. The largest center component
  difference was about 0.00001526 and the largest radius difference about
  0.00000859. A controlled plane decision flipped. Two wave leaders can
  store the same bounds. Even a separate single-writer test retained the
  numerical differences. On the matching contracted radicands, 643 of the
  measured reference square roots exceeded one ULP of the real root.
  Treat visibility and packing thresholds as open questions on new inputs.
* **Triangle selection.** Independent atomic reservations can change order.
  [Partial texture capture](../../crates/d3d12-replay/TEXTURE_SUBSET.md)
  retained 1,250 slots and omitted 261,918. Two smaller captures faulted
  when the GPU selected an omitted entry. Different invocations can
  report first on replay. We checked the reported shader, register and
  heap slot against each file's omitted ranges on both runs. Both
  captures count as execution failures. All candidate textures in the
  successful dispatch were opaque. Separate [sampler tests](../../crates/d3d12-metal/NATIVE_SAMPLER_LOD.md)
  exercise fractional bias and found reference disagreements.
* **Packed 2D outputs.** The snapshot includes an explicitly created
  null Texture2D input. The original replay matched all resources apart
  from the order of the records in the index buffer. Native also differed
  in 13,311 and 1,757 bytes in two images. Applying the current coordinate
  grid to the R16 point samples affected 2,594 pixel coordinates relative
  to the earlier native run. The resulting list lost 122 records, gained
  141 and changed the weight of 1,054. The CLI
  reports both comparisons when the reference completes with different
  bytes and the user requests native replay. Repeating the 2D and volume
  dispatches with wider outputs in the earlier build isolated differences
  before the packed stores. Narrowing each producer's own values reproduced
  its stored bits. An independent evaluation of the DXIL with measured
  Metal operations reproduced the earlier native images and record
  membership. Some lanes had nonfinite intermediate values. Changing
  packed spatial filtering left the first dispatch's image differences
  unchanged and increased the volume differences from 258 and 1,755 bytes.
  For the volume shader a separate evaluation decoded the original texels
  and reproduced all 27,083,934 sampled RGB components, both wide outputs
  and both packed outputs. Substituting measured hardware samples at the
  six relevant sites reproduced the earlier native bytes.
* **[Single-plane compression](NATIVE_DISPATCH_BOUNDS.md).**
  This dispatch has one thread along Z in
  each group and one group along Z. The switch on that coordinate can
  only select the first image. Both the original and optimized control
  flow must prove the exclusion. Replay retains the original buffers.
  Flipping each unused buffer left the output unchanged. Editing one
  4 × 4 patch of the selected image changed exactly its 16-byte block.
  The original image was uniform, so normalization can encounter 0/0.
  The exact match describes this device. A separate nonuniform input
  avoided the zero denominators and matched all 1,024 independently
  predicted blocks on both paths. Two earlier captures had null
  views in those buffer slots. One changed no bytes. Neither is counted.
* **Lighting and shading.** The two original converter replays reproduced
  the captures. The byte disagreement increased when native filtering
  retained more precision. With only the cube correction, the two
  comparisons differed by 2,364,915 and 27,403 bytes. Applying the
  [packed filter](../../crates/d3d12-metal/NATIVE_PACKED_FILTER.md)
  to the 2D and volume samples changed all four
  outputs. A CPU model checked 1,053,889 reflectance samples, 1,531,540
  volume samples and 1,130,773 cube samples against GPU readbacks bit for
  bit. Combining those samples with measured intermediate terms and
  packing the results reproduced all four native images.
* **Distance and color can change together.** In the shading comparison,
  22,593 of 831,746 written distances differ from the capture. The shader
  took a different branch at 68 pixels. At 59 of them, filtering changed
  which of two colors had the larger squared length. Nine crossed a later
  threshold. Eleven stored distances switched between zero and 4,272.
  All 52 differences above 1,000 coincided with color changes. A separate
  double-precision sum on the same spatial grid agreed with every native
  branch decision. Finer coordinates can change those decisions again.
  These intermediate images show a risk of visible differences. Neither
  capture passes exact comparison.
* **[Single cube](../../crates/d3d12-metal/NATIVE_SINGLE_CUBE.md).**
  The native implementation exposes the six selected faces as one cube
  in a private table. A separate GPU predicate excludes an inactive
  array read. Before the half filtering change, with matching views on
  both backends, the two images in
  the listed capture still differed by 459 and 38 bytes, at 427 and 14
  texels respectively. Each differing channel moved by one packed code.
  On an earlier input, correcting either or both view shapes left every
  native byte unchanged. Changing the selected BC6H data affected
  514,080 texels on that earlier input.
* **[Fog](../../crates/d3d12-metal/NATIVE_SINGLE_SLICE.md).**
  Two additional recordings of the larger 30 × 17 × 32 dispatch also
  differed from the recorded output. Set `PORT_D3D12_DISPATCH_GROUPS=8,8,32`
  to select the smaller grid before the recorder counts occurrences.
  Here native also presents a 2D view to the shader as a one-layer array.
  Correcting all three view shapes, including an inactive input, left
  every native byte unchanged. With those matching shapes the original
  converter's output changed by 194,641 bytes in the first volume.
  Before the half and BC6H changes, the two backends still differed by
  324 and 28 bytes. Each differing finite channel was one packed code
  apart.

  We also evaluated the original DXIL for both this dispatch and the
  single cube above on that earlier build. A CPU model reproduced all
  755 disputed native
  words with matching views. Using isolated Metal operations for
  sampling and math reproduced all 3,526,656 native RGB components
  before packing. Truncating each backend's wider results reproduced
  its own packed stores. Some differences are sensitive to contraction
  and reciprocal rounding, but the experiments do not identify every
  converter arithmetic choice. The first depth slice reaches nonfinite
  directions after normalizing zero. Treat its results as observations
  on this device.

  [BC6H decodes to half precision](NATIVE_DECODED_FLOAT_FILTERING.md).
  Filtering those decoded values in
  hardware lost precision even on a single face at one mip. A ramp
  between two constant blocks disagreed with float interpolation at
  all 255 interior weights. Filtering the decoded taps in the shader
  matched the ramp. On both captured dispatches it also reproduced the
  result of expanding the input to RGBA16 float. With matching views,
  the current native and converter results differ by 10,808 and 45 bytes
  in the single cube outputs and 900 and 28 bytes in the fog outputs.
  The independent finite calculation predicted 1,157,184 packed words
  across these inputs. Both comparisons still fail.
* **[Array mip stores](../../crates/d3d12-metal/NATIVE_ARRAY_UAV.md).**
  The capture retains the original single-image
  views and four explicitly written null UAVs. Native uses private
  one-layer array views. Two real outputs address mip 5 through slots
  with different coherence declarations. Writers can race, and the
  counter alone cannot publish their data. The original dimension
  mismatch gives no portable reference. A control with matching arrays,
  disjoint outputs, six levels and exactly representable input values
  matched the independent reduction. With the original data, separate
  reductions using the precision of each path accounted for all 87,360
  uncontested texels, including untouched data. This excludes the
  overlapping mip and the two levels that depend on publication.
* **Two-channel mip stores.** The RG8 capture has one explicitly written
  null. It targets 1,024 mip-5 texels through two different outputs.
  Repeated native runs also differed in levels 7 through 11. With matching
  array views both compilers write the texture. A fresh reference
  capture preserved the explicit null and the original placements. Splitting
  the outputs and stopping after six levels removed the conflicting
  writes and the dependence on cross-group publication. Independent
  reductions then reproduced every byte with full float precision for
  native and half precision for the reference. The two results still
  differed by up to one code per channel, affecting 298,772 bytes.
  Changing the input to exactly representable group endpoints gave
  identical results on all 145,410,754 bytes of that separate control.
* **Packed RGB mip stores.** This six-layer dispatch uses the same kernel
  with a different grid and seven explicitly written null views. One null
  occupies a gap in the shader's selections. Both the original DXIL and
  the compiled access records must prove that gap. The recording itself
  changed 522,848 texture bytes. In 16 more executions only the two
  writers' shared 4 × 4 region at mip 5 varied on each face. Outside
  those regions the same 979 bytes differed on every execution. Both
  candidate writes appeared in the shared regions. Splitting the outputs
  and stopping after six levels still gave 1,002 differing bytes, with
  independent full and half precision calculations reproducing each
  result. A separate input with exact endpoints matched on every byte.
* **[Light-shaft integration](../../crates/d3d12-metal/NATIVE_PACKED_DEPTH.md).**
  A control exposing the depth sample
  matched the independent lookup at all 518,400 pixels on both paths.
  A wider output showed that the two paths already differed before
  conversion to half. Truncating each path's values reproduced every
  green word, including the five adjacent half values that disagreed.
* **[Six image faces](../../crates/d3d12-metal/NATIVE_SELECTED_IMAGE.md).**
  The application supplies a single slice of an
  array where the shader declares a 2D image. Giving each face a
  matching 2D view left the native output byte-identical. Rotating
  the descriptors rotated the output blocks. With matching dimensions,
  even the reference differs from its original observation on every
  block. Comparing the two matching-view outputs still leaves 913
  different bytes in 164 blocks. Decoding the compressed images on the
  device gives 603 different texels, with maximum absolute component
  difference 0.13671875. A descriptor fix alone cannot resolve that
  difference. A CPU evaluation of the shader using separately measured
  Metal operations reproduced all 24,576 native blocks. Changing the
  arithmetic order reproduced most of the reference differences, but
  left five blocks unexplained in the matching-view comparison.
* **[Single cube sampled as an array](../../crates/d3d12-metal/NATIVE_CUBE_ARRAY.md).**
  The original shader expects an
  array and samples cube zero in this recording. Exposing the same six
  faces as a one-cube array leaves every native byte unchanged. The
  output differs from the original observation at all 21,824 written
  pixels. With matching array views on both paths, 1,689 bytes still
  differ across 1,529 pixels. Separate changes to the input confirmed
  that all six faces contributed.
* **Packed color filtering.** A two-texel control exposed a precision
  problem even when both translators agreed. With equal weights, the
  exact red and blue averages are 0.99993896484375 and 0.999755859375.
  The hardware cube sample returned 1 for both on this device. The
  [native cube filter](../../crates/d3d12-metal/NATIVE_CUBE_FILTER.md)
  reads the individual texels, includes neighboring faces and rounds
  the spatial sum once. The resulting R11G11B10 codes are 959, 896 and 479,
  as predicted independently. The compiler records the sampler uses
  and the renderer checks the final format and filter. This correction
  changes 154 packed pixels in the array recording. The earlier
  comparison against matching converter output differed at 1,481
  pixels. The two-texel control distinguishes the results even when
  the two converters share the same rounding error.
* **Monotonicity.** A second control traverses a checkerboard halfway
  between two rows. The filtered red value should be constant. Rounding
  the two horizontal blends separately made the result dip by one
  float step at six of 257 positions on a cube face and across an edge.
  The [Direct3D sampling invariants](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  require a monotone bilinear result in either weight (§7.18.16.3).
  For finite packed samples, native accumulates exact integer products
  on its chosen spatial grid. It rounds to float before blending mip
  levels. Other permitted coordinate or cube corner choices can still
  produce different colors.
* **[Half-resolution normals](../../crates/d3d12-metal/NATIVE_UNORM_STORES.md).**
  The shader declares normalized stores
  and the application binds RGBA16_FLOAT. The native path follows the
  conversion of the actual view and warns about the mismatch. Keep
  that choice separate from a claim about Windows. The older
  [typed UAV declaration and store rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  cover both type agreement and conversion. The two results differ on
  3,650 half-float words by one representable step and on three zero
  signs. Switching the destination to a matching RGBA16_UNORM view
  still leaves 170 one-code differences. A separate CPU evaluation of
  the DXIL using individual float operations and the respective storage
  conversions reproduced both entire native outputs. Microsoft's
  [typed load guidance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/typed-unordered-access-view-loads)
  describes loads with floating-point elements.

Use `d3d12-replay --dispatch FILE --inspect` first. With partial tables,
unwritten entries or required view projections, use `--native` for
checked execution against the recorded bytes. Never infer safety for
an unchecked reference replay from a native
dispatch that happened to avoid a hole. A fault can follow earlier effects.
See [indexed buffers](../../crates/d3d12-metal/NATIVE_INDEXED_RAW.md),
[textures](../../crates/d3d12-metal/NATIVE_INDEXED_TEXTURE.md),
[draws](../../crates/d3d12-metal/NATIVE_INDEXED_DRAW.md) and
[placed allocations](NATIVE_PLACED_RESOURCES.md) for the admission rules.

### Timings on matching outputs

Only forest composition took less GPU time in both runs with both
intervals above zero. Its median saving was about 0.2 µs per submission.
The depth dispatch took almost 60% longer. These results give no reason
to change the default compiler for a game.

We repeated the [earlier experiment](SHADER_KIT_RESULTS.md#paired-dispatch-measurements)
with the release replay tool. Of the same 17 distinct recordings, seven
changed memory and matched every expected byte in all four configurations.
We checked the recorded library, the converter with a linear resource
layout, native and native with optional passes disabled. Six other inputs
had no observable changes. Two failed on the reference itself. Both
native variants differed on the lookup table and the city fog shader.
Those ten inputs are excluded below.

Each timing cell gives the median GPU duration of one submission in
microseconds for runs 1 and 2. For each pair, we divided the time saved
by the recorded time. The last two columns give the median of those
percentages and its 95% order-statistic interval. Negative means slower.

| Entry | Recorded (µs) | Native (µs) | Saved %, run 1 | Saved %, run 2 |
| --- | ---: | ---: | ---: | ---: |
| `composeSceneAndUICS` | 46.35 / 46.37 | 46.17 / 46.17 | +0.5 [+0.2, +0.7] | +0.5 [+0.1, +0.8] |
| `darknessFadeAwayDepthCS` | 7.48 / 7.46 | 11.88 / 11.94 | −58.8 [−63.6, −55.7] | −60.6 [−62.6, −60.1] |
| `convertBuffers` | 183.00 / 183.67 | 184.62 / 185.19 | −0.7 [−1.0, −0.5] | −0.7 [−0.9, −0.5] |
| `CS_AverageLumFinalize` | 10.19 / 8.35 | 13.44 / 11.79 | −30.5 [−34.2, −27.2] | −36.9 [−44.3, −31.5] |
| `CS_ProxyLightInitFreeOffsets` | 23.19 / 20.02 | 25.15 / 20.71 | −8.3 [−9.4, −7.6] | −6.2 [−7.8, −4.2] |
| `CS_WindReadbackDownsample` | 10.62 / 13.12 | 11.65 / 14.54 | −9.7 [−14.3, −6.2] | −13.0 [−14.0, −9.0] |
| `CS_GenerateReactiveMask` | 17.50 / 17.06 | 17.75 / 17.37 | −0.3 [−2.1, +1.7] | −1.9 [−5.1, −0.2] |

We used [the same measurement settings](SHADER_KIT_RESULTS.md#repeat-the-checks),
including five warm-up blocks, 40 measured blocks and seeds 42 and 2026.
The second run reversed the input order. We validated the outputs first
with both Metal validators enabled and timed with both off. A separate
calculation verified all 3,836 sample durations, 84 distributions and
84 paired comparisons, including the controls.

Small differences can come from scheduling. Repeating the recorded
composition shader against itself gave a median change of −0.2% in
the second run, with an interval of −0.5% to −0.1%. For five entries,
the two native builds produced identical library bytes. Even so, the
luminance results for those identical bytes differed by 3.8% and 8.4%
in the two runs. We cannot attribute the small composition saving to a
particular compiler pass or extrapolate it to frame time.

### Cost of texture filtering

The precision controls above expose a substantial GPU cost. The two
lighting dispatches give these medians on the M3 Ultra. The ratio column
uses the median of paired ratios. Both dispatches fail byte comparison.

| Dispatch | Recorded library | Native with one spatial rounding | Native / recorded |
| --- | ---: | ---: | ---: |
| Direct lighting | 0.149 ms | 2.373 ms | 15.82× |
| Shading | 0.171 ms | 2.322 ms | 14.43× |

Each of two runs discarded five warmup blocks and kept 40. Within each
block we randomized the recorded library, a repeat of that library and
two native builds. We restored the inputs and checked full readbacks.
Metal command feedback excludes CPU resets and comparison. API validation
was on and shader instrumentation was off. Machine load varied. Repeating
the recorded library gave paired ratios of 1.002 and 0.998.

Most of the cost was already present with separate rounding after each
spatial interpolation. Switching from that implementation to one rounding
per footprint gave paired ratios of 0.95 and 1.25 on these two dispatches.
The simpler hardware sample loses precision on the controlled inputs.
Keep the exact output failures and the time measurements separate from
any estimate of gameplay speed.

For the 2D history update, correcting half precision filtering increased
the native median from 171.375 to 304.312 µs. Four balanced process pairs
gave 76 samples per version with both validators off for timing. The
recorded library took about 42 µs in both sets. Every timed result was
checked against that version's full output. The native versions still
disagree with the recording.

#### Where the lighting work goes

These two captured compute entries consume lighting data. Neither
original DXIL module contains a traversal instruction, an inline ray
query or an acceleration structure. Shading reads ray counts, ray
records and hit distances. Measure the pass that produces those buffers
separately. Changing the x86 CPU memory ordering cannot simplify the
Metal instructions in these kernels.

The following counts come from the archived AIR for the same two
recipes. The native control and the experimental build used
`metalfe-32023.925.10`. The latter combines the checked compute wave
width, structured reads, branch regions, packed filters and arithmetic
simplifications. The recorded column of the timing table above refers
to the captured library. Those timings do not measure the combined
experimental build.

| Dispatch | Library | AIR operations | All `br` | Conditional `br` | `select` | Cube sample sites | Cube read sites |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Direct lighting | Recorded | 4,325 | 272 | 124 | 18 | 1 | 0 |
| Direct lighting | Native control | 34,244 | 2,700 | 1,333 | 2,897 | 5 | 5 |
| Direct lighting | Experimental | 8,115 | 727 | 347 | 264 | 5 | 10 |
| Shading | Recorded | 1,876 | 66 | 35 | 9 | 2 | 0 |
| Shading | Native control | 9,506 | 977 | 481 | 677 | 10 | 10 |
| Shading | Experimental | 8,012 | 798 | 389 | 407 | 10 | 20 |

Use the `reachable` section of
[the AIR analyzer](../../tools/shader-promotion/air_branches.py).
Each reachable function body counts once. The conditional column is
a subset of all `br` instructions. Switches are counted separately.
Mutually exclusive paths both appear in the table. For instance, direct
lighting has separate paths for 64 lanes and other wave widths. Preserve
both barrier schedules until the width is known. The checked specialization requires
the original DXIL and admission of the final pipeline width, including
on an archive hit. The separate fragment measurements have a different
entry point and different work.

The packed cube tests distinguish two uses of the texture unit.

* At 1,053,889 direct-lighting coordinates and 76,888 shading
  coordinates, the guarded point-sample experiment agreed with the
  independent packed-filter reference on all 3,392,331 RGB components.
  Unrestricted hardware interpolation differed on 3,106,294 returned words.
  Reversing the edge direction changed 2,045,275 returned words.
  Both negative controls compare all four output words per sample. These are
  isolated samples from captured data. Both full dispatches still fail
  strict output comparison.
* [Explicit mip pair reads](../../tools/shader-promotion/cube-reads/README.md)
  passed 41,472 position checks across the original cube and three
  rebased views with validation on and off. Letting a pair cross the
  face boundary under hardware clamp failed 2,364 checks. Omitting
  nearest mip filtering failed 10,362. Keep pair reads inside the
  addressed face and preserve the original mip and tap weights.

No default or whole-frame speed claim follows from these tests.

#### What changed when we shared the loop exits

A second build of the direct-lighting kernel used Metal 4.1 and
`metalfe-32023.928.1`. The native baseline here already uses checked
32-lane specialization, branch regions, grouped table reads, packed
cube rows and checked arithmetic. The second native row changes only
`experimental-carried-exits`. Compare those two rows to isolate it.
The earlier build above used a different toolchain and feature set.

| Direct lighting | AIR operations | All `br` | Conditional `br` | `select` | PHIs | Peak live words | M3 Ultra code bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Recorded | 4,325 | 272 | 124 | 18 | 160 | 157 | 22,186 |
| Native with checked width | 7,377 | 404 | 187 | 273 | 435 | 175 | 99,726 |
| Same build with shared exit snapshots | 7,310 | 402 | 187 | 247 | 396 | 169 | 98,068 |

The [liveness tool](../../tools/shader-promotion/air_liveness.py) counts
the entry's live 32-bit words. Peak live SSA values fell from 149 to 143.
Physical register allocation and occupancy remain unmeasured. Code bytes
cover the compute text section of the device archive, including helpers.
The two native cases each have 282 load instructions, 25 texture read
sites, 11 sample sites across all texture types and two texture writes.

On the M3 Ultra all 15 variants matched the native control
across 208,679,032 bytes with validation off and again with validation
on. The native control still differed from the capture in 2,823,399
bytes. Replaying the recorded library itself differed in zero bytes
without validation and 186 with validation. Keep those comparisons
separate. No timing from the older build applies to this experiment.
See [compute experiments](NATIVE_COMPUTE_PASSES.md) for the conditions
that allow the compiler to share an exit.

## Vulkan

Use the [public inventory and commands](../../crates/dxil-metal/examples/vulkan-coverage/README.md#reproduce-the-public-inventory).
The input is the `shaders` directory in
[Khronos Vulkan-Samples](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
There are 592 paths and 516 distinct modules. Validation uses Vulkan 1.3.
An entry counts when its exact bytes and default specialization participate
in a successful device link. Duplicate files can share that evidence.
The group column counts the actual requests in the named group list, where
stage order and compatibility also matter.

| Input and group selection | Valid paths | Linked paths | Distinct linked entries | Linked groups |
| --- | ---: | ---: | ---: | ---: |
| Original, default layout | 584 | 583 | 507 | 32 / 34 |
| Original, default layout plus a separate empty hit table | 584 | 584 | 508 | 33 / 35 |
| Original, scalar block layout | 587 | 587 | 511 | 33 / 34 |
| Prepared, scalar block layout | 592 | 592 | 516 | 35 / 35 |
| Optimized prepared inputs | 592 | 592 | 516 | 35 / 35 |

The reflection ray generator's original closest hit needs scalar layout.
The extra empty hit table exercises the generator separately. The original
Slang invocation-reorder group always fails. Its miss payload contains
one `float3` where the generator and hits use three `float4` values.
The same generator bytes also occur in the compatible GLSL group. Keep
the incompatible tuple as a negative even when every valid entry links.

The [recovery procedure](../../crates/dxil-metal/tools/spirv-reference/RECOVERY.md)
retains 587 originals, takes three intact HLSL binaries from a predecessor
and rebuilds two grid shaders from Slang sources. The prepared list includes
the independent miss and a separately composed group with the GLSL miss.
Its optimized copy uses the [checked binary pass](../VULKAN_PROGRAMS.md#export-optimized-spir-v).
The kit validates outputs, remaps requests by digest, exports libraries and
repeats device links using only the package and report. Keep each profile's
inventory and strict exit status. Original checks retain invalid inputs
(exit 3) and two dependent culling stages that cannot link alone on replay
(exit 5). Both prepared checks pass strictly.

We also rebuilt and reproduced the scalar and prepared packages separately
for iOS 26 and iOS Simulator 26. On each target, the original scalar package
contained 529 requests and 491 distinct libraries. The prepared package
contained 484 requests and 446 libraries. The difference reflects how the
stages were grouped. Use the input map to compare individual entries.

### Which Vulkan path to use

* A [Metal host](../VULKAN_PROGRAMS.md) can supply the reflected stage
  contract. Examples include complete descriptor arrays, stored attachment
  views, triangle tables, resident pointer targets, patch inputs, mesh
  payloads, ray records and tensor data. Some probes supply synthetic
  partners or adapt triangle attributes. The report records each choice.
  A linked probe establishes neither an application's resource setup nor
  every pixel value. The original culling task and mesh use nonuniform
  group operations. Keep their readbacks observational.
* A [Windows Vulkan guest](../VULKAN_SHADERS.md) still uses MoltenVK for
  Vulkan commands. Capture actual supported graphics and compute pipelines,
  build a [store](../VULKAN_STORE.md) and [package the matching driver](../VULKAN_PACKAGING.md).
  The bridge checks driver capabilities and binding layout. A direct Metal
  package with a custom host cannot be dropped into a stock Vulkan pipeline.
* For playback with zero source builds use the sealed driver and a complete
  store. The ordinary metadata driver compiles its own startup commands.
  The [sealed build](../../crates/dxil-metal/tools/moltenvk/sealed/README.md)
  embeds commands and rejects missing utility variants. Both still create
  device pipelines. Apple tools compile MSL during offline production.

### What ran through the Windows bridge

The [signed app tests](../VULKAN_PACKAGING.md) exercise Win64 compute, a
resizing graphics guest, a combined Direct3D and Vulkan package, and
deliberately missing or inconsistent inputs. The two sealed graphics runs
use discrete bindings and tier-2 argument buffers. Each reopens eight
guest stage occurrences across six groups, checks four 192-word buffers
and compares frames before and after resize. The driver reports eleven
binary loads, six local pipeline builds and zero conversions or source
compilations including startup. The ordinary driver still compiles a
startup library. Keep the driver and its notices together.

A [separate Windows test](../VULKAN_PACKAGING.md#run-original-vulkan-sample-shaders-in-a-signed-guest)
uses eight unmodified Khronos binaries and five project modules. Some
stages appear more than once. Its signed, tier-2 player reopens 17 stage
occurrences. The driver reports 18 binary loads including startup, 13
device pipeline builds and zero source builds or conversions. All five
32 × 32 images matched the separate reference run byte for byte.

Those guests exercise a subset of the public shader inventory. Advanced
program tests run directly on Metal with the required host state. Mobile
results cover compilation for iOS and Simulator. We have no physical iOS
execution result or general speedup measurement for this build.
