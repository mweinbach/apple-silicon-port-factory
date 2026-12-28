# GPU Vendor Bridges, MetalFX Upscalers, DXGI & Hot-Path Rules

## 1. Upscaler & GPU Vendor Middleware Bridges (Zero Metal/`objc2` in `win32-*`)

All GPU upscaler and middleware bridges live in `blood/packages/win32-gpu-vendor/` (and `win32-d3d12-com`
/ `win32-d3d11`) and route strictly through `d3d12-*` / `cubin-metal` / `dlss45-metal`:

| Module | Real Behavior | Honest Refusals / Caveats |
|---|---|---|
| `amd_fidelityfx_loader_dx12.rs` | MetalFX Temporal (`upscale_temporal`) + Spatial/bilinear fallback; exact FSR3 Halton `(2,3)` jitter; `FRAMEGENERATIONSWAPCHAIN_{WRAP,NEW,FOR_HWND}_DX12`; clears `outReactive` via `ClearUnorderedAccessViewFloat` | Refuses Frame Generation (`0x0002_xxxx`, `INTERPOLATION*`) with `FFX_API_RETURN_NO_PROVIDER` (`4`) + `stub!` |
| `nvngx_dlss.rs` | D3D12 `SuperSampling` (`1`) & `ImageSignalProcessing` (`9`) → MetalFX Temporal (`NVSDK_NGX_D3D12_EvaluateFeature`), `win64_bridge!` for float/double `Set` slots | `Available = 0` & `NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED` (`0xBAD0_0001`) for FrameGen (`11`), DeepDVC (`12`), RayRecon (`13`), Vulkan NGX. Missing keys return `FAIL_INVALID_PARAMETER` (`0xBAD0_0005`), never `1` |
| `libxess.rs` (D3D12) & `libxess_dx11.rs` (D3D11, 51 exports + `INTC_D3D11_Xess*`) | XeSS 1.3 scaling factors (`3.0`/`2.3`/`2.0`/`1.7`/`1.5`/`1.3`/`1.0`), `win64_bridge!` for all float-taking exports, real MetalFX Temporal/Spatial/bilinear (D3D11 extracts backing `d3d12_metal` resources, flushes `imm_exec`, uses 4-slot `CommandAllocator` ring + `queue.defer_release`) | Rejects `XESS_INIT_FLAG_EXTERNAL_DESCRIPTOR_HEAP`; logs non-zero subrect base offsets once via `stub!` |
| `amd_ags_x64.rs` | Exact 32-byte `AGSGPUInfo` & 120-byte `AGSDeviceInfo`, real Apple Silicon Metal adapter info (`vendorId = 0x106B`, `AGSAsicFamily_Unknown`), real `IUnknown::Release`, command-list `BeginEvent`/`EndEvent`/`SetMarker` | `extensionsSupported = 0` |
| `nri.rs` + `nrd.rs` | D3D12-backed NRI + native NRD v4.3.6 with 7 DXC-compiled signed `cs_6_0` DXIL compute shaders across 21 denoiser modes | `nrd.dll` is intentionally NOT in `BUILTIN_OVERRIDES` (retail PE runs via ARM64 JIT; builtin serves as fallback) |
| `dstorage.rs` | Real Microsoft GDeflate v1 (`libz` raw DEFLATE `windowBits = -15`, 8B `TileStreamHeader` + `tile_offsets`), FIFO queue, `MEMORY`/`BUFFER`/`TEXTURE_REGION`/`MULTIPLE_SUBRESOURCES*` D3D12 CopyQueue uploads, `ID3D12Fence` & Win32 `SetEvent` sync | Corrupt streams fail honestly with `E_DSTORAGE_DECOMPRESSION_ERROR` (never `memcpy`); unknown compression fails `E_NOTIMPL` |
| `directml` | Real `IDMLDevice1`/`Operator`/`CompiledOperator`/`BindingTable`/`CommandRecorder` executing CPU-backed D3D12 buffer tensors (Gemm, Conv1D/2D/3D, Pooling, ElementWise, Activations, Reduce, Norm, Cast, Join, Split, Graph) | Runs via `win32-d3d12-com` + `d3d12-*` Blood packages |

## 2. DXGI Adapter Reporting, Display Registry & Fullscreen Transitions

- **Adapter & WDDM version (`win32-dxgi`, `win32-d3d11`):**
  - Reports non-zero `SubSysId = 0x106B_0001`, `Revision = 1`, and packed WDDM 3.2 Metal 4 UMD
    driver version `32.0.15.4000` (`(32 << 48) | (0 << 32) | (15 << 16) | 4000`) via
    `CheckInterfaceSupport` for `IDXGIDevice[1]` / `ID3D10Device` / `ID3D11Device`.
  - `advapi32.rs` seeds `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0000`
    (`DriverVersion`, `DriverDate`, `DriverDesc`, `ProviderName`, `MatchingDeviceId`, VRAM sizes)
    so games checking driver age/version via registry pass cleanly.
- **`IDXGISwapChain::SetFullscreenState` (`d3d11/swapchain.rs`, `d3d12/swapchain.rs`, `macos/appkit.rs`):**
  - Toggles native macOS borderless fullscreen on the target/containing screen (saving & restoring
    window frame, `styleMask`, `level`, `collectionBehavior`, and title; auto-hiding menu bar & Dock
    while key). Guarded against `window_set_frame`/`window_set_style` clobbering while active;
    cleanly tracks state in headless or iOS `single_surface_mode()`.

## 3. CPU Hot-Path Rules for D3D12 Command Recording & CS Thread

Measured via `/usr/bin/sample` on `d3d12-metal-cs` and real 60+ FPS gameplay:

1. **Zero-reallocation tracking (`blood/packages/d3d12-cmdlist/`):**
   - Avoid fresh heap allocations or clones inside per-encoder or per-barrier hot paths; reuse
     backing capacity in place.
2. **Coalesced resource-registry lookups (`blood/packages/d3d12-resources/`, `d3d12-cmdlist/`):**
   - Acquire the resource registry once per dispatch (or skip when all slots are empty), and
     preserve single-buffer fast paths when spans do not alias.
3. **Zero-alloc D3D12 COM recording (`blood/packages/win32-d3d12-com/`):**
   - Use small inline buffers/arrays for common barrier, viewport, descriptor-heap, root-constant,
     vertex-buffer, and clear-rect counts; read all guest descriptors via unaligned-safe helpers
     (`port-guest-mem` / `port-bytes`), and coalesce contiguous `CopyDescriptors` runs.
4. **Apple AGX `MTL4CounterHeap` ceiling (~31–32 per process):**
   - Never allocate one `MTL4CounterHeap` per draw or per D3D11 query object! Pool queries into
     shared 4096-slot heaps (`win32-d3d11` timestamps, `d3d12-cmdlist` pass timing).
