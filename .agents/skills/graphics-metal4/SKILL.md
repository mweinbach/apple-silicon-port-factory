---
name: graphics-metal4
description: Develop, extend, or debug Direct3D 12, Direct3D 11, Vulkan (native vulkan-* Metal 4 default, optional MoltenVK), Metal 4 pipelines/command lists/DXR/mesh/geometry shaders, MetalFX Spatial/Temporal upscaling, cubin-metal/DLSS, GPU vendor bridges (XeSS/DLSS/FFX/AGS/NRD/NRI/DirectStorage/DirectML), and offline D3D12 trace replay across blood/packages/{port-metal4,metal-core,d3d12-*,vulkan-*,cubin-metal,dlss45-metal,opendlss-nr-metal,win32-d3d*,win32-dxgi,win32-vulkan*,win32-gpu-vendor,d3d12-replay}. Use when fixing GPU rendering bugs, Metal validation errors, swapchain/resize/fullscreen defects, missing D3D12/D3D11/Vulkan APIs, or upscaler issues.
---

# Graphics Stack: Metal 4, D3D12, D3D11, Vulkan & MetalFX

Read [gpu_bridges_and_hotpaths.md](./references/gpu_bridges_and_hotpaths.md) for the complete
upscaler/vendor bridge matrix (XeSS D3D12 & D3D11, DLSS, FFX, AGS, NRI/NRD, DirectStorage,
DirectML), DXGI driver version & fullscreen state rules, and CS-thread zero-allocation patterns.

## Architectural Boundaries (Non-Negotiable)

1. **NEVER import Metal, `port-metal4`, `MetalFX`, or `objc2` inside `blood/packages/win32-*`.**
   All Metal 4 and MetalFX calls live inside `port-metal4`, `metal-core`, `d3d12-*`, `vulkan-*`,
   `opengl-metal`, `sm13-metal`, `cubin-metal`, `dlss45-metal`, and `opendlss-nr-metal` (plus
   `MTL4Archive` PSO caching in `shader-cache` / `pso-manifest`). Enforced by
   `scripts/audit_repo_hygiene.sh` `[8/10]`.
2. **Keep barriers conservative by default.** Engine-specific barrier shortcuts (such as
   `AW2_IB_BINDLESS_WAR`) must stay **OFF by default** so hazard ordering stays sound across engines.
3. **Never substitute game shaders or fake GPU passes.** Unsupported stages/features (e.g.,
   non-DXIL-linked or over-cap `ExecuteIndirect(DispatchRays)`, legacy header-only `d3d12-replay`
   DXR ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`,
   `--root-msc`/`--linear-msc` and guarded `PFCDSP` replay in `d3d12-replay`, D3D11
   hull/domain/stream-out GS, or unimplemented vendor features) must fail honestly with documented
   error codes (`E_NOTIMPL`, `DXGI_ERROR_UNSUPPORTED`, `FFX_API_RETURN_NO_PROVIDER`,
   `NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED`, `VK_ERROR_INCOMPATIBLE_DRIVER`).
4. **Apple AGX counter-heap ceiling (~31–32 per process):** Always pool timestamp queries into
   shared 4096-slot heaps (`win32-d3d11` timestamps, `d3d12-cmdlist` pass timing).
5. **Zero-allocation hot paths:** Keep `d3d12-cmdlist` tracking on reusable buffers, coalesce
   resource-registry lookups in dispatch paths, and read guest descriptors with unaligned-safe
   helpers (`port-guest-mem` / `port-bytes`).

## Subsystem Map

| Layer | Key Blood Packages | Key Notes |
|---|---|---|
| **Shared Metal 4** | `port-metal4`, `metal-core` | `MTL4CommandQueue`, `MTLResidencySet`, shared events, lifecycle. |
| **D3D12 → Metal 4** | `d3d12-{types,resources,pipeline,cmdlist,extras}`, `win32-d3d12-com`, `win32-dxgi` | 24-byte `IRDescriptorTableEntry`, planar `D32_FLOAT_S8X24_UINT` companion `R8Uint` stencil, inline ray query & DXR 1.0/1.1 `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` (via `d3d12-extras`, `PORT_DXR=1`; `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap arg/count buffers via `pf_rt_prepare_indirect` + `dispatch_threads_indirect`, keeping the CPU-expanded path for CPU-accessible 104-byte descriptors, bounded `max_command_count <= 4096` and `va_ranges <= 65_536`, non-DXIL-linked state object → `E_NOTIMPL` / `BRIDGE_DISPATCH_RAYS_INDIRECT`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow; live D3D12 and `d3d12-replay` both honor `EXISTING_COLLECTION` non-empty `pExports` filter/rename; offline `d3d12-replay` DXR wired via `trace-format` ops `115`/`116`), Mesh & Geometry Shader emulation, GPU ICB `ExecuteIndirect`. |
| **MetalFX & Upscalers** | `d3d12-extras`, `cubin-metal`, `dlss45-metal`, `opendlss-nr-metal`, `win32-gpu-vendor` | Fallback chain: `MTL4FXTemporalScaler` → `MTL4FXSpatialScaler` → bilinear compute; PTX-to-MSL `cubin-metal` / `dlss45-metal` for user-supplied DLSS DLLs; isolated `opendlss-nr-metal` linked by `d3d12-replay` for `--nr-*` only (`port-runner` / `port-ios-host` stay untouched; live `PORT_NR=1` hook not wired). Knobs: `PORT_METALFX=0`, `PORT_METALFX_TEMPORAL=0`, `PORT_DLSS=0`, `PORT_DLSS45=1`. |
| **D3D10 / D3D11 → Metal 4** | `win32-d3d10`, `win32-d3d11` | D3D10/10.1 and D3D11.0/11.1 COM runtimes (immediate + deferred contexts, `GenerateMips`, geometry shader on Metal 4, pooled timestamps, indirect draw/dispatch + UAV counters, `SetFullscreenState`). Opt out via `PORT_D3D11=0`. |
| **Vulkan** | `vulkan-{types,resources,pipeline,ext,shader-hub}`, `win32-vulkan*`, `win32-winevulkan` | Native Metal 4 `vulkan-*` runtime by default; optional MoltenVK via `PORT_VULKAN_BACKEND=moltenvk` / `PORT_VULKAN_DYLIB` (build scripts & patches in `tools/moltenvk/`). |
| **DXGI / Swapchain** | `win32-dxgi`, `d3d12-resources`, `d3d12-cmdlist`, `win32-window` | WDDM 3.2 UMD driver version (`32.0.15.4000`), seeded Display Adapter registry keys, native macOS borderless fullscreen toggle (`SetFullscreenState`), compute-swizzled `RGBA8 → BGRA8` present over the window `CAMetalLayer`. |

