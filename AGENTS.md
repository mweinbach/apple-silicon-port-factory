# AGENTS.md

This repo (**Apple Silicon Port Factory**) is an **experimental** native Apple Silicon
(`aarch64-apple-darwin` / `aarch64-apple-ios`) porting runtime and research toolkit for running
**legitimate Windows x86-64 games that you already legally own**. It loads user-supplied Windows
`.exe` and `.dll` files, translates x86-64 machine code into ARM64, handles Win32/CRT/COM calls in
**Blood `0.0.26`** (plus small package-local C/ObjC/ARM64-ASM shims), converts shaders to Metal,
and renders on Metal 4 with **no Wine, CrossOver, or D3DMetal at runtime**.

It started as an Alan Wake 2 port and grew into a general-purpose, single-repo runtime (zero git
submodules; `db/` catalogs are plain text). **Blood `0.0.26` is the sole active runtime.**
See the [generated workspace index](docs/ARCHITECTURE.md). The legacy Rust workspace (`crates/`,
`games/alan-wake-2/crates/`, Rust-only tooling, and the large Alan Wake 2 Git LFS analysis tables)
is archived on the deletion-protected `legacy-rust` branch and `archive/legacy-rust` tag.

Everything specific to a single game lives in declarative `games/<id>/game.toml` manifests
(including `games/overwatch/`, `games/alan-wake-2/`, `games/spider-man-2/`, and starter template
`games/_template/game.toml`). Nothing in this repo distributes game binaries or assets.

*(Note: `GEMINI.md` and `CLAUDE.md` are symlinks to `AGENTS.md`. Always edit `AGENTS.md` in place
and never unlink or replace those symlinks.)*

---

## How a Windows game runs here

When you run `port-runner` on a Windows `.exe`, five layers do the work:

1. **PE loading (`blood/packages/pe-image`, `port-mapper`, `port-builtin-pe`, `port-runner`, `port-runner-cli`)** —
   Maps the `.exe` and its non-builtin DLLs into memory, applies relocations, sets up static TLS,
   and synthesizes minimal fake PE headers/export tables for our builtin DLLs (some middleware walks
   PE export directories by hand instead of calling `GetProcAddress`). `port-runner` and
   `port-ios-host` stay `.Process`-free for iOS sandbox safety; `port-runner-cli` wraps
   `port-runner` on macOS for async `xcrun metal`/`metallib` compilation and `CreateProcess`.
2. **CPU execution (`blood/packages/x86-*`, `a64-encode`, `aot-format`, `port-guest-mem`, `port-signals`)** —
   Translates guest x86-64 code into ARM64/NEON blocks via the decoder, interpreter, block JIT,
   and persistent `.aot` cache on disk (`--prewarm-aot` compiles blocks ahead of time). Handles
   Win64 ↔ AAPCS64 calls, `VA_DISPATCH`, and MSVC FH4/SEH exceptions.
