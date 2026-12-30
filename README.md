# Apple Silicon Port Factory (Experimental)

[![CI](https://github.com/mweinbach/apple-silicon-port-factory/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/mweinbach/apple-silicon-port-factory/actions/workflows/ci.yml)

**[Standalone ASPF and release guide](docs/RELEASE.md)** · Steps 2–4 and 6–10 cover
packaging, the Runtime SDK, stores, SwiftUI and local DMG builds. Public signing
and notarization, owned canaries (Step 1) and USB iPhone execution (Step 5) remain open.

**[Project board](https://mweinbach.craft.me/aspc-whats-next)** — what is being worked on, known
issues, and proposed optimizations, each tied to the code it would touch.

> [!WARNING]
> **Experimental Research Project — Bring Your Own Legally Owned Games Only**
>
> This repository is an **experimental** open-source runtime, binary translator, and porting
> research framework aimed at running **legitimate Windows x86-64 games that you already legally
> own** natively on Apple Silicon (`aarch64-apple-darwin` macOS and `aarch64-apple-ios` iOS/iPadOS)
> using Metal 4 and MetalFX — **with no Wine, CrossOver, or D3DMetal at runtime**.
>
> - **No game files are distributed here.** No copyrighted executables, DLLs, shaders, audio banks,
>   textures, or game assets are included. You must supply your own legally purchased Windows game
>   installs.
> - **Experimental status.** Expect rough edges, missing Win32/COM/graphics APIs, and per-game
>   compatibility gaps. Pull requests adding new game targets, Win32 APIs, x86-64 instructions, or
>   graphics/audio fixes are welcome (see [CONTRIBUTING.md](CONTRIBUTING.md)).
> - **No anti-cheat or DRM circumvention.** Kernel anti-cheat requirements are detected and
>   reported honestly (`tools/opsdb.sh anticheat-audit`); bypasses are explicitly out of scope.
> - **No affiliation.** This project is independent and is not affiliated with, endorsed by, or
>   supported by Apple, Microsoft, Remedy Entertainment, Blizzard Entertainment, Valve, NVIDIA, AMD,
>   Audiokinetic, or RAD Game Tools. All trademarks belong to their respective owners.

---

## Architecture

[Developer commands](docs/WORKFLOW.md) · [Package map](docs/ARCHITECTURE.md) · [Catalogs](db/README.md) · [Verified status](docs/STATUS.md)

Use `./dev packages <keyword>` to find source and dependents, `./dev test <package>` to
test a leaf, and `./dev verify` to check tables and repository boundaries. Run
`./dev packages --html out/reports/workspace.html` for an offline searchable package map.

This is a single, self-contained monorepo (zero git submodules; `db/` catalogs are plain text).
The sole active runtime is the **Blood `0.0.26`** workspace under [`blood/`](blood/README.md)
([package index](docs/ARCHITECTURE.md), [workspace](blood/workspace.blood)). The legacy Rust workspace (`crates/`, `games/alan-wake-2/crates/`, and Rust-only tools)
is archived on the deletion-protected `legacy-rust` branch and the `archive/legacy-rust` tag.
Declarative per-game manifests live in `games/<id>/` (including **Overwatch**, **Alan Wake 2**,
and **Marvel's Spider-Man 2**, plus a starter template at
[`games/_template/game.toml`](games/_template/game.toml)).

- **Universal ARM64 execution (`blood/packages/x86-*`, `port-runner`, `port-runner-cli`, `pe-image`)** —
  Loads Windows PE32+ executables and DLLs, translates x86-64 to ARM64/NEON through an interpreter,
  block JIT, relocatable `.aot` disk cache (`--prewarm-aot`), and MSVC FH4/SEH unwinding.
  [macOS and iOS app builds](docs/OPTIMIZING_AOT.md#signed-apps) precompile the guest on a Mac
  and link ARM64 code into the signed executable by default. The standalone `port-runner` binary
  (built via `scripts/build_port_runner.sh`) is completely game-agnostic.
  [Current instruction and export counts](docs/STATUS.md#catalog-totals)
- **Native Win32 & OS layer (`blood/packages/win32-*`)** — Native Blood Windows and middleware DLL
  exports (with 19 Stage-3 `staticlib` domain shards `win32-shard-*`) built directly on macOS/iOS
  primitives: Mach/POSIX threads & sync, `~/Translator` virtual `C:\` filesystem, AppKit/UIKit
  surfaces, raw input, `GameController` XInput + CoreHaptics rumble, `IOHIDManager`
  DualSense/SetupDi, Winsock2, Apple `CryptoKit`/`Security.framework`/`Network.framework`-backed
  cryptography and Schannel TLS, and WASAPI on CoreAudio.
- **Multi-API Metal 4 graphics (`blood/packages/d3d12-*`, `dxil-*`, `native-*`, `shader-*`, `vulkan-*`, `metal-core`, `win32-d3d*`)** —
  - **Direct3D 12**: Metal 4 backend with inline ray query and DXR 1.0/1.1 `CreateStateObject` /
    `AddToStateObject` / `SetPipelineState1` / `DispatchRays` (wired via `d3d12-extras` →
    `d3d12-cmdlist` → `win32-d3d12-com`, gated behind `PORT_DXR=1` in `CheckFeatureSupport`;
    `ExecuteIndirect(DispatchRays)` and `d3d12-replay` DXR remain unimplemented), mesh shaders,
    geometry shader emulation, GPU indirect command buffers, and native `MTL4FXSpatialScaler` /
    `MTL4FXTemporalScaler` MetalFX upscaling (plus `cubin-metal` / `dlss45-metal` for
    user-supplied DLSS DLLs).
  - **[Direct3D 10 and 10.1](docs/D3D10.md)** route supported programmable draws through the
    same renderer while preserving guest interfaces and state.
  - **Direct3D 11.0 / 11.1** supports immediate and deferred contexts and feeds original
    SM 4/5 bytecode to the shared compiler.
  - **[Vulkan](docs/VULKAN_SHADERS.md)** routes through the native `vulkan-*` Metal 4 backend by
    default, with optional MoltenVK (`PORT_VULKAN_BACKEND=moltenvk` / `PORT_VULKAN_DYLIB`; helper
    build/patch scripts live under `tools/moltenvk/`). Captured compatible pipelines can also be
    [packaged](docs/VULKAN_PACKAGING.md) offline.
  - **[Shaders](docs/SHADERS.md)** — In-process native converters (`native-dxil`, `native-dxbc`,
    `native-sm13`, `spirv-decode` / `spirv-msl`) are the default for macOS and iOS builds, backed
    on macOS by Xcode's `metal` and `metallib` tools via `port-runner-cli`'s async worker pool
    (the legacy `dxil-metald` daemon and 9 Rust-only offline shader-kit tools were retired to
    `legacy-rust`; see the archived [shader kit doc](docs/SHADER_KIT.md) and
    [coverage report](docs/design/SHADER_KIT_COVERAGE.md) for historical notes).
- **Audio (`blood/packages/win32-audio`, `wwise-*`)** — CoreAudio-backed WASAPI shim with device
  hotplug and real-time Mach scheduling for any game, native XAudio2/XAPO, FMOD, DirectSound,
  OpenAL, and Bink Audio, plus a standalone Wwise 2022.1 (v145) `.bnk`/`.wem` runtime
  (`wwise-format`, `wwise-vorbis`, `wwise-dsp`, `wwise-engine`).
- **iOS / iPadOS host (`ios/PortHost`)** — UIKit + `CAMetalLayer` reference host embedding
  `libport_ios_host_ios.a` and `libaspf_cryptokit.a` (built via `scripts/build_ios_staticlibs.sh`),
  with touch gamepad overlay, hardware/software keyboard bridge, Taptic Engine rumble passthrough,
  and zero-`MAP_JIT` static `.aot.o` execution.
- **Factory CLI & Diagnostic Toolkit (`blood/packages/port-factory`, `tools/opsdb.sh`)** — PE
  scanner, x86-64 → ARM64 ops catalog, Win32 import auditor, anti-cheat / .NET / shader /
  runtime-hazard auditors, offline `.aot` prewarming, macOS `.app` and iOS `.app`/`.ipa` bundlers,
  and 4-tier x86 differential verification.
  Run `tools/opsdb.sh readiness /path/to/game` to rank static CPU and import blockers before booting.
  [Readiness report](docs/OPS_DB.md#readiness-for-one-game)
- **Per-game targets (`games/`)** — Declarative `game.toml` manifests
  ([`games/_template/game.toml`](games/_template/game.toml),
  [`games/overwatch/game.toml`](games/overwatch/game.toml),
  [`games/alan-wake-2/game.toml`](games/alan-wake-2/game.toml),
  [`games/spider-man-2/game.toml`](games/spider-man-2/game.toml)). Alan Wake 2 now runs on the
  universal `port-runner`; the legacy bespoke `aw2-game` decompilation and `aw2-data` crates live
  on `legacy-rust`.
- **Test fixtures & guest corpus (`tests/`)** — Relocated shader/DXIL fixtures (`tests/fixtures/`),
  Windows guest C/C++ corpus and manifest (`tests/guest-corpus/`, driven by
  `tools/blood_guest_corpus.py`), and MoltenVK build/patch scripts (`tools/moltenvk/`).

---

## Prerequisites & Quick Start

1. **Clone the repository.** No Git LFS is required — all active `db/` catalogs are plain text.
   (The legacy Rust workspace and large Alan Wake 2 Git LFS analysis tables are preserved on the
   `legacy-rust` branch / `archive/legacy-rust` tag.)
   ```sh
   git clone https://github.com/mweinbach/apple-silicon-port-factory.git
   cd apple-silicon-port-factory

   # Optional: check out the archived Rust workspace for historical reference
   git show legacy-rust:README.md
   ```
2. **Install `blood 0.0.26` and the Metal Toolchain in Xcode Components**, then check the build
   host. `blood 0.0.26` binaries are published at
   [anomalyco/blood releases](https://github.com/anomalyco/blood/releases/tag/v0.0.26)
   (`blood-0.0.26-macos-arm64.tar.gz`). Building the full `port-runner` or iOS staticlib requires a
   high-RAM Apple Silicon Mac (`>= 64 GiB` recommended; measured on `blood 0.0.26`, `blood check`
   peaks at `13.47 GiB` RSS, `port-runner` at `46.76 GiB`, iOS staticlib at `46.80 GiB`, while
   `port-factory` peaks at `3.93 GiB` and `d3d12-replay` at `3.22 GiB`).

   ASPF defaults to `PORT_SHADER_COMPILER=native`. Neither macOS nor iOS requires
   an Apple Metal Shader Converter (MSC) download. Use `msc` or `prefer-native`
   only for [reference comparisons and legacy caches](docs/SHADERS.md).
   ```sh
   ./scripts/setup.sh
   ```
   *(Optional)* Fetch upstream reference repositories (`directx-headers`, `vgmstream`, etc.) into
   the gitignored `third_party/` folder with plain shallow clones (no git submodules):
   ```sh
   ./scripts/third_party.sh            # minimal (~35 MB: directx-headers + vgmstream)
   ./scripts/third_party.sh --all      # all optional reference repos
   ```
3. **Build the universal ARM64 runner and factory CLI:**
   Always pass an isolated `--db` / `BLOOD_DB` directory per checkout and per workflow profile
   (never reuse a `BLOOD_DB` across worktrees or run `blood test` in the same DB after
   `blood lint`; see [`blood/README.md`](blood/README.md#5-workflow--store-rules)).
   ```sh
   ./dev build runner
   ./dev build factory
   ```
4. **Audit, prewarm, and launch a Windows game you already own:**
   ```sh
   # Audit Win32 imports, x86-64 instruction coverage, and anti-cheat compatibility
   tools/opsdb.sh win32-audit /path/to/YourGame
   tools/opsdb.sh scan /path/to/YourGame
   tools/opsdb.sh anticheat-audit /path/to/YourGame/Game.exe

   # Prewarm ARM64 .aot block cache and run with a game.toml manifest
   ./out/port-runner --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch --prewarm-aot
   ./out/port-runner --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch

   # Or run directly against any Windows x86-64 .exe / .dll without a manifest
   ./out/port-runner --pe /path/to/app.exe --ops-report --no-run
   ./out/port-runner --pe /path/to/library.dll --call-export ExportName
   ```
5. **Run checks and tests** (from `blood/`, one `packages/<name>` per `blood test` call, using a
   separate `BLOOD_DB` for `lint` vs `test`):
   ```sh
   ./dev check
   ./dev test port-manifest
   ./dev test port-factory
   tools/opsdb.sh doctor --repo .
   bash scripts/audit_repo_hygiene.sh
   ```
6. **Alan Wake 2 (universal `port-runner`):**
   ```sh
   export AW2_GAME_DIR=/path/to/your/AlanWake2
   ./out/port-runner --manifest games/alan-wake-2/game.toml --game-dir "$AW2_GAME_DIR"
   ```

---

## Shipping a macOS app with precompiled shaders

Use the normal development build to record the graphics settings, levels and game
revision you plan to support. Keep that build and its captures for future updates.
For a Direct3D release, the factory can convert the recorded shaders on the build
Mac and sign a separate app that runs without Metal Shader Converter, DXILConv
or the converter worker. The normal packaging command retains runtime conversion.

**For one app to copy between Macs, use `--precompiled-shaders` on its own.**
The app carries Metal intermediate code (AIR) for the game and runtime utilities.
On first launch, Metal compiles the recorded pipelines for the GPU in that Mac.
Later launches reuse the results. This works across the Apple9 shader baseline,
including [Apple10 hardware such as M5](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
The destination needs macOS 27 or later. It can prepare the pipelines offline
without Xcode or the Direct3D converters.

```sh
# Run from the workspace. The output must be a new path.
tools/opsdb.sh steam-convert "/path/to/Development.app" \
  --out "out/precompiled/Game.app" --max-fns 0 \
  --precompiled-shaders
tools/opsdb.sh bundle-verify "out/precompiled/Game.app" --full
```

The input app supplies its game directory and the captures under
`Contents/Resources/ShaderCache`. The factory regenerates the launcher, runner
and game manifest using the current workspace. Check any local manifest edits.
You can also pass an installed game or game directory. To use newer captures,
pass `--shader-manifest DIR` (contains `records.aw2m`) and `--pso-manifest DIR`
(contains `records.p2m`). Otherwise a game directory uses the per-game captures.
Use Xcode’s Metal tools on the build Mac. For iOS, use
`ios-bundle --from-mac-capture DIR` to compile for the device target.

To extend the same revision's coverage, copy both capture directories from the
development app once. Reuse the writable copies across play sessions, then pass
them to `steam-convert` with `--shader-manifest` and `--pso-manifest`. Keep the
blob subdirectories with the records. Start fresh when the target profile changes.

```sh
dev="/path/to/Development.app"
cache="$dev/Contents/Resources/ShaderCache"
capture=$(mktemp -d "$HOME/GameCapture.XXXXXXXX")
ditto "$cache/manifest" "$capture/shaders"
ditto "$cache/pso/pso_manifest" "$capture/pipelines"
exe=$(/usr/libexec/PlistBuddy -c 'Print CFBundleExecutable' "$dev/Contents/Info.plist")
PORT_SHADER_MANIFEST="$capture/shaders" PORT_PSO_MANIFEST="$capture/pipelines" \
  "$dev/Contents/MacOS/$exe"
```

| Option | What ships |
| --- | --- |
| `--precompiled-shaders` | One verified set of Metal libraries, binding data, any required legacy reflection inputs, and portable pipeline recipes. Metal builds device pipelines locally. |
| Add `--native-pipelines host` | Also ship native Metal pipelines for the build Mac's GPU architecture. |
| Add `--native-pipelines family` | Include every architecture the Metal toolchain selects for the target GPU family. This can add gigabytes. Test each target Mac before distribution. |
| Add `--with-moltenvk` | Include the Vulkan runtime for a game that needs it. Direct3D-only builds omit it. |

The runner stores [Metal pipeline archives](https://developer.apple.com/documentation/metal/using-the-metal-4-compilation-api)
under `~/Library/Caches/port-factory/precompiled`, keyed by the signed shader
inventory, GPU name and OS build. Moving the signed app leaves those archives
behind. Clearing the cache or updating the OS can trigger another preparation.
Metal generates code for the actual GPU. A new shader algorithm that needs a
newer feature set still needs its own implementation and capture.

Both native options also ship GPU machine code to save first-launch work on
matching Macs. The factory records actual compute, render and mesh descriptors.
Metal can map multiple Direct3D recipes to one descriptor. The factory splits
large captures after that step and runs `metal-tt` and `metal-lipo` on each part
with its referenced libraries and function specializations. Metal can still
build new or incompatible pipelines from the bundled libraries.

The current shaders target **macOS 27.0**. The build and runtime must select the
same shader family (Apple7, Apple8, or Apple9 on Apple9 and newer GPUs). Capture
and build separately for older families. The Mach-O deployment minimum alone
does not establish shader compatibility.

Before publishing the output directory the factory checks the captures, replays
them from empty application caches, indexes the exact resources, signs the app,
then exercises its launcher with a fresh home directory. Signing is ad hoc by
default. Use `--sign-identity` when appropriate. A verified capture covers only
the recorded variants. Missing Direct3D shaders produce an error. Reproduce them
in a development build, update the captures and rebuild. Games that need live HLSL
compilation or ray-tracing linking still need the development path. Test actual
gameplay and graphics settings on the destination Mac.

You can double-click the app or prepare it before playing. Copy
[the verification script](scripts/check_precompiled_app.sh) alongside the app.
`--prepare` saves pipelines for the current user, then starts a second process
with compilation disabled. A successful replay serves every recorded recipe
and checks both dispatch variants of each runtime utility kernel.

```sh
sh scripts/check_precompiled_app.sh "out/precompiled/Game.app" --prepare
```

Omit `--prepare` for a disposable test, which mirrors the factory's signed
launcher check. Portable apps populate an empty cache and replay in a fresh
process. Native apps must replay directly from their shipped archives. Use
`--test-rebuild` to allow a native app to build missing pipelines in the
temporary cache as well.

---

## Adding a New Game & Contributing

We want this framework to be easy to expand — adding support for a new game usually requires
**zero game-specific code**:

1. Copy [`games/_template/game.toml`](games/_template/game.toml) to `games/<game-id>/game.toml`
   and fill in `[app]` (`id`, `name`, `exe`, `win_dir`, optional `steam_app_id`) and `[runtime]`.
2. Audit your install (`tools/opsdb.sh win32-audit`, `scan`, `anticheat-audit`, `runtime-audit`).
3. Prewarm and boot with `./out/port-runner --manifest games/<game-id>/game.toml --game-dir /path/to/Game`.
4. Fix any real universal blockers you hit in `blood/packages/win32-*`, `blood/packages/x86-*`,
   `blood/packages/d3d12-*`, or `blood/packages/dxil-*` / `native-*` so every future game benefits too.
5. Open a PR! See [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) for architecture
   rules, catalog checks (`tools/opsdb.sh doctor --repo .`), and the PR checklist.

---

## Documentation

- **Project board:** [current work, known issues and proposed optimizations](https://mweinbach.craft.me/aspc-whats-next)
- **Full docs index:** [docs/README.md](docs/README.md)
- **Contributing & agent guide:** [CONTRIBUTING.md](CONTRIBUTING.md) · [AGENTS.md](AGENTS.md)
- **Blood workspace (`0.0.26`, sole runtime):** [blood/README.md](blood/README.md) · [blood/workspace.blood](blood/workspace.blood)
- **Direction & planning:** [End Goal](docs/END_GOAL.md) · [What's Needed](docs/WHATS_NEEDED.md) · [What's Next](docs/WHATS_NEXT.md) · [ToDos](docs/TODOS.md)
- **Current status & roadmap:** [docs/STATUS.md](docs/STATUS.md) · [docs/ROADMAP.md](docs/ROADMAP.md)
- **Graphics & shaders:** [docs/D3D12.md](docs/D3D12.md) · [docs/SHADERS.md](docs/SHADERS.md)
- **Windowing, input & audio:** [docs/WINDOWING.md](docs/WINDOWING.md) · [docs/AUDIO.md](docs/AUDIO.md)
- **Factory CLI, Ops DB & Diagnostics:** [docs/OPS_DB.md](docs/OPS_DB.md) · [docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md)
- **iOS host & packaging:** [ios/PortHost/README.md](ios/PortHost/README.md)
- **Tools & third-party deps:** [tools/README.md](tools/README.md) · [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md) · [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- **Archived Alan Wake 2 specs (`legacy-rust`):** [docs/FNDB.md](docs/FNDB.md) · [docs/FORMATS.md](docs/FORMATS.md)

## License

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE), at your option. Portions ported from or derived from
[Wine](https://www.winehq.org/) (Wine 11.23 and 12.0-rc2) and other `LGPL-2.1-or-later` references are
permitted and governed by the GNU Lesser General Public License v2.1 or later
([LICENSE-LGPL-2.1](LICENSE-LGPL-2.1)), yielding the combined workspace SPDX expression
`(MIT OR Apache-2.0) AND LGPL-2.1-or-later`. See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party attributions and scope details.
