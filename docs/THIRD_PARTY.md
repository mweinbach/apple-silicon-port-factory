# Third-Party Tools, Optional References & Middleware

The runtime does not embed or invoke Wine, CrossOver, or D3DMetal at runtime; selected Win32/NT
algorithms and compatibility logic ported or adapted from [Wine](https://www.winehq.org/)
(Wine 11.23 and 12.0-rc2) and other `LGPL-2.1-or-later` references are permitted in Rust source
files and in Blood packages under `blood/packages/win32-*/` (plus the 6 allowlisted
`blood/packages/port-manifest/` tables) with
proper attribution (see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) and
[LICENSE-LGPL-2.1](../LICENSE-LGPL-2.1)). External components fall into three groups:
universal runtime/build libraries, optional shallow clones in the gitignored `third_party/` folder
used as API/format references (no git submodules), and proprietary middleware shipped by games.

Fetch or refresh optional references with `./scripts/third_party.sh` (default fetches `directx-headers`
and `vgmstream`). Pass `--all` to include every reference checkout.

---

## 1. Universal Runtime & Build Tools (Host-Installed)

| Component | Version | How it's used | Install |
|---|---|---|---|
| **Apple Metal Shader Converter** (`libmetalirconverter.dylib`) | 4.0.1 | Optional reference compiler for `msc` and `prefer-native` on macOS. | `./scripts/install_metal_shader_converter.sh` → `~/.local/opt/metal-shaderconverter` (override `METAL_IRCONVERTER_DYLIB`) |
| **dxilconv** (`libdxilconv.dylib`) | Pinned DXC commit (NCSA) | Optional SM 4/5 FXC DXBC → DXIL converter for the MSC path. Built from open-source Microsoft DXC with a small macOS build patch. | `crates/dxil-metal/tools/dxilconv/build.sh` → `~/.local/lib` (override `AW2_DXILCONV`) |
| **MoltenVK** (`libMoltenVK.dylib`) | 1.4.0 (or Homebrew / Vulkan SDK) | Optional runtime backend dynamically `dlopen`ed by `crates/win32-rt/src/misc/vulkan_1.rs` for Windows Vulkan games. | `crates/dxil-metal/tools/moltenvk/build.sh` or `brew install molten-vk` (override `PORT_VULKAN_DYLIB`) |
| **FFmpeg** (`libavutil 61`, `libavcodec 63`, `libavformat 63`, `libswscale 10`, `libswresample 7`) | 9.0.1 (LGPL-2.1+) | Optional media decode/demux runtime dynamically `dlopen`ed by `crates/win32-rt/src/misc/mediadecoders/ffmpeg.rs`. | `./scripts/build_ffmpeg.sh` → `~/.local/opt/ffmpeg-9.0.1/lib` (override `PORT_FFMPEG_LIB_DIR`; auto-discovered before Homebrew) |
| **Xcode Metal Toolchain** (`xcrun -sdk macosx metal`) | Matching Xcode | Builds native Direct3D and Naga-generated MSL into `.metallib` files. | Xcode / `xcodebuild -downloadComponent MetalToolchain` |

---

## 2. Optional Reference Checkouts (`third_party/`, gitignored)

Fetched via `./scripts/third_party.sh` (plain `git clone --depth 1`, no git submodules):

