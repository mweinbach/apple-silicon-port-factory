# A native shader compiler for Port Factory

**Design proposal · 4 December 2026 · baseline `28804e3b`**

For the implementation, current limits and commands, see the [shader kit](../SHADER_KIT.md).
The proposal below describes the starting point and the criteria for changing defaults.

Build an offline compiler that can translate a game’s original shader bytecode, choose how
the runtime binds resources, generate Metal Shading Language (MSL), and prove the result on
the GPU. Start with D3D12 compute. Keep Apple’s Metal compiler for MSL, library generation
and final device code. Make Apple Metal Shader Converter (MSC) a selectable reference
and compatibility path. Keep MoltenVK serving Vulkan games while we develop SPIR-V support.

**How many milliseconds can we save in a real frame by changing shader code and resource
binding together?** We can already package captured Direct3D workloads without a runtime
converter. Moving more work to build time alone will do little for a warm, GPU-bound frame.
Start by [measuring specific passes and reproducing their inputs](#implementation-order).
Compare a cheaper binding layout using MSC with our own generated code. Expand the compiler
where we can demonstrate better output, recover missing functionality or retire a dependency.
Track those three benefits separately.

## What the first version should do

Given a capture, the kit should tell us which compute passes cost time, explain each shader’s
requirements, compile supported ones through both paths, compare outputs and timings, and
package the winning implementations. For any dispatch we should be able to recover the
original input, generated code, binding decisions, compiler settings, comparison result and
reason for selection from local build evidence. The player gets the selected libraries,
binding metadata and pipeline recipes. Keep game inputs, traces and generated code local.

Four findings from the [capture analysis and M3 Ultra experiments](SHADER_PIPELINE_EVIDENCE.md)
set the order of work.

- Of 1,087 DirectX Intermediate Language (DXIL) compute shaders in two captures, **905
  use textures**. A static filter yields 57 buffer-only candidates and another 385 with
  basic 2D textures. Use a buffer kernel to bring up the compiler, then add 2D loads,
  stores and sampling at an explicit level of detail. These counts describe possible
  test inputs. We still need timings.
- All 514 compute recipes in one capture permit direct heap indexing. Only four shaders
  call `createHandleFromHeap`. Analyze reachable instructions and actual table ranges.
  Root flags alone would discard much of the opportunity. Ordinary table indexing still
  needs its own analysis.
- Handwritten MSL consumed the existing 24-byte descriptors for a project-owned sampler
  fixture on Metal 4. It matched both MSC layouts bit for bit, and all three matched the
  CPU reference. The flat mapping grew the top-level arguments from 24 to 96 bytes.
  **Keep the current layout for the first generated shaders** so we can measure code
  generation independently.
- With MSC’s automatic linear layout, **all 442 shortlisted shaders built Metal 4 pipeline
  state objects (PSOs)** and exposed the expected resource registers. None was dispatched.
  This makes a runtime binding experiment feasible before we write a full importer.

## Where to intervene

| Current path | Integration decision |
|---|---|
| D3D12 already submits directly to Metal 4. [Compute PSO creation](../../crates/d3d12-metal/src/metal/pipeline/compute.rs) calls [ShaderPipeline](../../crates/dxil-metal/src/cache.rs), loads a library and constructs access and binding plans. | Select a compiler at pipeline creation or offline prewarm. Keep queues, descriptor heaps, residency, command lists and the Metal 4 pipeline cache. |
| [DXIL conversion](../../crates/dxil-metal/src/compiler.rs) already has [targeted bitcode transforms](../../crates/dxil-metal/src/bitcode.rs) and a [post-conversion AIR typed-buffer pass](../../crates/dxil-metal/src/air_tbuf.rs). [Reflection](../../crates/d3d12-metal/src/metal/pipeline/reflection.rs) and [handle analysis](../../crates/d3d12-metal/src/metal/pipeline/dxil_hk.rs) use multiple sources, including MSC JSON and library inspection. | Define a common record of requirements and possible accesses. Adapt the MSC path first. Generate equivalent metadata directly from our compiler. Preserve the existing compatibility transforms on their current path. |
| D3D11 shares the Metal implementation. Legacy `SHDR/SHEX` bytecode goes through DXILConv. Runtime [HLSL compilation and reflection](../../crates/win32-rt/src/misc/d3dcompiler_47.rs) have guest-visible contracts. | Keep DXC for source and DXILConv for initial legacy coverage. Preserve the original bytes, signatures, reflection and error reporting. Later evaluate a direct legacy importer. |
| [Offline SPIR-V and WGSL](../../crates/dxil-metal/src/spirv_metal.rs) use Naga and the macOS Metal tools. [Live Vulkan](../../crates/win32-rt/src/misc/vulkan_1.rs) forwards modules and pipelines to the host Vulkan implementation. | Optimizing the offline path has no automatic effect on live Vulkan. Treat live integration as its own milestone. |
| [Pipeline recipes](../../crates/dxil-metal/src/pso_manifest.rs), [pass timings](../../crates/d3d12-metal/src/metal/passtiming.rs), [frame reports](../../crates/port-factory/src/frame_report.rs) and [replay](../../crates/d3d12-replay/src/lib.rs) already exist. | Join them by the full portable recipe key, retain the actual device variant, and extend replay with dispatch inputs and output checks. A recipe alone cannot reproduce execution. |

## What to build and what to reuse

| Project | What we can take from it |
|---|---|
| [Apple MSC](https://developer.apple.com/metal/shader-converter/), [binding model](https://github.com/apple/game-porting-toolkit/blob/main/docs/metal-shader-converter/binding-model.md) and [performance guidance](https://github.com/apple/game-porting-toolkit/blob/main/docs/metal-shader-converter/performance.md) | The strongest control is the current tuned path plus a second MSC variant using linear layout where legal. Apple identifies indirection, register pressure and execution overlap as trade-offs. Compare CPU rebinding costs too. |
| [Microsoft DXIL](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst), [dynamic resources](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html) and [DXC](https://github.com/microsoft/DirectXShaderCompiler) | Use the specification, opcode definitions, disassembler and validator as references. DXIL has its own LLVM dialect. An installed general-purpose LLVM reader already rejected a captured layout during this study. |
| [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton), [dxil-spirv](https://github.com/HansKristian-Work/dxil-spirv) and [dxbc-spirv](https://github.com/doitsujin/dxbc-spirv) | Study their readers, binding remaps and regression suites. Test DXIL → SPIR-V → MSL on the same inputs. Compare the work of preserving source semantics and extra bindings with the cost of maintaining our own reader. |
| [MoltenVK](https://github.com/KhronosGroup/MoltenVK/blob/main/Docs/MoltenVK_Runtime_UserGuide.md), [SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross), [SPIRV-Tools](https://github.com/KhronosGroup/SPIRV-Tools) | Keep the live compatibility path. Use SPIRV-Tools validation and SPIRV-Cross MSL generation as independent checks. MoltenVK’s pipeline cache can also reduce repeated translation. |
| [Naga](https://github.com/gfx-rs/wgpu/blob/trunk/naga/README.md) and [Slang](https://docs.shader-slang.org/en/stable/external/slang/docs/user-guide/09-targets.html) | Reuse the pinned Naga importer for the subset it represents faithfully. Source compilers are useful for fixtures and project-owned kernels. A game often supplies only compiled bytecode. |
| [Mesa NIR](https://docs.mesa3d.org/nir/index.html) and [KosmicKrisp](https://docs.mesa3d.org/drivers/kosmickrisp.html) ([architecture](https://www.lunarg.com/wp-content/uploads/2025/10/XDC-2025-KosmicKrisp-Overview.pdf)) | A close precedent for optimizing shaders and lowering to MSL alongside a Vulkan runtime. Study robustness, resource lowering and conformance. Revisit using NIR if maintaining optimization passes dominates engineering time. |
| [DXMT airconv](https://github.com/3Shain/dxmt/blob/main/src/airconv/meson.build) and [Mullion](https://github.com/dttdrv/mullion/blob/main/docs/ARCHITECTURE.md) | Emitting Apple intermediate representation (AIR) directly is a possible second output path. Budget for bitcode, metadata, library format and toolchain compatibility. Only start it for a demonstrated MSL limitation or a repeatable advantage on the same workloads. |

Use a small, typed shader intermediate representation (IR) and emit readable MSL. This keeps
Direct3D semantics visible until we choose a Metal layout. Treat SPIR-V as an input and
comparison route. If an existing importer preserves those semantics and saves substantial
work, use it behind the same interface. Decide during the pilot. Select one primary
implementation per case. Pin any adopted source, review its license and transitive
dependencies, record notices, and keep build-only dependencies out of the player.

We control resource placement, specialization, data access, precision and the sequence of
operations presented to Metal. Apple still controls final instruction selection, scheduling
and register allocation. Even an AIR emitter leaves that last step to Apple. Require
hardware evidence for changes intended to affect those decisions.

## Compiler and runtime contract

```text
Original shader + entry + pipeline layout/state + target profile
    |
    +-- reference conversion (MSC for Direct3D) -----------+
    |                                                     |
    +-- decode -> verify -> typed shader IR                |
                 -> analyze accesses and precision         |
                 -> choose bindings and specialize         |
                 -> emit MSL -> Apple metal + metallib ----+
                                                          |
                         library + entry + binding plan + access facts
                                                          |
               Metal 4 pipeline -> correctness replay -> paired timing
                                                          |
                    select per recipe and target -> seal package
                                                          |
                      destination pipeline preparation and dispatch
```

Keep `dxil-metal` as the public entry point. Start with a pure Rust compiler module that can
run without Metal and split it into a crate when a second consumer needs it. Keep Apple
tool invocation, workers and serialization in `dxil-metal`. Put GPU encoding and residency
in `d3d12-metal`, offline orchestration in `port-factory` and comparisons in `d3d12-replay`.
`win32-rt` continues to implement guest APIs. Keep per-game selections in generated capture
data. No shader substitutions or game-specific branches belong in the compiler.

### 1. Import original bytecode

- Discriminate the DXBC container’s payload. For DXIL, reuse the container, entry,
  [root signature](../../crates/dxil-metal/src/root_signature.rs) and bitstream readers.
  Decode types, constants, metadata, functions, blocks, values and calls. The current
  rewrites cover only pieces of a general importer. Feed the new importer the
  original before any MSC-specific demotion or lowering. Use DXC dumps for tests.
- Resolve `createHandle` (common in the 6.5 capture) and `createHandleFromBinding` plus
  `annotateHandle` (6.6) into logical resources with class, space, range, kind, access,
  index expression and uniformity. Track direct heaps separately. Retain source locations
  or instruction IDs through lowering. Unknown reachable semantics return a reason and
  location. Never silently drop an operation.
- Preserve control flow in typed static single assignment (SSA) form with block arguments
  or phi nodes. Verify dominance, types and effects. For MSL, reconstruct structured
  branches and loops, with parallel copies on incoming edges. Decline unsupported graphs.
  Over half the shortlisted shaders contain phi nodes.

### 2. Describe behavior separately from binding

Produce three versioned records, shared by offline compilation, prewarm and live creation.

| Record | Required contents |
|---|---|
| Shader behavior | Stage, entry, exact group dimensions, wave constraints, inputs/outputs, precision, required capabilities, function constants, resource ranges and possible reads, writes, counters, atomics, fences, derivatives and side effects. Distinguish proven absence, bounded use and unknown use. |
| Binding plan | Map logical resources to root offsets, table spans or direct slots. Include access, sizes, alignment, view metadata, static sampler order, null and bounds behavior, volatility, auxiliary bindings, residency and runtime preconditions. Version the binary interface (ABI) between the encoder and the shader. |
| Compiled artifact | Library bytes and digest, Metal entry, both records, compiler identity, effective target and flags, specialization values and diagnostic provenance. Keep optional source, IR and per-pass explanations in build reports. |

Adapt existing `CompiledShader` and its [wire format](../../crates/dxil-metal/src/wire.rs).
MSC-only data stays available to its consumers. Avoid synthesizing MSC JSON for native
shaders. Initially compare new facts with `ShaderStageSummary`, `ComputeAccess`, handle
profiles and slot plans without narrowing synchronization. A missing fact widens possible
access. If it affects translation correctness, decline the shader. Proving which slots can
be read still leaves runtime aliasing, descriptor mutation, queue ordering and residency to
the command layer. Keep conservative barriers throughout the pilot.

### 3. Generate two layouts and isolate their effects

**Compatible layout.** Honor the existing [runtime ABI](../../crates/dxil-metal/src/runtime.rs).
Resource and sampler heaps use buffer indices 0 and 1 when needed. The root argument image
is at 2. Descriptor entries are 24 bytes. Read fields at the offsets computed by
`RootSignatureLayout`, including padding after inline constants and static samplers in
declaration order. Do not assume the fixture’s three-pointer root for other signatures.
This permits interleaving reference and native PSOs without rewriting heaps.

**Linear MSC control.** Resolve each entry in `ShaderReflection.resources` back to its
source by class, space and register. Write the correct descriptor at the reflected byte
offset. For example, in the sampler fixture `t0` comes from a table, `u0` comes from a
root GPU address, and `s0` can be the second static sampler. These need three different
lookups. Handle inline constants with storage that lasts through GPU consumption. Reject
any mapping whose representation, lifetime or bounds we cannot preserve.

**Compact layout experiment.** For a fixed, small set of provably stable bindings, compare
a flat argument buffer or direct Metal slots. Prepare the mapping at PSO creation. Reuse
the command allocator and dirty tracking. Measure copies, CPU encode time, residency and
GPU loads. Require correct visibility through submission and execution. A volatile table,
unknown alias, indirect root mutation, unsupported slot budget or invalidated guard must
use the compatible path before encoding. Test switching layouts on one command list,
including rebinding overwritten slots. Keep indirect dispatch on the compatible path
until separately proven. Never compile a speculative variant on a frame-critical thread.

Run four comparisons where the layouts are legal. Use current MSC, MSC with automatic
linear binding and a matching runtime adapter, generated MSL with compatible bindings,
and generated MSL with compact bindings. Hold inputs, precision, dispatch shape and
synchronization fixed. Make the first compact MSL variant use exactly the reflected linear
layout and the same adapter. That gives a direct code generation comparison under each
layout. Use recorded offsets for that experiment. An independent production compiler
must also assign its own offsets and emit its own mapping without consulting MSC. Test
direct slots separately. If linear MSC captures the gain more cheaply, ship it for that
class and use it as the new baseline.

### 4. Optimize for measured bottlenecks

First generate a faithful version with no optional transformations. Keep it for differential
tests. Add a deterministic pass order, verify the IR after each pass in tests, and record
which operations changed and why. Start with constant folding under source arithmetic rules,
removal of unreachable code, and dead values whose evaluation has no observable effects.
Recompute resource use and uniformity before choosing a layout. Compare each further change
against the same emitter with that pass disabled.

| Evidence in a hot pass | Experiment | Check before enabling |
|---|---|---|
| Many descriptor loads, high register pressure | Hoist uniform address calculations, remove unused table walks, test compact bindings. | Respect nonuniform indexing and descriptor lifetime. Verify generated code and spills. Hoisting can extend live ranges. |
| Bandwidth or memory stalls | Combine aligned raw/structured loads and remove redundant loads within proven safe regions. Shorten temporary lifetimes. | Preserve byte offsets, partial masks, bounds, aliasing and read/write order. Measure bytes, stalls and occupancy. |
| Repeated branches on invariant state | Use Metal function constants for a small set of proven PSO invariants, following the existing typed-buffer mask specialization. | A value seen in one capture is insufficient. Ship a general variant. Cap variants and track library size, build time and first-use stalls. |
| Shared-memory traffic or divergent reductions | Later, lower eligible wave operations to SIMD-group primitives, or remove redundant group traffic with proof of equivalence. | Preserve lane mapping, active masks, ordering, NaNs, synchronization scope and group dimensions. Decline incompatible wave sizes. |
| GPU gaps or high CPU encode time | Compare the same shader binary with more precise resource plans and fewer redundant binds. Investigate synchronization separately. | Require alias and ordering tests across queues and engines before changing any barriers. Report this as a runtime gain. |

The existing renderer already pins group sizes in some paths, uses function constants,
tracks slots, and supports scheduling options. Compare against those settings. Preserve
`numthreads`, dispatch IDs, shared memory, derivative quads, precision flags, rounding,
signed zero, denormals, contraction rules and defined out-of-bounds behavior. No blanket
FP16 conversion, fast math, barrier removal, kernel fusion or group resizing. Start with
[Apple’s GPU profiling tools](https://developer.apple.com/documentation/xcode/optimizing-gpu-performance)
and inspect [occupancy](https://developer.apple.com/documentation/xcode/finding-your-metal-apps-gpu-occupancy)
alongside end-to-end timings.

### 5. Select and ship deterministic artifacts

- Separate **which compiler** from **where conversion runs**. Keep `PORT_SHADER_BACKEND`
  controlling in-process, helper or cache-only execution. Add an independent compiler
  policy with MSC default, compare offline, native required for a test, and approved
  per-recipe selection. Extend [worker negotiation](../../crates/dxil-metal/src/helper.rs)
  before using a second producer. Reuse deferred root creation so a native-only request
  can succeed with no MSC loaded. Route around today's eager FFI discovery.
- Retain a **logical request key** over original bytes, resolved entry/stage, global and
  local signatures or Vulkan layout, relevant pipeline state and compile options. Normalize
  implicit entry names consistently with prewarm. Keep the full portable recipe key for
  comparisons. A **producer key** also includes importer and compatibility transforms,
  IR/pass versions, layout ABI and plan, effective math/robustness flags, platform, SDK,
  minimum OS, GPU feature profile, MSL version and tool fingerprints. Record actual target
  after any fallback. Key negative entries by producer. Keep transient failures retryable.
- A sealed selection map resolves each logical request and target to an exact artifact and
  its approved alternative, if present. Resolve the selection in the PSO builder, in
  `expected_cache_key` and in offline prewarm **before** cache lookup or deduplication.
  A stage-only compile request lacks the complete recipe. Propagate identity through
  in-memory libraries, pipeline deduplication, expected-key prediction, hydration, archive lookup,
  warm markers and diagnostics. Include actual function constants, masks, linked stages,
  fixed state and scheduling in the device pipeline key. Separate incompatible variants
  even when the guest recipe is identical. Select a consistent set of linked stages.
- The [v1 bundle verifier](../../crates/dxil-metal/src/precompiled.rs) admits one `ir…`
  namespace and a specific inventory. Keep v1 reading and existing MSC exports working.
  Add a versioned mixed inventory, typed metadata and launcher checks alongside it.
  Update [prewarm](../../crates/port-factory/src/pso_prewarm.rs), [packaging](../../crates/port-factory/src/steam_library/macos_bundle.rs)
  and [verification](../../crates/port-factory/src/steam_library/verify.rs) together. Keep
  `records.aw2m` for build capture and `records.p2m` for portable recipes. Preserve legacy
  reflection inputs, generated helpers and stage-in functions.
- For valid but unsupported input, record the exact rejection and allow MSC on the
  same original shader in development. Report invalid input and compiler errors separately.
  In comparisons, fallback never counts as a native pass. In a signed package, resolve
  only sealed compatible entries. A missing required entry reports its key and a recapture
  action. A new PSO combination of supported stages may still be prepared locally when
  allowed. A strict archive-only check must reject any new pipeline build. Roll back by
  selecting the validated baseline in a rebuilt inventory or restoring the previous app.
- Retain [portable packaging](../../README.md#shipping-a-macos-app-with-precompiled-shaders)
  by default. Apple’s [Metal 4 compiler](https://developer.apple.com/documentation/metal/using-the-metal-4-compilation-api)
  prepares device pipelines. Keep writable `*.mtl4a` caches local to the GPU and OS.
  Preserve the existing explicit host/family archive options as separate products.
  Extend the current macOS-only MSL tool invocation with an explicit SDK, deployment
  target and feature profile before iOS. Keep iOS cache-only. Validate each advertised
  platform and GPU profile on hardware.

## Implementation order

Budget an initial **two-week investigation** if two engineers are available. One can
study import and bindings while the other works on profiling and replay. Review the
results of steps 1–3 then, including any missing evidence. Estimate broader shader-model
coverage once we know which unsupported cases consume time.

| Step | Change to review independently | Exit condition |
|---|---|---|
| 1. Establish the baseline | Reconcile the two [buffer-view test conflicts](SHADER_PIPELINE_EVIDENCE.md#baseline-test-conflict) against Direct3D behavior. Extend `pso-prewarm --inspect` and `frame-report` to join verified recipes, feature reasons and timing bounds. | Explain every recipe as matched, missing or ambiguous. Pick at least one expensive, reproducible dispatch in each engine. If most time is elsewhere, change priorities here. |
| 2. Reproduce one dispatch | Extend replay with an opt-in snapshot of group counts, indirect args if used, root bytes, heap entries, views, resource contents and expected outputs. Record relocatable resource IDs and alias ranges. Rebuild GPU addresses and residency. Add the sampler experiment as an automated control. | MSC reproduces original output from a fresh process. A deliberately wrong binding fails. Reject incomplete snapshots, including unidentified GPU pointers. |
| 3. Compare low-cost alternatives | On the selected inputs, test MSC linear layout, a DXIL → SPIR-V → MSL importer and the existing ABI. Measure remapping work. Define the shared behavior record and run it in observation mode on MSC. | Decide which reader to maintain, whether compact binding pays, and which specific kernels justify new code generation. End the initial investigation with evidence or list missing captures. |
| 4. Generate one real kernel | Implement the bounded DXIL compute importer, verifier, structured flow and MSL emitter. Begin with CBVs, root constants, raw/structured buffers, thread IDs and 32-bit operations. Add 2D load/store, dimensions, `SampleLevel` and sampler order. Dump IR, bindings and MSL on request. | Automatically translate an original captured shader from each engine, create a real Metal 4 PSO with MSC unavailable for the candidate, and pass differential readback. Record every unsupported opcode and option. |
| 5. Optimize and select | Run the four comparisons, then enable one optimization per experiment. Feed typed facts to the existing slot plans. Keep proof, timing distributions and fallback reasons with each choice. | Meet the promotion criteria below. If generated MSL loses, retain the best validated baseline and the tooling. Defer wider compiler work until another measured opportunity appears. |
| 6. Package a mixed build | Add the versioned cache, worker and bundle path. Exercise direct dispatch first. Keep unproven indirect, graphics, linked and ray paths on their established implementation. | A cold portable launch, strict warm replay, real scenes, negative cache tests and rollback all pass without converters in the shipped Direct3D app. |
| 7. Expand by cost | Rank remaining unsupported operations by measured frame time. Add the next class with its own differential suite and independent promotion. | Publish coverage by features, recipes executed and measured time, including remaining unknowns and required build tools. |

**First change to make.** Extend the `frame-report` command in `port-factory` with a portable
manifest as an optional input. The report already distinguishes exclusive work from mixed
encoder bounds. Use the [contributor IDs](../../crates/d3d12-metal/src/metal/passtiming.rs)
to join those measurements to the original bytecode and root signatures. Emit one
machine-readable row per scene, portable key and device variant with match status, stage
hash, signature, both timing fields, dispatch count and unsupported features. Rank the
next dispatches to capture. Keep the existing report usable without a manifest.
Attribute an encoder to one recipe only if every contributing dispatch resolves to it.
For mixed work, report the total once and list the possible contributors. Keep unattributed
work visible. Test a known single recipe, two recipes in one encoder, a missing ID and
two device variants sharing a portable key.

Rank by time on the frame’s critical path. For example, saving 10% on a pass that takes
0.4 ms once per frame would recover at most 0.04 ms from that pass alone. Look for a
family of passes where the same change applies. If the expensive time is in waits, copies
or graphics, redirect the first optimization there.

## Proof required to promote a variant

1. **Correctness.** Use authored fixtures, CPU answers for defined operations, captured MSC
   output and Windows D3D12 readbacks for ambiguous cases. For Vulkan add a native Vulkan
   reference. Restore identical inputs before each run in isolated replay. Compare all
   written subresources, UAV counters, indirect arguments and untouched guard regions.
   Require exact integers, masks and deterministic bits. Predeclare operation-specific
   float tolerances from source rules and handle NaNs, infinities and signed zero explicitly.
   Use valid outcome sets for permitted nondeterminism. Quarantine unexplained differences.
   Include odd extents, aliasing, descriptor updates, null resources, state changes and
   temporal frame sequences. No validation errors. Count skips separately.
2. **Attribution.** Capture at least two reproducible gameplay scenes per engine with
   `PORT_FRAME_BREAKDOWN`. Join exclusive timings and mixed bounds, separate MetalFX,
   copies, host waits, shader conversion and PSO builds. Use `PORT_PASS_TIMING=2` or
   GPU capture briefly to isolate ambiguous passes. Splitting encoders changes overlap.
   Confirm every result with normal scheduling. Do not add overlapping pass times.
3. **Performance.** Hold hardware, OS, compiler, settings, resolution, camera/input sequence,
   power and thermal state fixed. Control presentation caps. Prewarm both sides and time
   without validation or verbose logging. Run an unchanged A/A control, then alternate A/B
   and B/A across at least ten paired runs per scene, including a held-out route. Estimate
   a paired 95% interval across runs. Report pass time, whole-frame GPU and presented
   p50/p95/p99, CPU encoding, memory, package size, cold preparation and first-use stalls.
4. **Initial suggested thresholds.** A useful kernel experiment saves at least 10% of
   targeted GPU time beyond noise. Promote for performance only with a repeatable whole-frame
   win, initially ≥0.25 ms GPU time per frame or ≥2% GPU frame time in a target scene, a
   paired interval excluding zero, and no material regression on the other scenes. Treat
   a repeatable >2% increase in p95/p99 frame time or CPU encoding as a blocker. Gather more
   runs if noise obscures the decision. Report latency and throughput separately. A faster
   shader in a CPU-limited scene does not establish an FPS gain.
5. **Delivery.** Test stale producer keys, changed layouts, corrupt entries, negative caches,
   mismatched workers, unsupported devices and v1 fallback isolation. Run relevant Rust
   and physical GPU suites with Metal validation, then `cargo factory-test -- --test-threads=1`,
   `cargo runner-build`, `cargo opsdb -- doctor` and the iOS library check for shared changes.
   Verify the signed app with `bundle-verify --full` and the
   [standalone check](../../scripts/check_precompiled_app.sh) from an empty home with host
   tools and external caches unavailable. Allow device builds on cold preparation. Require
   zero translation on both runs and zero new PSOs for the prepared set in a fresh strict
   process. Exercise uncaptured content and explicitly report misses.

## Path to broader independence

- **More compute.** Add typed buffers with native and software paths, format conversion,
  swizzles, bounds and counters. Transfer tested AIR behavior to explicit IR operations for
  the MSL path. Add shared memory, atomics, scoped barriers, divergent waves, arrays,
  nonuniform handles and indirect work as profiling warrants. Keep capability reporting
  within tested coverage.
- **D3D11 and graphics.** Cover legacy input and guest reflection, then linked vertex and
  fragment pairs, stage input, interpolation, derivatives, depth, blend, sample state and
  indirect variants. Validate mesh, amplification, geometry and tessellation as linked
  groups. Split inline ray queries from full DXR. The [ray pipeline](../../crates/d3d12-metal/src/rt/pipeline.rs)
  also invokes converter helpers for fused groups and generated functions. Extend recipe
  capture to state objects, local roots, shader tables and those helpers before retiring MSC
  there. Audit runtime-generated HLSL and library paths separately.
- **SPIR-V and live Vulkan.** Import validated SPIR-V offline with its entry, specialization,
  descriptor sets, push constants, layout, subgroup and memory model intact. Test against
  MoltenVK. For an early live experiment, feed semantics-preserving optimized SPIR-V back
  through Vulkan. To use our MSL live, integrate at [pipeline layout and conversion](https://github.com/KhronosGroup/MoltenVK/blob/main/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm)
  through an agreed adapter or maintained fork. Cover static exports and dynamically
  resolved functions in the Win32 bridge. A module can serve many [pipelines](https://docs.vulkan.org/spec/latest/chapters/pipelines.html).
  A module-only Metal library swap loses required binding and specialization context.
  Keep one Vulkan owner for handles, descriptors, commands, synchronization and presentation.
  Evaluate replacing that runtime only as a separate driver project with
  [Vulkan CTS](https://github.com/KhronosGroup/VK-GL-CTS), live game and presentation evidence.
- **Retirement test.** Per target and capture, do a clean build with a dependency removed,
  followed by packaging, cold/warm verification and GPU comparisons. Record separately
  whether MSC, DXILConv, DXC or MoltenVK was needed to build, to prepare, or to play.
  A package can already run without MSC while still needing it on the build Mac.
  End-to-end ownership means we can explain, reproduce and optimize the translation
  decisions and prove which remaining dependencies each workload requires.
