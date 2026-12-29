# What's Needed

Two things stand between where the repo is today and the [End Goal](END_GOAL.md):
1. **Host tools & libraries** needed on your Mac to build and exercise every backend.
2. **Codebase gaps** that still need real engineering work.

Related docs: [End Goal](END_GOAL.md) · [What's Next](WHATS_NEXT.md) · [ToDos](TODOS.md) ·
[Status](STATUS.md) · [Third-Party Dependencies](THIRD_PARTY.md)

---

## 1. Host Machine Prerequisites

### Required for the universal factory
- **Apple Silicon Mac** running macOS with **Metal 4** support and Xcode Command Line Tools.
  *(Full `port-runner` and iOS staticlib builds measured under `blood 0.0.26` peak at `46.76 GiB` and
  `46.80 GiB` RSS respectively, and `blood check` peaks at `13.47 GiB`, so `>= 64 GiB` RAM is
  recommended for full local builds; `port-factory` peaks at `3.93 GiB` and `d3d12-replay` at
  `3.22 GiB`.)*
- **Blood `0.0.26` toolchain** (`blood-0.0.26-macos-arm64.tar.gz` from
  [anomalyco/blood v0.0.26](https://github.com/anomalyco/blood/releases/tag/v0.0.26)).
- Install Xcode’s **Metal Toolchain** for [native compilation](SHADERS.md) and run
  `./scripts/setup.sh`. macOS and iOS builds default to `PORT_SHADER_COMPILER=native`.
  Only explicit `msc` or `prefer-native` comparisons need Apple Metal Shader Converter.
- **No Git LFS required** — all active `db/*.tsv` catalogs checked by `tools/opsdb.sh doctor` are
  plain text (the legacy large Alan Wake 2 analysis tables live on `legacy-rust`).
- **Optional `third_party/` reference repos** (no git submodules; shallow clones only):
  ```sh
  ./scripts/third_party.sh        # minimal: directx-headers + vgmstream (~35 MB)
  ```
- **Your own legally owned Windows x86-64 game(s)** on disk (Steam, Epic/Heroic, Battle.net, GOG, or standalone).

### Optional host libraries (needed for specific backends)
| Backend / Feature | What you need | How to get it |
|---|---|---|
| **Optional runtime HLSL fallback & `lib_*` linking (`D3DCompile*` / `ID3D11Linker`)** | `libdxcompiler.dylib` or `dxc` CLI | Only needed outside the built-in pure-Blood SM 4.0/4.1/5.0 VS/PS/GS/HS/DS/CS + `rootsig_1_0`/`1_1` subset (override `DXC_DYLIB` or install to `~/.local/lib` / Homebrew; disabled by `PORT_HLSL_COMPILER=native`) |
| **Compatibility conversion of FXC shader model 4/5** | `libdxilconv.dylib` | Archived build script at `legacy-rust:crates/dxil-metal/tools/dxilconv/build.sh` (installs to `~/.local/lib`, override `AW2_DXILCONV`) |
| **Optional MoltenVK backend for Vulkan** | `libMoltenVK.dylib` | `brew install molten-vk` (or build with `tools/moltenvk/build.sh`; override `PORT_VULKAN_DYLIB`) |
| **Native Direct3D, OpenGL and offline SPIR-V → `.metallib`** | Xcode Metal Toolchain (`xcrun -sdk macosx metal`) | `xcodebuild -downloadComponent MetalToolchain` |
| **Windows guest corpus (`tools/blood_guest_corpus.py`)** | Zig 0.16.0 | On `PATH` or set `ZIG=/path/to/zig` |

---

## 2. Engineering Gaps Still Needed in the Codebase

Everything below is real technical work still missing or unhardened. Individual work items are
tracked in [docs/TODOS.md](TODOS.md).

### Real multi-game runtime validation (biggest gap right now)
- Almost all end-to-end game hours so far have been on Alan Wake 2 and standalone DLLs (`zlib1.dll`).
- We need real bring-up runs on **non-Northlight games** (D3D12, D3D11, and Vulkan) using pure
  `port-runner` + `game.toml` to flush out real-world Win32, CRT, COM, JIT, and GPU assumptions
  that unit tests cannot catch.

### Graphics on shipping games

- Validate D3D11 mip generation, indirect draws, geometry shaders, tessellation, depth readback and
  shared resources on another engine. `DrawAuto` still has an explicit stub path; SM 5.0 hull/domain
  tessellation runs natively across full and compact/multi-patch compact layouts.
  The fixture and unit coverage is recorded in [Status](STATUS.md).
- The Vulkan guest fixture presents and resizes on live MoltenVK. Exercise the same path with
  a shipping Vulkan title.
- Check D3D12 barrier and residency behavior on a non-Northlight engine. Spatial MetalFX has
  run in gameplay. Temporal MetalFX needs validation with a shipping game's depth, motion
  vectors and jitter.

### CPU and Win32 coverage

- Use profiles from the next offline game to find gaps in parallel AOT prewarming, indirect
  control flow and interpreter fallbacks. A catalog family can contain an unsupported form.
- Exercise the APIs the game actually imports, including COM calls resolved at runtime.
  Static implementation kinds and stub sites are starting points for guest conformance tests.
- Validate dynamically generated guest code and its memory permissions on managed runtimes.
  For audio capture, the current WASAPI endpoint supplies paced silent packets.

### Packaging and gameplay

- Launch a shipping offline title from its bundle in Finder and verify gameplay and save/load.
  The packager already stages the runner, worker and available converter libraries.
- Complete Return 0 and Chapter 1 in Alan Wake 2 with the terrain fix and audio updates enabled.
  [Ordered milestones](WHATS_NEXT.md)