## Offline D3D12 Trace Capture & Replay

Build `d3d12-replay` (`3.27 GiB` peak RSS on Blood `0.0.26`):

```sh
(cd blood && blood --db /tmp/aspf-replay-db build d3d12_replay.main --release --opt s -o ../out/d3d12-replay)
AW2_D3D12_TRACE=out/d3d12.trace ./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/Game
./out/d3d12-replay out/d3d12.trace --stats
./out/d3d12-replay out/d3d12.trace --dump --until 500
./out/d3d12-replay out/d3d12.trace --shaders
./out/d3d12-replay out/d3d12.trace --replay
```

*(Note: Offline DXR replay handles `trace-format` ops `115`/`116`
`CreateStateObjectDesc`/`AddToStateObjectDesc` [emitted by `win32-d3d12-com/state_object.blood`],
`EXISTING_COLLECTION` non-empty `pExports` filter/rename, live Metal 4 BLAS/TLAS builds [including
the GPU `pf_replay_reloc_instances` kernel], `CopyAS`, `EmitPostbuildInfo`, `CreateSRV(RT_AS)`,
SBT local-root `.Descriptor`/`.DescriptorTable` relocation [via `pf_replay_reloc_sbt`], and
direct/indirect `DispatchRays` [including `DEFAULT`-heap arg/count buffers via
`pf_replay_reloc_indirect_rays`]; legacy header-only ops `18`/`19` and `DEFAULT` arg + local-root
`.Descriptor`/`.DescriptorTable` stay honestly `.Unsupported` [optional shader-ID remap for
non-ASPF traces and cross-adapter undersized scratch substitution also remain unimplemented]. All
`5` specialist CLI modes — `--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`, and
`--nr-compare` — are live [using `opendlss-nr-metal` for `--nr-*`; `--root-msc`, `--linear-msc`,
and guarded `PFCDSP` replay remain honestly unsupported].)*

## Verification Checklist

Always enable Metal validation (`MTL_DEBUG_LAYER=1`) and run strictly **one `packages/<name>` per
`blood test` invocation** from `blood/` with an isolated `BLOOD_DB` (separate from `blood lint`):

```sh
# 1. Core Metal 4, D3D12, cubin, Vulkan & replay package tests
(cd blood && for p in metal-core d3d12-types d3d12-resources d3d12-pipeline d3d12-cmdlist d3d12-extras cubin-metal d3d12-replay; do
  MTL_DEBUG_LAYER=1 blood --db /tmp/aspf-gpu-test test "packages/$p" || exit 1
done)

# 2. Win32 D3D11, D3D12 COM, DXGI, Vulkan & GPU vendor shims
(cd blood && for p in win32-dxgi win32-d3d10 win32-d3d11 win32-d3d12-com win32-vulkan win32-gpu-vendor; do
  MTL_DEBUG_LAYER=1 blood --db /tmp/aspf-gpu-test test "packages/$p" || exit 1
done)

# 3. Guest GPU corpus (tests/guest-corpus/ + tests/fixtures/ + tools/moltenvk/)
python3 tools/blood_guest_corpus.py --runner ./out/port-runner

# 4. Hygiene (checks [8/10] zero Metal in win32-*), doctor & runner build
bash scripts/audit_repo_hygiene.sh
tools/opsdb.sh doctor --repo .
scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
```

Confirm **0 Metal validation errors** in stderr. See `docs/D3D12.md` for design details.
