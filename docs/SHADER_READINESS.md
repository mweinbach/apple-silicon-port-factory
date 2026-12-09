# Shader release decisions on Apple Silicon

**Keep the existing defaults.** Use the native compiler explicitly for a
known capture. Keep its previous signed package and caches until the
candidate has passed cold preparation, a fresh cache-only launch and
representative gameplay. A failed request or a change in bindings must
remain visible to the operator.

This is the decision for the M3 Ultra qualification run. The Direct3D and
OpenGL guest checks and the 50-capture baseline used revision `4f787a22f`. The repeat diagnostics
in `2381ad3eb` and `a0b06044a` reopened those native libraries. The
[earlier coverage report](design/SHADER_KIT_COVERAGE.md) describes the
capture history, independent controls and known recording limits. Keep
the qualification results with the exact executable and input hashes.
Check again after changing the compiler, target SDK, GPU or OS.

## What ran

| API or stage | Evidence on the test Mac | Decision |
| --- | --- | --- |
| Direct3D 8 and 9 | Five shader-model 1–3 guest tests per validation mode, plus prepared pair replay. The [batch scanner](OFFLINE_SHADERS.md#scan-an-offline-batch) also accepts framed vertex and pixel programs in strict mode. | Opt in for verified function pairs, vertex layouts and draw states. Keep the original tokens and pair record. |
| Direct3D 10 and 10.1 | Seven guest tests per mode and separate prepared SM4 playback through the private D3D11 device. | Qualify each feature level and requested interface. |
| Direct3D 11 | Seven guest tests per mode plus prepared D3D11 and external SDL playback. This subset excludes the windowed and stress tests. | Keep native DXBC opt-in. Require the generated root signature and the full pipeline inventory. |
| Direct3D 12 graphics and compute | The [capture inventory](SHADER_KIT.md#check-a-direct3d-capture) includes mesh, compute and conventional graphics. Strict dispatch replay still has 27 differences and two guarded faults. | No general native selection. Qualify rendering, output and cost per workload. |
| Mesh and amplification | Direct mesh, amplification plus mesh, and counted amplification plus mesh each matched 1,024 expected RGBA8 pixels. | Use only within the verified stage, argument and indirect command contracts. |
| Geometry and tessellation | Geometry, triangle tessellation, triangle tessellation with geometry, and quad tessellation each matched 1,024 expected pixels. | Keep stage, patch topology and host-side expansion requirements explicit. |
| DXR and inline ray queries | A guest matched 24 ray payloads and both guards. Sixteen queries matched through table and root SRVs. Damaged shader identifiers were rejected. | Limit use to verified state objects, records and acceleration structures. |
| Desktop OpenGL | A programmable WGL guest exercised live and cached objects in both modes. Prepared playback reopened a sealed program. | Retain the [programmable subset](OPENGL_PROGRAMMABLE.md) behind its opt-in switch. |
| Vulkan through the Windows bridge | Discrete and argument-buffer tests checked compute data and pixels before presentation across 16 frames. Store replay, synchronization and refusal cases were exercised separately. | Choose the bridge and store as a pair. Require the exact layout and driver contract. |
| Direct SPIR-V programs | With scalar layout, 587 independently valid original paths linked. Prepared and optimized inventories each linked 592 paths in 35 groups. | Keep the five invalid originals and the incompatible original group as negative controls. A direct program needs a matching Metal host. |
| iOS and Simulator | Offline compilation, platform checks and library replay for distinct device and Simulator targets. | Device execution, OS compatibility and live frame performance still need physical tests. |

For the advanced Direct3D guest, the ordinary loose and sealed warm
processes each reported 17 library disk hits, 13 pipeline archive hits and
zero builds. A separate instrumented loose run built 12 local device
pipelines. Keep validation runs out of warm-cache performance figures.

## Trace the remaining differences

Start with the [dispatch checker](../scripts/check_dispatches.py) and keep
the three raw reports, the empty-cache control, exit codes and stderr for
each capture. Use [compare_dispatches.py](../scripts/compare_dispatches.py)
with `--require-pins` on newly recorded comparisons. Matching totals can
hide a change of bytes or a different failing resource.

The strict baseline had **15 productive matches, six unchanged matches,
27 mismatches and two missing-texture refusals**. The two refusals
identified missing compatible descriptor writes in the captured tables. Skipping the check or filling a
resource with zeros would invalidate that evidence.

For a discrepancy, inspect the snapshot and run the
[repeat procedure](../crates/d3d12-replay/README.md). The replayer restores
the same input before each execution. Preserve the exit status when the
report contains a mismatch. The locator maps the first differing byte to
a resource, its possible bindings and texture coordinates where available.

A selected group of 16 captures ran four times in ordinary mode and three
times under shader validation. Two refused both series. Six of 14 native
outputs varied within each mode. Of ten recorded libraries eligible for
comparison, three varied. The two lighting outputs were stable and still
differed from their recordings. Variability alone cannot distinguish
atomic ordering, multiple writers and a recording defect. A stable output
can still contain a deterministic compiler error. Check the first differing
operation against the original bytecode and an independent implementation.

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
