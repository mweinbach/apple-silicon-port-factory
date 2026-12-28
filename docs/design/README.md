# Design Notes (`docs/design/`)

> **Historical archive:** Files in this directory are design memos, audits, and experiment notes
> from earlier development phases and reference pre-cutover `crates/` paths archived on the
> `legacy-rust` branch (`archive/legacy-rust` tag). Treat current `blood/packages/` sources, tests,
> and the top-level guides (starting with [`docs/STATUS.md`](../STATUS.md)) as the source of truth.

## Advice & Architecture Memos

| Document | Topic |
|---|---|
| [`ADVICE_A3.md`](ADVICE_A3.md) | Advice for A3: Wwise 2022.1.4 mixing semantics, for parity |
| [`ADVICE_DXR.md`](ADVICE_DXR.md) | Advisor review of `DXR.md` |
| [`ADVICE_M2_A1.md`](ADVICE_M2_A1.md) | Design advice: M2 (Win32 windowing on AppKit) and A1 (WASAPI on CoreAudio) |
| [`ADVICE_M3.md`](ADVICE_M3.md) | D3D12 + DXGI on Metal (first frame → main menu) |
| [`ADVICE_SEH.md`](ADVICE_SEH.md) | C++/SEH exceptions crossing Rust replacement frames |

## Direct3D, Barriers & Resource Layout

| Document | Topic |
|---|---|
| [`D3D11_NATIVE_DXBC.md`](D3D11_NATIVE_DXBC.md) | Original DXBC in the Direct3D runtime |
| [`D3D12_BARRIER_CLEAR_AUDIT.md`](D3D12_BARRIER_CLEAR_AUDIT.md) | D3D12 → Metal barrier, encoder split, and clear audit (`eprof26`) |
| [`D3D12_GUEST_SHADER_ERRORS.md`](D3D12_GUEST_SHADER_ERRORS.md) | D3D12 command failures at the guest boundary |
| [`LINEAR_COMPUTE.md`](LINEAR_COMPUTE.md) | Automatic linear layout for D3D12 compute |
| [`NATIVE_PLACED_COLOR_CLEAR.md`](NATIVE_PLACED_COLOR_CLEAR.md) | A whole color clear after sampling an overlapping placement |
| [`NATIVE_PLACED_FRAGMENT_CLEAR.md`](NATIVE_PLACED_FRAGMENT_CLEAR.md) | A whole RTV clear after a possible fragment read |
| [`NATIVE_PLACED_INDIRECT_CLEAR.md`](NATIVE_PLACED_INDIRECT_CLEAR.md) | A whole color clear after an indirect read |
| [`NATIVE_PLACED_RESOURCES.md`](NATIVE_PLACED_RESOURCES.md) | Placed resources in native D3D12 submissions |
| [`TYPED_BUFFER_METADATA.md`](TYPED_BUFFER_METADATA.md) | Original format in a typed buffer descriptor |
| [`TYPED_BUFFER_VIEWS.md`](TYPED_BUFFER_VIEWS.md) | Typed buffer views on Metal |

## Native DXIL & Shader Pipeline

