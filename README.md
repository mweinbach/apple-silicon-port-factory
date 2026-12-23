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
>   reported honestly (`cargo opsdb -- anticheat-audit`); bypasses are explicitly out of scope.
> - **No affiliation.** This project is independent and is not affiliated with, endorsed by, or
>   supported by Apple, Microsoft, Remedy Entertainment, Blizzard Entertainment, Valve, NVIDIA, AMD,
>   Audiokinetic, or RAD Game Tools. All trademarks belong to their respective owners.

---

## Architecture

This is a single, self-contained monorepo (zero git submodules; `db/` catalogs are plain text and
only the large Alan Wake 2 analysis tables are stored via Git LFS). Universal runtime code lives in `crates/`; an incremental experimental Blood `0.0.20` workspace
lives alongside it in [`blood/`](blood/README.md) ([`blood/workspace.blood`](blood/workspace.blood));
per-game manifests and
opt-in game targets live in `games/<id>/` (currently including **Overwatch** and **Alan Wake 2**,
plus a starter template at [`games/_template/game.toml`](games/_template/game.toml)).

- **Universal ARM64 execution (`crates/x86-runtime`, `crates/port-loader`, `crates/pe-image`)** —
  Loads Windows PE32+ executables and DLLs, translates x86-64 to ARM64/NEON through an `iced-x86`
  interpreter, block JIT, relocatable `.aot` disk cache (`--prewarm-aot`), and MSVC FH4/SEH unwinding.
  [macOS and iOS app builds](docs/OPTIMIZING_AOT.md#signed-apps) precompile the guest on a Mac
  and link ARM64 code into the signed executable by default. The standalone `port-runner`
  builds independently of game-specific crates.
  [Current instruction and export counts](docs/STATUS.md#catalog-totals)
- **Native Win32 & OS layer (`crates/win32-rt`)** — Native Rust Windows and middleware DLL exports
  built directly on macOS/iOS primitives: Mach/POSIX threads & sync, `~/Translator` virtual `C:\`
  filesystem, AppKit/UIKit surfaces, raw input, `GameController` XInput + CoreHaptics rumble,
  `IOHIDManager` DualSense/SetupDi, Winsock2, `rustls`-backed Schannel TLS 1.2/1.3, and WASAPI on
  CoreAudio.
- **Multi-API Metal 4 graphics (`crates/d3d12-metal`, `crates/dxil-metal`, `crates/win32-rt`)** —
  - **Direct3D 12**: Metal 4 backend with DXR 1.1 ray tracing, mesh shaders, geometry shader
    emulation, GPU indirect command buffers, and native `MTL4FXSpatialScaler` /
    `MTL4FXTemporalScaler` MetalFX upscaling.
  - **[Direct3D 10 and 10.1](docs/D3D10.md)** route supported programmable draws through the
    same renderer while preserving guest interfaces and state.
  - **Direct3D 11.0 / 11.1** supports immediate and deferred contexts and feeds original
    SM 4/5 bytecode to the shared compiler.
  - **[Vulkan](docs/VULKAN_SHADERS.md)** uses MoltenVK for commands and surfaces. The optional
    native path captures compatible guest pipelines, compiles their SPIR-V offline and
    [packages](docs/VULKAN_PACKAGING.md) them with a matching driver for playback.
  - **[Shader kit](docs/SHADER_KIT.md)** translates supported original Direct3D programs to Metal,
    processes Vulkan shaders and links opt-in WGL programs. Inspect inputs, replay captured
    compute work and package checked libraries for another machine. The built-in converter is the default
    for Direct3D on macOS and for iOS builds. Each destination prepares its own Metal pipeline archives.
    Build the host tools together with `scripts/build_shader_kit.sh out/shader-kit`.
    The [coverage report](docs/design/SHADER_KIT_COVERAGE.md) separates the 7,750 linked
    Direct3D recipes, Vulkan sample results, device tests and remaining differences.
- **Audio (`crates/win32-rt/src/audio`, `crates/wwise-audio`)** — CoreAudio-backed WASAPI shim
  with device hotplug and real-time Mach scheduling for any game, plus an optional standalone Rust
  Wwise 2022.1 (v145) `.bnk`/`.wem` runtime.
- **iOS / iPadOS host (`ios/PortHost`)** — UIKit + `CAMetalLayer` reference host with touch
  gamepad overlay, hardware/software keyboard bridge, Taptic Engine rumble passthrough, and
  zero-`MAP_JIT` static `.aot.o` execution.
- **Factory CLI & Diagnostic Toolkit (`crates/port-factory`)** — PE scanner, x86-64 → ARM64 ops
  catalog, Win32 import auditor, anti-cheat / .NET / shader / runtime-hazard auditors, offline
  `.aot` prewarming, scaffolding tools (`scaffold-op`, `scaffold-dll`), macOS `.app` and iOS
  `.app`/`.ipa` bundlers, and 4-tier x86 differential verification.
  Run `cargo opsdb -- readiness /path/to/game` to rank static CPU and import blockers before booting.
  [Readiness report](docs/OPS_DB.md#readiness-for-one-game)
- **Per-game targets (`games/`)** — Declarative `game.toml` manifests
  ([`games/_template/game.toml`](games/_template/game.toml),
  [`games/overwatch/game.toml`](games/overwatch/game.toml),
  [`games/alan-wake-2/game.toml`](games/alan-wake-2/game.toml)), plus Alan Wake 2's opt-in
  bespoke decompilation/lifting target under `games/alan-wake-2/`.

---

## Prerequisites & Quick Start

1. **Clone the repository.** Git LFS is optional: the universal runner, the test suite and
   `cargo opsdb -- doctor` work from a plain clone. Only the large Alan Wake 2 analysis tables
   (`db/progress.tsv`, `db/throws.tsv`, `db/dll_progress.tsv`, `db/ret_liveness*.tsv`) live in
   Git LFS.
   ```sh
   git clone https://github.com/mweinbach/apple-silicon-port-factory.git
   cd apple-silicon-port-factory

   # Only for Alan Wake 2 decompilation work:
   brew install git-lfs && git lfs install && git lfs pull
   ```
2. **Install the Metal Toolchain in Xcode Components** and check the build host.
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
3. **Build the universal ARM64 runner (~17 MB, ~15s):**
   ```sh
   cargo runner-build
   ```
4. **Audit, prewarm, and launch a Windows game you already own:**
   ```sh
   # Audit Win32 imports, x86-64 instruction coverage, and anti-cheat compatibility
   cargo opsdb -- win32-audit /path/to/YourGame
   cargo opsdb -- scan /path/to/YourGame
   cargo opsdb -- anticheat-audit /path/to/YourGame/Game.exe

   # Prewarm ARM64 .aot block cache and run with a game.toml manifest
   cargo runner -- --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch --prewarm-aot
   cargo runner -- --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch

   # Or run directly against any Windows x86-64 .exe / .dll without a manifest
   cargo runner -- --pe /path/to/app.exe --ops-report --no-run
   cargo runner -- --pe /path/to/library.dll --call-export ExportName
   ```
5. **Run the universal factory test suite:**
   ```sh
   cargo factory-test -- --test-threads=1
   cargo opsdb -- doctor
   ```
6. **Alan Wake 2 opt-in target (`games/alan-wake-2/`):**
   ```sh
   export AW2_GAME_DIR=/path/to/your/AlanWake2
   cargo loader -- --game-dir "$AW2_GAME_DIR"
   cargo data status
   ./tools/fndb.sh report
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
cargo opsdb -- steam-convert "/path/to/Development.app" \
  --out "out/precompiled/Game.app" --max-fns 0 \
  --precompiled-shaders
cargo opsdb -- bundle-verify "out/precompiled/Game.app" --full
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
**zero game-specific Rust code**:

1. Copy [`games/_template/game.toml`](games/_template/game.toml) to `games/<game-id>/game.toml`
   and fill in `[app]` (`id`, `name`, `exe`, `win_dir`, optional `steam_app_id`) and `[runtime]`.
2. Audit your install (`cargo opsdb -- win32-audit`, `scan`, `anticheat-audit`, `runtime-audit`).
3. Prewarm and boot with `cargo runner -- --manifest games/<game-id>/game.toml --game-dir /path/to/Game`.
4. Fix any real universal blockers you hit in `crates/win32-rt`, `crates/x86-runtime`,
   `crates/d3d12-metal`, or `crates/dxil-metal` so every future game benefits too.
5. Open a PR! See [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) for architecture
   rules, Win32 API sync steps (`cargo opsdb -- win32-sync`), and the PR checklist.

---

## Documentation

- **Project board:** [current work, known issues and proposed optimizations](https://mweinbach.craft.me/aspc-whats-next)
- **Full docs index:** [docs/README.md](docs/README.md)
- **Contributing & agent guide:** [CONTRIBUTING.md](CONTRIBUTING.md) · [AGENTS.md](AGENTS.md)
- **Blood workspace (`0.0.20`):** [blood/README.md](blood/README.md) · [blood/workspace.blood](blood/workspace.blood)
- **Direction & planning:** [End Goal](docs/END_GOAL.md) · [What's Needed](docs/WHATS_NEEDED.md) · [What's Next](docs/WHATS_NEXT.md) · [ToDos](docs/TODOS.md)
- **Current status & roadmap:** [docs/STATUS.md](docs/STATUS.md) · [docs/ROADMAP.md](docs/ROADMAP.md)
- **Graphics & shaders:** [docs/D3D12.md](docs/D3D12.md) · [docs/SHADERS.md](docs/SHADERS.md)
- **Windowing, input & audio:** [docs/WINDOWING.md](docs/WINDOWING.md) · [docs/AUDIO.md](docs/AUDIO.md)
- **Factory CLI, Ops DB & Diagnostics:** [docs/OPS_DB.md](docs/OPS_DB.md) · [docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md) · [crates/port-loader/README.md](crates/port-loader/README.md)
- **iOS host & packaging:** [ios/PortHost/README.md](ios/PortHost/README.md)
- **Tools & third-party deps:** [tools/README.md](tools/README.md) · [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md) · [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- **Alan Wake 2 specs:** [docs/FNDB.md](docs/FNDB.md) · [docs/FORMATS.md](docs/FORMATS.md)

## License

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE), at your option. Portions ported from or derived from
[Wine](https://www.winehq.org/) (Wine 11.23 and 12.0-rc2) and other `LGPL-2.1-or-later` references are
permitted and governed by the GNU Lesser General Public License v2.1 or later
([LICENSE-LGPL-2.1](LICENSE-LGPL-2.1)), yielding the combined workspace SPDX expression
`(MIT OR Apache-2.0) AND LGPL-2.1-or-later`. See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party attributions and scope details.
