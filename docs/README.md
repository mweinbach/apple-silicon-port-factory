# Documentation Index (`docs/`)

The [package index](ARCHITECTURE.md) describes the active Blood workspace.
The legacy Rust workspace is on the deletion-protected `legacy-rust` branch
(`archive/legacy-rust` tag). Documents marked *(archived)* carry an archive banner pointing to
`legacy-rust`. For historical design memos and experiment notes, see
[`docs/design/README.md`](design/README.md).

## Daily reference

- [Local development](WORKFLOW.md) covers commands, compiler stores and generated output.
- [Architecture](ARCHITECTURE.md) maps subsystems to packages, tests and consumers.
- [Catalogs](../db/README.md) covers providers, ownership and live export validation.
- [Project history](history/README.md) retains detailed verification records.

## Status, Planning & Releases

| Document | Covers |
|---|---|
| [END_GOAL.md](END_GOAL.md) | Finish-line criteria and explicit non-goals. |
| [ROADMAP.md](ROADMAP.md) | Completed milestones and active medium-term tracks. |
| [STATUS.md](STATUS.md) | Current subsystem status, `opsdb:catalog` totals, and local baseline health. |
| [WHATS_NEEDED.md](WHATS_NEEDED.md) | Host prerequisites and remaining codebase gaps. |
| [WHATS_NEXT.md](WHATS_NEXT.md) | Ordered immediate execution plan and standalone ASPF release gates. |
| [TODOS.md](TODOS.md) | Live checkboxed engineering backlog grouped by area and priority. |
| [RELEASE.md](RELEASE.md) | Standalone ASPF release gates and packaging requirements on Apple Silicon. |

## CPU Translation, AOT & Interpreter

| Document | Covers |
|---|---|
| [OPTIMIZING_AOT.md](OPTIMIZING_AOT.md) | Optimizing x86-64 → ARM64 translator and signed app AOT builds. |
| [INTERPRETER_LOOPS.md](INTERPRETER_LOOPS.md) | JIT-less x86-64 interpreter loop optimization and dispatch benchmarks. |
| [SIGNED_AOT_ROSETTA.md](SIGNED_AOT_ROSETTA.md) | *(Archived)* Pre-cutover signed AOT vs. Rosetta 2 measurements across 100 x86-64 loops (`legacy-rust`). |
| [SIGNED_AOT_FOLLOWUP.md](SIGNED_AOT_FOLLOWUP.md) | *(Archived)* Follow-up measurements for `REP MOVSQ`, `VADDPS`, and `XCHG` (`legacy-rust`). |
| [SIGNED_AOT_RESULTS.md](SIGNED_AOT_RESULTS.md) | *(Archived)* Earlier baseline comparison of signed AOT across 100 x86-64 loops (`legacy-rust`). |

## Graphics APIs & Vulkan

| Document | Covers |
|---|---|
| [D3D12.md](D3D12.md) | Metal 4 graphics stack: D3D12 + MetalFX, D3D11, Vulkan, and trace/replay. |
| [D3D10.md](D3D10.md) | Direct3D 10 and 10.1 programmable draw path and guest tests. |
| [SM13.md](SM13.md) | Direct3D 8 and 9 programmable shaders (`native_sm13` and `sm13-metal`). |
| [SM13_ARTIFACTS.md](SM13_ARTIFACTS.md) | Offline recording, building, and sealed playback of D3D8/9 SM 1–3 shaders. |
| [OPENGL_PROGRAMMABLE.md](OPENGL_PROGRAMMABLE.md) | Opt-in programmable OpenGL via WGL (`PORT_GL_PROGRAMMABLE=1`, `opengl-metal`). |
| [VULKAN_SHADERS.md](VULKAN_SHADERS.md) | Live Windows Vulkan backend (`vulkan-*` default, optional MoltenVK) and shader processing. |
| [VULKAN_PROGRAMS.md](VULKAN_PROGRAMS.md) | *(Archived)* Retired Rust-only `vulkan-program` offline tool (`legacy-rust`). |
| [VULKAN_STORE.md](VULKAN_STORE.md) | *(Archived)* Retired Rust-only `vulkan-store` portable pipeline groups (`legacy-rust`). |
| [VULKAN_PACKAGING.md](VULKAN_PACKAGING.md) | Packaging direct Vulkan captures and driver bundles for macOS. |

## Shader Pipeline, Packaging & Performance