### Universal API & format references
| Reference | Upstream | Role |
|---|---|---|
| `wine-12` | [wine-mirror/wine](https://github.com/wine-mirror/wine) | Win64 API declarations, conformance tests and implementation references pinned to `wine-12.0-rc2`. |
| `directx-headers` | `microsoft/DirectX-Headers` | Authoritative D3D12/DXGI COM vtable layouts, structs, and GUIDs for `win32-rt` and `d3d12-metal`. |
| `faudio` | `FNA-XNA/FAudio` | Reference for XAudio2 semantics (today `xaudio2_9redist.dll` runs on our CoreAudio WASAPI shim). |
| `vgmstream` | `vgmstream/vgmstream` | Wwise `.wem` Vorbis codebook tables (consumed at build time by `crates/wwise-audio/build.rs`) and decoder reference. |
| `wwiser` | `bnnm/wwiser` | Wwise 2022.1 (v145) `.bnk` HIRC layout reference for `crates/wwise-audio`. |
| `opendlss-nr` | `maanHimself/OpenDLSS-NR` (MIT) | Reference implementation and parity specifications for the opt-in Metal 4.1 neural rendering backend in `crates/d3d12-metal/src/metal/nr/` (contains no NVIDIA weights or headers). |
| `DirectStorage` / `NVIDIA/libdeflate` | `microsoft/DirectStorage` (Apache-2.0) · `NVIDIA/libdeflate` (MIT / Apache-2.0, Eric Biggers & NVIDIA) | Microsoft GDeflate v1 specification, 32-way interleaved Deflate64 bitstream layout, and 2-level Huffman decode-table algorithm referenced by `crates/win32-rt/src/misc/dstorage/gdeflate.rs`. |

### Wine reference and export audit

Run the following commands from the repository root. The optional checkout contains the
[12.0-rc2 source](https://github.com/wine-mirror/wine/tree/a2dbe4e6354dfa797077a08d9674ddd274530a98)
and the [11.23 tag](https://github.com/wine-mirror/wine/tree/6a4bd25bb98dd0a840bef4a5ee8e8f4e07f3a987)
used by the previous binding pass. The fetch script checks both commit IDs and leaves an
existing checkout at its current revision. The runtime and ordinary builds work without it.

```sh
./scripts/third_party.sh wine-12
python3 tools/wine_exports.py --since wine-11.23 gdiplus vcomp vcomp90 vcomp100 vcomp110 vcomp120 vcomp140 fwpuclnt
python3 tools/wine_exports.py --summary shcore shlwapi wininet oleaut32
python3 -B -W error -m unittest tools.test_wine_exports
python3 -B tools/wine_nls_bestfit.py --check
cargo opsdb -- win32-sync
python3 -B tools/wine_exports.py --all-dlls --check-bound-ordinals
cargo opsdb -- doctor
cargo test -p win32-rt --target aarch64-apple-darwin --test export_catalog --test wine_reference -- --include-ignored --test-threads=1 --nocapture
cargo test -p win32-rt --example wine_gaps -- --test-threads=1
mkdir -p out
python3 -B tools/wine_exports.py --all-dlls | cargo run --quiet -p win32-rt --example wine_gaps > out/wine-gaps.tsv
PORT_TEST_INTERP_LOOPS=1 cargo test -p port-loader --target aarch64-apple-darwin --test os_guest_corpus -- win32_ --test-threads=1
PORT_TEST_INTERP_LOOPS=1 cargo test -p port-loader --target aarch64-apple-darwin --test wine_guest_corpus -- --test-threads=1
PORT_TEST_INTERP_LOOPS=1 cargo test -p port-loader --target aarch64-apple-darwin --test wine_abi_guests -- --ignored --test-threads=1
PORT_TEST_INTERP_LOOPS=1 cargo test -p port-loader --target aarch64-apple-darwin --test wine_stub_exceptions -- --ignored --nocapture
```

The Python scanner compares literal DLLs in `db/win32_apis.tsv` to the optional
checkout. An `@` means the declaration gives no fixed ordinal. By default
`--check-bound-ordinals` scans matching catalog DLLs. Add `--all-dlls` to include
every x64 DLL spec, even where the runtime has no provider yet. The checker rejects
missing or conflicting slots for bound names. It reports the ODBC32 #86 spelling
difference separately.

The Rust tests follow DLL aliases and selected forwards, compare the registry to
the catalog in both directions, and check the export list used for PE synthesis.
The export catalog test also checks that every name and ordinal marked with the Wine
exception provider reaches a compiled exception thunk and vice versa.
The optional `wine_stub_exceptions` test checks the compiled address of each stub
before generating a guest that calls those entries through a Win64 exception frame.
It checks the noncontinuable flag, module, name or ordinal payload, and instruction
address for ordinary exports and syscalls. A passing exception test confirms the
failure contract only.
`wine_gaps` reads the full TSV on stdin. It emits unresolved public names, vacant
anonymous slots and mismatched ordinals, plus the original spec line for review.
The report stays in the ignored `out/` directory.

The Windows corpus requires Zig. The compiler ABI fixtures require Clang with
the MSVC Windows target and `lld-link` on the search path. Both harnesses use
private virtual drives. With `PORT_TEST_INTERP_LOOPS=1` they exercise interpreter,
live JIT and prewarmed AOT execution. See [Wine 12 binding coverage](WINE_BINDINGS.md)
for the definitions of the counts and the limits of the tests.

### Alan Wake 2 / engine middleware references
Pinned to match the versions shipped by Alan Wake 2 v1.2.10:

| Reference | Upstream | Pin | Role |
|---|---|---|---|
| `fidelityfx-sdk` | `GPUOpen-LibrariesAndSDKs/FidelityFX-SDK` | `v2.3.0` | ABI layout reference for `amd_fidelityfx_loader_dx12.rs` (which routes upscaling into native MetalFX). |
| `streamline` | `NVIDIA-RTX/Streamline` | `v2.7.2` | ABI reference for stubbing `sl.interposer.dll` cleanly. |
| `physx-3.4` | `NVIDIAGameWorks/PhysX-3.4` | 3.4.2 + APEX 1.4.1 | Struct/ABI reference for PhysX middleware. |
| `nvcloth` | `NVIDIAGameWorks/NvCloth` | 1.1.6 | Cloth simulation ABI reference. |
| `nrd` / `nri` | `NVIDIA-RTX/NRD`, `NRI` | v4.3.6 / v1.99 | RT denoiser shader & render interface reference. |
| `nv_cluster_builder` | `nvpro-samples/nv_cluster_builder` | `main` | Meshlet cluster builder reference. |
| `luau` | `luau-lang/luau` | `master` | Game scripting VM reference (`Luau::` in AW2). |
| `mimalloc` | `microsoft/mimalloc` | v2.1.2 | Engine allocator struct reference (`mi_*` in AW2). |
| `recastnavigation` | `recastnavigation/recastnavigation` | `main` | Reference for navigation mesh replacement. |

---

## 3. Proprietary Middleware Handled at Runtime

| Middleware | How we handle it |
|---|---|
| **Audiokinetic Wwise 2022.1** | Runs as original guest code over our CoreAudio WASAPI shim for any game, or natively via `crates/wwise-audio` (`AW2_AUDIO=native` for Alan Wake 2). |
| **Compression DLLs (`oo2core_*`, `zstd`, `lz4`)** | Let shipping PE DLLs execute natively through `x86-runtime`'s ARM64 block JIT unless a real, tested native implementation exists — never stub them with `memcpy`. |
| **Coherent Gameface (`cohtml`, `RenoirCore`, `v8`)** | Runs through `x86-runtime` + `d3d12-metal` (V8 with `--jitless` when configured via `game.toml` to avoid guest RWX codegen). |
| **Bink 2 (`bink2w64.dll`)** | Runs through `x86-runtime`; historical BinkGPU SM 5.0 shader tests used `libdxilconv` → Metal 4, and Bink audio runs via `xaudio2_9redist.dll` on our WASAPI shim. |
| **Vendor upscalers & anti-tamper/SDKs (`sl.interposer`, `libxess`, EOS, Razer Chroma)** | Honest stubs or native redirects (`amd_fidelityfx_loader_dx12` routes upscaling to Apple `MTL4FXSpatialScaler` MetalFX). |

---

## 4. Permitted LGPL-2.1-or-later Reference Ports

Original repository code remains dual-licensed under `MIT OR Apache-2.0` ([LICENSE-MIT](../LICENSE-MIT),
[LICENSE-APACHE](../LICENSE-APACHE)). Portions ported or adapted from open-source `LGPL-2.1-or-later`
references — in particular **[Wine](https://www.winehq.org/)** (reference versions 11.23 and 12.0-rc2,
`https://gitlab.winehq.org/wine/wine`) — are permitted in Rust source files and under
`blood/packages/win32-*/` (plus the 6 allowlisted `blood/packages/port-manifest/` tables), governed
by `LGPL-2.1-or-later` ([LICENSE-LGPL-2.1](../LICENSE-LGPL-2.1)). Ported files must retain clear
upstream copyright/origin attribution notices (and, under `blood/packages/win32-*/`, per-file
`SPDX-License-Identifier: LGPL-2.1-or-later` headers) and be recorded in
[THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md). Non-`win32` Blood core packages remain
strictly `MIT OR Apache-2.0` (so `d3d12-replay` stays `MIT OR Apache-2.0`).