| Document | Topic |
|---|---|
| [`NATIVE_SHADER_PIPELINE.md`](NATIVE_SHADER_PIPELINE.md) | A native shader compiler for Port Factory |
| [`SHADER_PIPELINE_EVIDENCE.md`](SHADER_PIPELINE_EVIDENCE.md) | Evidence for the native shader compiler proposal |
| [`SHADER_STAGE_REUSE.md`](SHADER_STAGE_REUSE.md) | Reusing shader builds across mixed recipes |
| [`DXIL_SPIRV_REFERENCE.md`](DXIL_SPIRV_REFERENCE.md) | DXIL to Metal through validated SPIR-V |
| [`NATIVE_COMPUTE_PASSES.md`](NATIVE_COMPUTE_PASSES.md) | Native DXIL compute experiments |
| [`NATIVE_DECODED_FLOAT_FILTERING.md`](NATIVE_DECODED_FLOAT_FILTERING.md) | Native filtering of BC6H and RGB9E5 |
| [`NATIVE_DEPTH_COPY_REUSE.md`](NATIVE_DEPTH_COPY_REUSE.md) | Overlapping depth clears after a whole copy |
| [`NATIVE_DESCRIPTOR_ADMISSION.md`](NATIVE_DESCRIPTOR_ADMISSION.md) | Native D3D descriptor admission on Metal 4 |
| [`NATIVE_DISPATCH_BOUNDS.md`](NATIVE_DISPATCH_BOUNDS.md) | Fixed image use in a direct compute dispatch |
| [`NATIVE_DRAW_PASSES.md`](NATIVE_DRAW_PASSES.md) | Sharing a Metal render pass across native direct draws |
| [`NATIVE_DXIL_COMPUTE_SYNCHRONIZATION.md`](NATIVE_DXIL_COMPUTE_SYNCHRONIZATION.md) | Compute participation and shared publication |
| [`NATIVE_DXIL_CONVERGENCE.md`](NATIVE_DXIL_CONVERGENCE.md) | DXIL rendezvous and fragment gradients |
| [`NATIVE_DXIL_DEFINEDNESS.md`](NATIVE_DXIL_DEFINEDNESS.md) | Missing inputs to native DXIL phis |
| [`NATIVE_DXIL_GRAPHICS.md`](NATIVE_DXIL_GRAPHICS.md) | Native DXIL vertex and pixel stages |
| [`NATIVE_DXIL_PHI_REFINEMENT.md`](NATIVE_DXIL_PHI_REFINEMENT.md) | Explicit DXIL `undef` inputs to PHIs |
| [`NATIVE_DXIL_RAY_QUERY.md`](NATIVE_DXIL_RAY_QUERY.md) | Native DXIL inline ray queries |
| [`NATIVE_DXIL_TYPED_BUFFERS.md`](NATIVE_DXIL_TYPED_BUFFERS.md) | Native DXIL typed buffers |
| [`NATIVE_DXIL_WAVES.md`](NATIVE_DXIL_WAVES.md) | Native DXIL waves |
| [`NATIVE_GEOMETRY.md`](NATIVE_GEOMETRY.md) | Native geometry shaders on Metal 4 |
| [`NATIVE_MESH_SHADERS.md`](NATIVE_MESH_SHADERS.md) | Native DXIL mesh pipelines |
| [`NATIVE_RASTER_ORDER.md`](NATIVE_RASTER_ORDER.md) | Native DXIL rasterizer-ordered views on Metal 4 |
| [`NATIVE_RENDER_LOAD.md`](NATIVE_RENDER_LOAD.md) | Returning to an opaque `R16_FLOAT` render target |
| [`NATIVE_RG32_BUFFER.md`](NATIVE_RG32_BUFFER.md) | Read and write an `RG32Uint` buffer in a native compute dispatch |
| [`UNORM_PRECISION.md`](UNORM_PRECISION.md) | Diagnosing `RGB10A2` compute differences |

## DXR, Shader Kit & Vulkan

| Document | Topic |
|---|---|
| [`DXR.md`](DXR.md) | DXR on Metal 4: design memo (M4) |
| [`DXR_SHADER_PIPELINE.md`](DXR_SHADER_PIPELINE.md) | DXR state capture and replay |
| [`NATIVE_DXR.md`](NATIVE_DXR.md) | Native DXIL libraries and `DispatchRays` |
| [`SHADER_KIT_COVERAGE.md`](SHADER_KIT_COVERAGE.md) | Native shader coverage on M3 Ultra |
| [`SHADER_KIT_RESULTS.md`](SHADER_KIT_RESULTS.md) | Earlier shader kit results on M3 Ultra |
| [`VULKAN_MESH.md`](VULKAN_MESH.md) | Vulkan EXT task and mesh programs on Metal |

## Lifting & V8

| Document | Topic |
|---|---|
| [`FULL_DLL_LIFT_ROADMAP.md`](FULL_DLL_LIFT_ROADMAP.md) | Full-image guest DLL lift roadmap (`g28` / `g29`) |
| [`V8_FINAL_27_BUILTINS.md`](V8_FINAL_27_BUILTINS.md) | V8 final 27 embedded builtins — `g28` integration spec (`100%` V8 embedded blob coverage) |