| Document | Covers |
|---|---|
| [SHADERS.md](SHADERS.md) | Native Blood shader compiler pipeline (`dxil-*`, `native-*`, `shader-*`) and Metal 4 PSO cache. |
| [SHADER_KIT.md](SHADER_KIT.md) | *(Archived)* Retired Rust-only shader-kit bundle & 9 offline tools (`legacy-rust`). |
| [SHADER_READINESS.md](SHADER_READINESS.md) | Shader compiler policy, readiness criteria, and `native` vs. `msc` opt-ins. |
| [OFFLINE_SHADERS.md](OFFLINE_SHADERS.md) | Offline `shader-inspect` and `shader-convert` workflow and fixtures. |
| [PORTABLE_SHADER_COMPILERS.md](PORTABLE_SHADER_COMPILERS.md) | Packaging captured shaders for cache-only macOS and iOS playback. |
| [FRAME_RECIPE_REPORT.md](FRAME_RECIPE_REPORT.md) | Selecting compute dispatches for replay with `frame-report`. |
| [FRAGMENT_PERFORMANCE.md](FRAGMENT_PERFORMANCE.md) | *(Archived)* Pre-cutover fragment branch-cost investigation (`tools/shader-promotion/`, `legacy-rust`). |
| [CHECKED_GRADIENTS.md](CHECKED_GRADIENTS.md) | *(Archived)* Pre-cutover checked gradient fragment filter probes (`tools/shader-promotion/`, `legacy-rust`). |
| [COMPUTE_FILTERS.md](COMPUTE_FILTERS.md) | *(Archived)* Pre-cutover lighting compute shader filter probes (`tools/shader-promotion/`, `legacy-rust`). |

## Win32, Windowing, Audio & Anti-Cheat

| Document | Covers |
|---|---|
| [WINE_BINDINGS.md](WINE_BINDINGS.md) | Wine 12.0-rc2 export coverage, bindings, and verification history. |
| [stub-backlog.md](stub-backlog.md) | Generated stub-backlog tracker indexing [`docs/stub-backlog.d/`](stub-backlog.d/). |
| [WINDOWING.md](WINDOWING.md) | AppKit threading/deadlock rules, DPI scaling, raw input, and gamepads/HID. |
| [AUDIO.md](AUDIO.md) | CoreAudio-backed WASAPI shim and standalone `wwise-*` 2022.1 runtime. |
| [ANTICHEAT.md](ANTICHEAT.md) | Anti-cheat guardrails, EOS/EAC inventory, external blockers, and host hooks. |

## Factory CLI, Storefronts, Packaging & CI

| Document | Covers |
|---|---|
| [OPS_DB.md](OPS_DB.md) | `port-factory` CLI (`tools/opsdb.sh`), Ops/Win32 DBs, bundler, and `~/Translator` VFS. |
| [DIAGNOSTICS.md](DIAGNOSTICS.md) | Diagnostic toolkit: `runtime-audit`, `verify-x86`, `oracle`, `bisect-runtime`, `live-probe`, `nan-trace`. |
| [STOREFRONTS.md](STOREFRONTS.md) | Native `port-factory` storefront CLI integration and runtime compatibility reporting. |
| [ACQUISITION.md](ACQUISITION.md) | Legacy Python `tools/port-acquire` workflow (deprecated; prefer [STOREFRONTS.md](STOREFRONTS.md)). |
| [STEAM_ACQUIRE.md](STEAM_ACQUIRE.md) | Legacy Python Steam acquisition guide (deprecated; prefer [STOREFRONTS.md](STOREFRONTS.md)). |
| [MACOS_PERMISSIONS.md](MACOS_PERMISSIONS.md) | macOS permissions, security-scoped bookmarks, and `.app` code-signing model. |
| [GPU_CI.md](GPU_CI.md) | Self-hosted Apple Silicon GPU, audio, and end-to-end CI runners. |

## References & Archived Alan Wake 2 Specs

| Document | Covers |
|---|---|
| [THIRD_PARTY.md](THIRD_PARTY.md) | External tools, optional `third_party/` references, and middleware status. |
| [FNDB.md](FNDB.md) | *(Archived)* Alan Wake 2 function ownership classifier (`legacy-rust`). |
| [FORMATS.md](FORMATS.md) | *(Archived)* Alan Wake 2 Northlight Engine `.rmdtoc` and `.binrfx` format notes (`legacy-rust`). |

## Related Guides Outside `docs/`

- [README.md](../README.md) · [AGENTS.md](../AGENTS.md) · [CONTRIBUTING.md](../CONTRIBUTING.md)
- [blood/README.md](../blood/README.md) — Blood `0.0.26` workspace layout, `BLOOD_DB` rules, and conventions
- [tools/README.md](../tools/README.md) — universal factory, generators, guest corpus, and profiling scripts
- [ios/PortHost/README.md](../ios/PortHost/README.md) — iOS/iPadOS reference host and static `.aot.o` packaging