3. **Win32 & OS layer (`blood/packages/win32-*`, `232` packages incl. `19` Stage-3 `staticlib` domain shards `win32-shard-*`)** —
   Implements Windows and middleware DLL exports ([catalog totals](docs/STATUS.md#catalog-totals))
   directly on macOS/iOS primitives: Mach/POSIX threads and waits, AppKit/UIKit windows and HID/
   GameController input, CoreAudio for WASAPI, Apple `CryptoKit` (`blood/native/cryptokit/`) /
   `Security.framework` / `CommonCrypto` for crypto and TLS, a `~/Translator` virtual `C:\`
   filesystem (non-volatile `HKCU` keys persist to `<drive_c>/user.reg` atomically with no-follow
   checks, flushed on `RegFlushKey`/`NtFlushKey` and clean exit), plus Direct3D 12, Direct3D 11,
   Direct3D 10/9, OpenGL, and Vulkan entry points.
4. **Shaders (`blood/packages/dxil-*`, `dxbc-core`, `hlsl-dxbc`, `llvm-bitcode`, `native-{dxil,dxbc,sm13}`, `spirv-{decode,msl}`, `shader-*`, `pso-manifest`)** —
   Defaults to `PORT_SHADER_COMPILER=native` for macOS and iOS builds. `native-dxil`, `native-dxbc`,
   and `native-sm13` lower supported Direct3D shaders in-process; `spirv-decode` / `spirv-msl`
   handle SPIR-V. Libraries build with Xcode's `metal` and `metallib` tools. Keep unsupported inputs
   visible and preserve the producer in sealed caches (do **not** rename `KeyHasher` cache domain
   tags containing legacy crate names in `shader-types` or `pso-manifest`).
5. **GPU execution (`blood/packages/metal-core`, `port-metal4`, `d3d12-*`, `vulkan-*`, `opengl-metal`, `sm13-metal`, `cubin-metal`, `dlss45-metal`, `opendlss-nr-metal`)** —
   Drives Metal 4 directly: command queues/lists, residency sets, descriptor tables, mesh shaders,
   geometry shader emulation, inline ray query and DXR 1.0/1.1 `CreateStateObject` /
   `AddToStateObject` / `SetPipelineState1` / `DispatchRays` (wired via `d3d12-extras` →
   `d3d12-cmdlist` → `win32-d3d12-com`, gated behind `PORT_DXR=1` in `CheckFeatureSupport`;
   `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap arg/count buffers via
   `pf_rt_prepare_indirect` + `dispatch_threads_indirect`, keeping the CPU-expanded path for
   CPU-accessible buffers, bounded to `max_command_count <= 4096` and `va_ranges <= 65_536`, with
   non-DXIL-linked state objects returning `E_NOTIMPL` and pool overflow latching
   `RT_FAULT_INDIRECT_SBT_OVERFLOW`; both live D3D12 [`win32-d3d12-com` + `d3d12-extras`] and
   offline `d3d12-replay` honor `EXISTING_COLLECTION` non-empty `pExports` filter/rename; offline
   `d3d12-replay` DXR replays `trace-format` ops `115`/`116`, AS builds, direct/indirect
   `DispatchRays` including `DEFAULT`-heap arg/count buffers, and SBT local-root
   `.Descriptor`/`.DescriptorTable` relocation via `pf_replay_reloc_sbt`, keeping legacy
   header-only ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`
   honestly `.Unsupported`), GPU indirect command buffers, `MTL4FXSpatialScaler` /
   `MTL4FXTemporalScaler` MetalFX upscaling, PTX-to-MSL `cubin-metal` / `dlss45-metal`, and
   isolated `opendlss-nr-metal` (linked only by `d3d12-replay`, keeping `port-runner` and
   `port-ios-host` untouched).

Per-game overrides sit on top of this stack via declarative `games/<id>/game.toml` manifests
(see `games/overwatch/game.toml`, `games/alan-wake-2/game.toml`, `games/spider-man-2/game.toml`).
Alan Wake 2 runs on the universal `port-runner`; the legacy bespoke `aw2-game` decompilation and
`aw2-data` crates live on `legacy-rust`.

---

## Developer shortcuts

Search `./dev packages <query>` before changing package boundaries. Run `./dev test <package>`
for scoped tests, `./dev catalogs registry` for live export changes and `./dev verify` for
offline gates. See [package map](docs/ARCHITECTURE.md) and [catalog ownership](db/README.md).
The flat package names and 19 domain archives are build and ABI boundaries. CLI setup,
profiles and T3 actions use `scripts/blood_db.sh`. Keep `re/ghidra/` and ignored analysis
tables out of staging. Output retention is documented in [workflow](docs/WORKFLOW.md).

## Hard rules (and why they exist)

Read these before changing code. Every rule here comes from something that actually broke.

1. **Keep `blood/packages/` completely game-agnostic.**
   Never put game-specific virtual addresses, hardcoded game names, autoplay bots, or engine-specific
   asset parsers in `blood/packages/` (outside the catalog metadata in `factory-catalogs`).
   Configure per-game behavior through `port-manifest` (`game.toml`), runtime config/knobs, or
   universal registry/hook interfaces.

2. **Never use Metal or `objc2` in `blood/packages/win32-*`.**
   All Metal 4 calls belong inside `port-metal4` / `metal-core` (shared primitives), the API backend
   packages (`d3d12-*`, `vulkan-*`, `opengl-metal`, `sm13-metal`), and `shader-cache` /
   `pso-manifest` (PSO archives). Even D3D11 runs through `d3d12-*`'s backend types, and
   `vulkan-1.dll` defaults to `vulkan-*` (with optional `PORT_VULKAN_BACKEND=moltenvk` /
   `PORT_VULKAN_DYLIB`). Enforced by `scripts/audit_repo_hygiene.sh` `[8/10]`.

3. **Be honest about stubs, errors, and test results.**
   Never fake success, silently `memcpy` past an unimplemented API, fabricate telemetry, or inflate
   coverage numbers. If an API isn't implemented yet, report it honestly and return the documented
   Windows failure code. Never claim a fix works without running the relevant build or test and
   reporting what actually happened.

4. **Never write mutable data to executable pages.**
   ARM64 enforces W^X and kills the process; Rosetta treats writes to code pages as self-modifying
   code and stalls in `com.apple.rosetta.exceptionserver` (that once cost 40 seconds on every boot).
   Keep JIT/AOT code pages strictly separate from RW data, counters, and vtables.

5. **Assume all guest memory is unaligned.**
   x86-64 doesn't care if a `u64` sits at a 4-byte offset or a `u16` sits at an odd address. Always
   read and write guest memory through unaligned-safe helpers (`port-guest-mem` / `port-bytes`, or
   `memcpy` in C shims). Note: in Blood `0.0.26`, `@repr(C, nopad)` asserts zero padding and does
   **not** pack fields.

6. **Never stub out shipping decompressors or swap game shaders.**
   Let real compression DLLs (`oo2core_*`, `zstd`, `lz4` when shipped) run through the ARM64 JIT
   unless you have a real, tested native implementation. Never substitute game shaders, and keep
   engine-specific GPU barrier shortcuts (like `AW2_IB_BINDLESS_WAR`) **OFF by default**.

7. **Never use unaudited Blood crypto/TLS packages in production paths.**
   Per `blood/README.md`, never use `pkg/tls`, `std.crypto`, `std.hash` BLAKE3, or
   `pkg/{bls,jwt,kzg,merkle,secp256k1}` for Schannel, certificate validation, or production crypto.
   Use Apple `CommonCrypto`, `arc4random_buf`, `blood/native/cryptokit/`, `Security.framework`, and
   `Network.framework`.

8. **Never commit game files, `.app` bundles, or personal machine paths.**
   No `.exe`, `.dll`, `.rmdblob`, `.rmdtoc`, `.binrfx`, `.bnk`, `.wem`, `.bk2`, `*.app/`, Steam HTML
   dumps, or `/Users/<name>` paths anywhere in code or docs.

---

## Where code belongs

Use this lookup table before you create or edit a file:

| Problem or task | Where it goes |
|---|---|
| Missing or broken Win32/CRT/COM/middleware export (`UNIMPLEMENTED foo.dll!Bar`) | `blood/packages/win32-*/` (shared base `win32-rt-base`, `win32-abi-core`; sharded W2–W5 leaves feed `win32-shard-*` via `blood/data/win32_shards.json` and `tools/gen_win32_shards.py`) |
| Windowing, AppKit/UIKit, mouse/keyboard/raw input, XInput, DualSense HID | `blood/packages/win32-window/`, `win32-user32-*`, `win32-win32u-*`, `win32-input/`, `win32-dinput/`, `win32-setupapi*`, `win32-imm32-ext/`, `win32-msctf-ext/` |
| WASAPI / CoreAudio / XAudio2 / FMOD / DirectSound / Bink2 | `blood/packages/win32-audio/`, `win32-xaudio2/`, `win32-fmod-openal-ext/`, `win32-dsound/`, `win32-bink2/`, `win32-winmm*` |
| Shared Metal 4 device, residency set, lifecycle, `SharedEvent`, PSO cache | `blood/packages/port-metal4/`, `blood/packages/metal-core/` |
| Direct3D 12 COM shim vs Metal 4 implementation | COM vtables in `blood/packages/win32-d3d12-com/`, `win32-dxgi/`; Metal 4 + MetalFX in `blood/packages/d3d12-{types,resources,pipeline,cmdlist,extras}/`, `cubin-metal/`, `dlss45-metal/` *(isolated `opendlss-nr-metal/` is linked only by `d3d12-replay`, leaving `port-runner` / `port-ios-host` untouched)* |
| Direct3D 10/11 runtimes & shader compiler DLL | `blood/packages/win32-d3d10/`, `win32-d3d11/`, `win32-d3dcompiler/`, `win32-d3dx*` (backed by `d3d12-*` + `shader-hub`) |
| Direct3D 8/9 SM 1–3 & desktop OpenGL backends | `blood/packages/sm13-metal/`, `win32-d3d9/`, `opengl-metal/`, `win32-opengl32/` (backed by `metal-core` + `native-sm13`) |
| Vulkan runtime & `VK_KHR_win32_surface` bridge | Native Metal 4 runtime in `blood/packages/vulkan-{types,resources,pipeline,ext,shader-hub}/`; Win64 bridge in `blood/packages/win32-vulkan*`, `win32-winevulkan/`; MoltenVK scripts in `tools/moltenvk/` |
| Shader translation (DXIL, FXC SM 4/5, SM 1–3, SPIR-V) or PSO cache | `blood/packages/llvm-bitcode/`, `dxil-{parse,bind,opt,emit,ray,stages,wave}/`, `dxbc-core/`, `hlsl-dxbc/`, `native-{dxil,dxbc,sm13}/`, `spirv-{decode,msl}/`, `shader-{types,cache,hub,tools}/`, `pso-manifest/` |
| x86-64 decoder, ARM64/NEON block JIT, `.aot` cache, FH4/SEH unwinding | `blood/packages/x86-{cpu,decode-mini,decode-ext,ir,interp,x87-sse,avx,avx512,jit,jit-exec,jit-ext,exec,eh,aot-cache,audit,verify}/`, `a64-encode/`, `aot-format/`, `port-signals/` |
| PE32+ / .NET metadata parsing, mapping, builtin PE synthesis | `blood/packages/pe-image/`, `port-mapper/`, `port-builtin-pe/`, `port-dll-tables/` |
| Guest memory & Win64 ↔ AAPCS64 wave ABI | `blood/packages/port-guest-mem/`, `port-bytes/`, `port-wave-abi/`, `port-zlib/` |
| Universal Wwise 2022.1 `.bnk`/`.wem` parser, Vorbis decoder, DSP engine | `blood/packages/wwise-{format,vorbis,dsp,engine}/` |
| Manifests, API sets, forwarders, runtime knobs | `blood/packages/port-manifest/`, `blood/data/{versioned_forwards.tsv,win32_shards.json}` |
| Universal runner (`port-runner`), macOS CLI, diagnostics, iOS host library | `blood/packages/port-runner/`, `port-runner-cli/`, `port-loader-diag/`, `port-ios-host/` |
| Factory CLI, Ops/Win32 catalogs, doctor, PE scanner, `aot-prewarm`, bundlers | `blood/packages/port-factory/`, `factory-{catalogs,doctor,bundle,ios-sign,json,report,store}/` (`tools/opsdb.sh`) |
| Offline D3D12 trace inspector & Metal 4 replay | `blood/packages/d3d12-replay/`, `blood/packages/trace-format/`, `blood/packages/opendlss-nr-metal/` *(isolated; linked by `d3d12-replay` for `--nr-*`)* |
| Apple CryptoKit bridge & Swift UI / iOS hosts | `blood/native/cryptokit/`, `macos/ASPF/`, `ios/PortHost/` |
| Shader fixtures & Windows guest C/C++ corpus | `tests/fixtures/`, `tests/guest-corpus/` (driven by `tools/blood_guest_corpus.py`) |
| Adding a new game target | `games/<id>/game.toml` (declarative; see `games/_template/game.toml`) |

---

## Blood `0.0.26` build, run, and test commands

The Blood `0.0.26` workspace lives under `blood/` (see [the live package index](docs/ARCHITECTURE.md),
[`blood/README.md`](blood/README.md) and [`blood/workspace.blood`](blood/workspace.blood)).
Run `blood` commands **from `blood/`** (never inside `blood/packages/<name>`). Run `blood guide`
for syntax and laws, `blood guide std` for typed stdlib signatures, and `blood guide list` for all
topics.

**Critical `BLOOD_DB` isolation rules (`blood 0.0.26`):**
- Always pass a dedicated `--db <isolated>` (or `BLOOD_DB`) per checkout/worker and per build
  profile via `scripts/blood_db.sh path <profile> [--slot <name>]` (rather than shared literal paths
  like fixed stores under `/tmp` that collide across parallel agents/worktrees). **Never reuse a
  `BLOOD_DB` across worktrees** or run concurrent `blood` invocations against the same store (aborts
  with exit `2`).
- **Never run `blood test` in the same `BLOOD_DB` after `blood lint`**, and never mix `--release`
  with `--release --opt s --lto off` in one DB (can stall or trigger a retired-K2 refusal, observed
  in `0.0.25`). Sequential builds with the **identical** profile (such as `port-factory` and
  `d3d12-replay`, both `--release --opt s`) may share one profile DB (e.g. `opt-s`) to reuse
  compiled state.
- Set `BLOOD_CACHE_MAX_GB=32` (or higher on `>= 64 GiB` hosts with free disk): Blood's default
  `10 GiB` shared object cache (`~/.cache/blood`) thrashes during 19-shard `port-runner` builds.
- During iteration, prefer scoped `blood check packages/<name>` over workspace-wide
  `blood check --all-errors` (`57s`, `13.47 GiB` RSS); reserve `--all-errors` for the finish gate.
- Run strictly **one `packages/<name>` per `blood test` invocation** when executing tests
  (multi-package cohorts cause `memo.a` bloat). Workspace-wide `blood test --list` is plan-only in
  `0.0.26` and finishes cleanly in `~1.6s` (`4,401` tests; `1.64s` / `537 MiB` RSS measured on
  `9f83b6527`; no longer hangs).
- Reclaim retired worktree and stale stores with `scripts/blood_db.sh clean` (called automatically by
  `scripts/worktree.sh clean` on linked worktrees) or `scripts/blood_db.sh prune`. Never commit
  `.blood/` stores or `blood/packages/port-runner/prebuilt/` archives.

```sh
# Peak RSS figures below were measured on Blood 0.0.26 (9f83b6527).
# Keep per-checkout/profile stores isolated and avoid 10 GiB shared-cache thrashing:
export BLOOD_CACHE_MAX_GB=32

# Build & run the universal macOS runner (stages 19 Win32 domain shards + CryptoKit; 46.76 GiB peak RSS)
scripts/build_port_runner.sh --release --db "$(scripts/blood_db.sh path runner)" -o out/port-runner
./out/port-runner --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch --prewarm-aot
./out/port-runner --manifest games/overwatch/game.toml --game-dir /path/to/Overwatch
./out/port-runner --pe /path/to/any.exe --ops-report --no-run  # audit instructions + unresolved imports

# Build iOS ARM64 staticlibs (libport_ios_host_ios.a + libaspf_cryptokit.a; 46.80 GiB peak RSS)
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s

# Check, lint, and test from blood/ (separate isolated DBs!)
(cd blood && blood --db "$(../scripts/blood_db.sh path check)" check packages/<name>)  # fast inner loop
(cd blood && blood --db "$(../scripts/blood_db.sh path check)" check --all-errors)     # 13.47 GiB RSS, finish gate
(cd blood && blood --db "$(../scripts/blood_db.sh path lint)" lint packages/<name>/file.blood)
(cd blood && blood --db "$(../scripts/blood_db.sh path test)" test packages/port-manifest)  # one package per call
(cd blood && blood --db "$(../scripts/blood_db.sh path test)" test packages/port-factory)
# For packages/port-runner tests, stage shards first and filter to one test with -k (~20–49 GiB RSS on 0.0.25):
(cd blood && blood --db "$(../scripts/blood_db.sh path rtest)" test packages/port-runner --release --timeout 300 -k 'tier1')

# Factory CLI & offline D3D12 replay share the same `--release --opt s` profile (3.93 / 3.22 GiB RSS)
OPT_S_DB="$(scripts/blood_db.sh path opt-s)"
(cd blood && blood --db "$OPT_S_DB" build port_factory.main --release --opt s -o ../out/port-factory)
(cd blood && blood --db "$OPT_S_DB" build d3d12_replay.main --release --opt s -o ../out/d3d12-replay)
# tools/opsdb.sh checks $PORT_FACTORY and ./out/port-factory before building in $TMPDIR
tools/opsdb.sh stats
tools/opsdb.sh doctor --repo .
tools/opsdb.sh win32-audit /path/to/game/
tools/opsdb.sh runtime-audit /path/to/game/        # static MXCSR/x87/AVX-narrow/sync/RWX hazard scan
tools/opsdb.sh verify-x86 /path/to/game/ --oracle  # offline 4-tier diff verify + Rosetta 2 oracle
tools/opsdb.sh aot-prewarm /path/to/game.exe
tools/opsdb.sh scan /path/to/game/

# Generators, hygiene, and macOS SwiftUI host tests
for g in tools/gen_*.py; do python3 "$g" --check; done
bash scripts/audit_repo_hygiene.sh
swift test --package-path macos/ASPF

# Alan Wake 2 (universal runner; bespoke aw2-game/aw2-data archived on legacy-rust)
./out/port-runner --manifest games/alan-wake-2/game.toml --game-dir "$AW2_GAME_DIR"
```

Key host paths and env vars:
- **Shader tooling** uses `metal` and `metallib`. Neither Apple MSC nor DXILConv is required.
  `PORT_SHADER_COMPILER=msc` and `prefer-native` explicitly opt into reference tooling on macOS.
  On macOS, `port-runner-cli` drives an async `xcrun metal`/`metallib` pool (the legacy
  `dxil-metald` daemon was retired to `legacy-rust`).
- **Virtual Windows root (`C:\`)**: `~/Translator` (`TRANSLATOR_HOME` or `AW2_DRIVE_C`).
- **AOT block cache**: `~/Library/Caches/port-factory/aot` (`PORT_AOT_DIR`, fallback `AW2_DLL_AOT_DIR`).
- **Primary env prefix**: use `PORT_*` for new knobs (`PORT_METALFX=0`, `PORT_D3D11=0`, `PORT_AOT_DIR`, `PORT_HEADLESS=1`, `PORT_MANIFEST`, `PORT_GAME_DIR`). Legacy `AW2_*` aliases (including `AW2_GAME_DIR`) still work where kept for compatibility.

---

## Repo gotchas (save yourself an hour)

- **Isolate `BLOOD_DB` and keep `blood test` sequential.**
  Never reuse a `BLOOD_DB` across worktrees, never run `blood test` in the same DB after
  `blood lint`, never mix `--release` and `--release --opt s --lto off` in one DB, and pass only
  one `packages/<name>` per `blood test` call.
- **Do not run `blood` inside `blood/packages/<name>`.**
  When `BLOOD_DB` is unset, `blood 0.0.26` writes `.blood/` into CWD instead of `blood/.blood/`.
- **Do not edit `blood/packages/port-runner/prebuilt/` or rename cache hash domain tags.**
  The 19 shard archives under `prebuilt/` are gitignored build outputs from
  `scripts/build_port_runner.sh`. Keep `"dxil-metal/compile/v1"`,
  `"dxil-metal/pso-manifest-digest/v1"`, and `"port-factory/vulkan-program/v1"` unchanged in
  `shader-types` and `pso-manifest` so on-disk `.metallib`/PSO caches stay valid.
- **Catalog sync after the Rust cutover.**
  `db/win32_apis.tsv` contains export keys, binding providers and behavior limits. Review the
  [catalog rules](db/README.md). Run `./dev catalogs registry` for the live universal registry.
  `db/isa_coverage.tsv` exhaustive `iced_x86`
  regeneration is frozen from `legacy-rust`. Keep `tools/opsdb.sh doctor --repo .` and
  `for g in tools/gen_*.py; do python3 "$g" --check; done` green.
- **Zsh `$path` trap.**
  The shell is zsh, where lowercase `path` is tied to `$PATH`. Never write `path=...` in shell
  commands.
- **Never `process launch` Rosetta binaries under `lldb`.**
  Launching an x86-64 binary directly under lldb can wedge Apple's `oahd` daemon machine-wide. Use
  `tools/lldb.sh`, which attaches by PID after the image is mapped.
- **Read the actual code before trusting old comments or memos.**
  `docs/design/` contains historical design notes referencing pre-cutover `crates/` paths archived
  on `legacy-rust`. Treat current `blood/packages/` sources and tests as the source of truth.

---

## Standard workflows & repo skills

Detailed step-by-step runbooks live in `.agents/skills/`:

| Skill | When to use it |
|---|---|
| `bring-up-game` | Auditing a new Windows game, writing `games/<id>/game.toml`, prewarming `.aot`, and triaging boot blockers |
| `implement-win32-api` | Implementing or fixing Win32, CRT, COM, or middleware exports in `blood/packages/win32-*/` |
| `implement-x86-op` | Adding, promoting, or fixing x86-64 → ARM64/NEON instructions in `blood/packages/x86-*` and `factory-catalogs` |
| `debug-runtime-and-nan` | Hunting CPU/NaN/MXCSR/AOT/crash bugs with `runtime-audit`, `verify-x86`, `live-probe`, `bisect-runtime`, `nan-trace`, Rosetta `oracle`, and `tools/lldb.sh` |
| `graphics-metal4` | Working on D3D12, D3D11, Vulkan (`vulkan-*` default, optional MoltenVK), Metal 4, MetalFX, `cubin-metal`, or `d3d12-replay` |
| `shader-pipeline` | Working on `blood/packages/dxil-*`, `native-{dxil,dxbc,sm13}`, `spirv-{decode,msl}`, `shader-{hub,cache,tools}`, and `pso-manifest` |
| `package-macos-and-ios` | Building & verifying portable macOS `.app` bundles, iOS `.app`/`.ipa` (static `.aot.o`), Steam ports, `optimize-assets`, and `ios/PortHost` |
| `audio-and-windowing` | Working on AppKit/UIKit windowing & deadlock rules, raw input, gamepads/DualSense HID, WASAPI→CoreAudio, and `wwise-*` |
| `profile-and-verify` | Profiling boot/CPU/hitches/GPU passes and running pre-PR boundary, `tools/opsdb.sh doctor`, and Blood test gates |
| `audit-repo-hygiene` | Auditing copyright/privacy hygiene, package boundaries, `db/*.tsv` plain-text storage, handle tags, LGPL headers, and zero-submodule cleanliness before PRs or pushes |

### Bringing up a new Windows game

See `.agents/skills/bring-up-game/SKILL.md`. In short:
1. Audit the install first:
   ```sh
   tools/opsdb.sh scan /path/to/game/
   tools/opsdb.sh win32-audit /path/to/game/
   tools/opsdb.sh anticheat-audit /path/to/game/Game.exe
   tools/opsdb.sh app-audit /path/to/game/Game.exe
   tools/opsdb.sh runtime-audit /path/to/game/
   ```
2. Create `games/<id>/game.toml` (copy `games/_template/game.toml` as a template). Set `name`,
   `exe`, `win_dir`, optional `steam_app_id`, and runtime flags.
3. Prewarm the ARM64 `.aot` cache and boot with `port-runner`:
   ```sh
   ./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/game --prewarm-aot
   ./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/game
   ```
4. Fix the real blockers you hit, one at a time. Missing Win32 APIs go in `blood/packages/win32-*/`
   with a unit test (and shard regen if needed). Missing x86 instructions go in
   `blood/packages/x86-*`. Do not hardcode game workarounds in universal packages.

### Adding or fixing a Win32 API

See `.agents/skills/implement-win32-api/SKILL.md` for the step-by-step checklist. In short:
reproduce the missing/failing call, verify the exact Windows ABI and types, implement real macOS/iOS
behavior (or an honest failure), include a `LGPL-2.1-or-later` SPDX + upstream attribution header if
ported from Wine, add a unit test, and verify with `blood --db <isolated> test packages/<name>`
(and `tools/gen_*.py --check` if changing DLL tables, ordinals, forwards, or shards).

---

## Definition of done

Before you finish a change or commit:

1. **Right package, clean boundary** — Universal code stays in `blood/packages/`; `win32-*` has
   zero Metal/`port-metal4`/`objc2` imports; `port-runner` and `port-ios-host` stay `.Process`-free;
   `win32-*` handle top bytes remain unique; `LGPL-2.1-or-later` attribution headers stay valid.
2. **Real verification** — Run the narrowest `blood test packages/<name>` covering your change
   (sequential, isolated `BLOOD_DB`), plus `blood lint` (in a separate `BLOOD_DB`),
   `blood check --all-errors`, `scripts/audit_repo_hygiene.sh`, `tools/opsdb.sh doctor --repo .`,
   and `scripts/build_port_runner.sh` for cross-cutting edits.
   Hosted GitHub `xcode-27` CI (arm64, `7 GiB` RAM assumption; selects Xcode `27.3+` for the Metal
   4.1 SDK) runs `swift test` and `port-factory` (`3.93 GiB` RSS), paired with `ubuntu-latest`
   hygiene and Python/offline generator checks (`gen_blood_ordinals.py` runs when
   `third_party/wine-12` is present); full `blood check` (`13.47 GiB`), `port-runner`
   (`46.76 GiB`), and iOS staticlibs (`46.80 GiB`; RSS measured on Blood `0.0.26`) run on high-RAM
   self-hosted Apple Silicon runners (`>= 64 GiB`) or locally.
3. **Zero warnings in code you touched** — Fix unused helpers, dead code, and compiler/lint warnings
   before committing.
4. **Small, clear commits** — Format: `<area>: <imperative summary>` (`factory`, `x86`, `win32`,
   `loader`, `d3d12`, `d3d11`, `vulkan`, `shaders`, `audio`, `pe`, `games`, `tools`, `docs`,
   `build`). Keep `main` green on every commit.

---

## Agent & swarm model routing

Avoid inheriting the heaviest (`xhigh`) reasoning tier for every background monitor, read-only
scout, or mechanical edit. See [`.agents/model-routing.md`](.agents/model-routing.md) for the
tiered model-selection guide (`flash_lite`/`flash` for `@monitor`, scouts, and docs; `medium`/`high`
for scoped implementation and review; `xhigh` reserved for multi-package architecture and deep
CPU/NaN/Metal debugging), plus the harness-level setting required for built-in `@monitor` defaults.

---

## Doc map

Check `docs/WHATS_NEXT.md` and `docs/TODOS.md` when looking for active priorities or picking up the
next task, and update `docs/TODOS.md` / `docs/STATUS.md` when you finish a tracked item.

| Doc | What it covers |
|---|---|
| `README.md` | High-level project overview and quick start |
| [`docs/README.md`](docs/README.md) | Full index of top-level guides in `docs/` grouped by subsystem |
| [`blood/README.md`](blood/README.md) | Blood `0.0.26` workspace layout, `BLOOD_DB` store workflow, FFI, and manifest rules |
| `docs/END_GOAL.md` | What "done" looks like, finish-line criteria, and explicit non-goals |
| `docs/WHATS_NEEDED.md` | Host machine prerequisites plus remaining engineering gaps |
| `docs/WHATS_NEXT.md` | Ordered immediate execution plan from right now forward |
| `docs/TODOS.md` | Live checkboxed engineering backlog grouped by subsystem and priority |
| `docs/STATUS.md` | Honest current state of every subsystem |
| `docs/ROADMAP.md` | Completed milestones and active medium-term tracks |
| `docs/D3D12.md` | Graphics stack: Metal 4 D3D12 + MetalFX, D3D11-on-Metal 4, Vulkan (`vulkan-*` default, optional MoltenVK), trace/replay |
| `docs/SHADERS.md` | Native shader compiler pipeline (DXIL, FXC SM 4/5, SM 1–3, SPIR-V), `shader-hub`, PSO cache |
| `docs/WINDOWING.md` | AppKit/UIKit threading/deadlock rules, Retina/DPI, raw input, XInput, DualSense HID |
| `docs/AUDIO.md` | WASAPI→CoreAudio shim, device hotplug, RT scheduling, `wwise-*` |
| `docs/OPS_DB.md` | `port-factory` CLI: Ops DB, Win32 DB, PE scanner, `.aot` prewarm, Steam packager, `~/Translator` VFS |
| `docs/DIAGNOSTICS.md` | Port Factory Diagnostic & Verification Toolkit: `runtime-audit`, `verify-x86`, `oracle`, `bisect-runtime`, `live-probe`, `nan-trace` |
| `docs/ANTICHEAT.md` | Anti-cheat guardrails, local EOS/EAC inventory, external blockers, and generic native-module host primitive |
| `docs/THIRD_PARTY.md` | External tools, optional `third_party/` references (`./scripts/third_party.sh`), and proprietary middleware status |
| `tools/README.md` | Factory scripts, profiling, guest corpus harness, and LLDB attach workflow |
| `docs/FNDB.md` · `docs/FORMATS.md` | Archived (`legacy-rust`) Alan Wake 2 `fndb` classifier and Northlight `.rmdtoc`/`.binrfx` specs |
| [`docs/design/README.md`](docs/design/README.md) | Index of historical design memos, audits, and experiment notes in `docs/design/` (`legacy-rust` paths) |
