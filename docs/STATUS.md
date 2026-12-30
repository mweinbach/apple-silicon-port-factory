# Project Status

This is an honest snapshot of what works today, what is tested on real Apple Silicon hardware, and
what still has gaps.

> The [active runtime](ARCHITECTURE.md) uses **Blood `0.0.26`**.
> Historical tooling, game-specific decompilation and the old analysis data
> remain available in [the archive](history/README.md).
>
> **CI runner memory (Blood `0.0.26`):** Standard GitHub-hosted `xcode-27` (arm64, `7 GiB` RAM
> assumption, no physical GPU; selects Xcode `27.3+` for Metal 4.1 SDK) runs hygiene, Swift tests
> (`macos/ASPF`), and `port-factory` (`3.93 GiB` peak RSS, fitting under `7 GiB`). Full `blood check`
> (`13.47 GiB`), `port-runner` (`46.76 GiB`), and iOS staticlibs (`46.80 GiB`) run on high-RAM
> self-hosted Apple Silicon runners (`>= 64 GiB`; see [docs/GPU_CI.md](GPU_CI.md)).
>
> **Intentionally archived / deferred items:**
> - Bespoke `aw2-game` decompilation & `aw2-data` archive repacker are archived on `legacy-rust`
>   (Alan Wake 2 runs on universal `port-runner` via `games/alan-wake-2/game.toml`).
> - `OpenDLSS-NR` is ported as the isolated `blood/packages/opendlss-nr-metal/` package
>   (`caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`), linked only by `d3d12-replay` (the
>   optional live `PORT_NR=1` post-upscale hook in `d3d12-extras`/`port-runner` is intentionally not
>   wired since no shipping game distributes OpenDLSS-NR weights). All `5/5` specialist
>   `d3d12-replay` flags (`--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`,
>   `--nr-compare`) are live (`--root-msc`/`--linear-msc` and guarded `PFCDSP` replay remain
>   honestly unsupported).
> - Live DXR 1.0/1.1 `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is
>   wired via `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
>   `CheckFeatureSupport`); `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap
>   arg/count buffers via `pf_rt_prepare_indirect` + `dispatch_threads_indirect` (keeping the
>   CPU-expanded path for CPU-accessible buffers; bounded `max_command_count <= 4096`,
>   `va_ranges <= 65_536`, non-DXIL-linked state object -> `E_NOTIMPL`,
>   `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow). Both live D3D12 (`win32-d3d12-com` +
>   `d3d12-extras`) and offline `d3d12-replay` honor `EXISTING_COLLECTION` non-empty `pExports`
>   filter/rename. Offline `d3d12-replay` DXR replays `trace-format` ops `115`/`116`, AS builds,
>   direct/indirect `DispatchRays` (including `DEFAULT`-heap arg/count buffers), and SBT local-root
>   `.Descriptor`/`.DescriptorTable` relocation (via `pf_replay_reloc_sbt`), keeping legacy
>   header-only ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`
>   honestly `.Unsupported`.
> - `dxil-metald` daemon, `port-game-launcher`, and `9` Rust-only offline shader-kit tools
>   (`vulkan-program`, `vulkan-store`, `native-coverage`, `standalone-coverage`, `vulkan-coverage`,
>   `portable_selection`, `shader_inputs`, plus `dxil-metald` and `port-game-launcher` in the SDK)
>   are retired to `legacy-rust`.
> - `db/isa_coverage.tsv` exhaustive `iced_x86` regeneration is frozen from `legacy-rust`
>   (`tools/opsdb.sh doctor` validates schema, `ops_db`, and live `x86-jit` `942/942` mnemonics).

**[Standalone ASPF](RELEASE.md)** has local tooling for Steps 2–4 and 6–10,
including inside-out signing, release manifests and verified SDK installation.
Remaining gates include Step 1 owned canaries, Step 5 physical iPhone execution
and live Developer ID signing, notarization and Gatekeeper validation.

Related docs: [End Goal](END_GOAL.md) · [What's Needed](WHATS_NEEDED.md) ·
[What's Next](WHATS_NEXT.md) · [ToDos](TODOS.md) · [Roadmap](ROADMAP.md)

---

## 1. Universal Port Factory (`blood/packages/`)

The [Mac capture and iOS packaging workflow](PORTABLE_SHADER_COMPILERS.md#capture-on-mac-and-package-for-ios)
supports offline native Compute, Graphics and Mesh stage export, family-targeted
AIR, storage planning and optional dynamic MoltenVK staging. Device PSO creation,
memory pressure and actual game coverage still require an on-device run.

### Catalog totals

<!-- opsdb:catalog -->

- x86-64 operations — 58 families (57 JIT_ARM64, 1 TRAP_BOUNDARY), 1049 distinct mnemonics, 5995 cataloged vectors.
- Win32 — 62843 exports across 625 DLLs (58042 real, 3646 partial, 926 stub, 229 failing).
- Explicit limitations — 1155 stub/failing rows across 97 DLLs.
- A64 emitter — 1196 test words checked against 4743 encoding forms.

<!-- /opsdb:catalog -->

`tools/opsdb.sh doctor --repo .` (`port-factory`) verifies these counts. The implementation labels and vector counts
are catalog metadata (`db/win32_apis.tsv` is the canonical catalog; `db/isa_coverage.tsv`
exhaustive `iced_x86` regeneration is frozen from `legacy-rust`). Individual API behavior still
needs a guest test.

### Win32 registration and known limitations

The [universal registry](../db/win32_registry.tsv) is an independent observation.
The reviewed run recorded **69,513** export keys, including separate names and ordinals,
and **2,350** additional keys outside the public import catalog. **20** requested
names marked `failing` did not have a direct registry entry. Review changed modules
with `./dev catalogs registry`. The [provider policy](../db/README.md#changing-an-export)
keeps binding evidence separate from API behavior. The 96 `msnet32.dll` exports are
classified as failing because their handlers return `ERROR_NOT_SUPPORTED`.
No new guest implementation was attributed to those rows.

### Subsystems and evidence

| Change area | Current evidence | Where to work |
|---|---|---|
| Universal runtime | [Workspace verification](#3-baseline-test-health) | [Runner](../blood/packages/port-runner/README.md) · [Translation](../blood/README.md) |
| Compatibility | [Recorded results by title, version and hardware](../db/compatibility.tsv) | [Game manifests](../games/) · [Backlog](TODOS.md) |
| Graphics | [D3D12 implementation notes](D3D12.md) · [shader readiness](SHADER_READINESS.md) | [Replay and rendering](ARCHITECTURE.md) |
| Windows APIs | [Export inventory](stub-backlog.md) · [provider definitions](../db/README.md) | [Guest tests](../tests/guest-corpus/) |
| Release | [Release gates](RELEASE.md) · [CI host requirements](GPU_CI.md) | [Build and verification](../dev) |

[Detailed implementation history and historical verification runs](history/STATUS.md)
preserve the earlier per-wave measurements. Use [the live package index](ARCHITECTURE.md)
when choosing a package. For a current export comparison, run `./dev catalogs registry`.
`doctor` verifies reviewed catalog bytes offline. Neither check measures game compatibility.

## 2. Alan Wake 2 Target (`games/alan-wake-2/`)

Alan Wake 2 runs on the **universal Blood `port-runner`** via `games/alan-wake-2/game.toml` (see
the headless canary table above). The legacy bespoke `aw2-game` decompilation (`244,796` lifted
functions), `aw2-data` archive repacker, `aw2-loader` binary, and `fndb`/Ghidra tables are archived
on `legacy-rust` (`archive/legacy-rust` tag). Historical bespoke-target notes below are preserved
for reference:

- **Archived build (`legacy-rust`):** previously `aw2-loader` (`port-loader --features aw2`),
  linking `aw2-game`, `aw2-data`, `win32-rt/wwise-bridge`, and `aw2_hooks.rs`.
- **Shaders**: 5,052 / 5,052 shaders across all 153 `.binrfx` bundles and PE binaries convert with
  0 failures; 3,311 / 3,311 active Apple Silicon shader exports compile to Metal 4 PSOs with 0
  failures (including all 24 `rt_*.binrfx` DXR bundles).
- **Lifted coverage**: 244,796 / 244,796 `.pdata` functions in `AlanWake2.exe` plus 8 guest DLLs
  registered in `aw2-game`, with 39,155 differential tests passing on ARM64.
- **Rendering & upscaling**: Main Menu and in-game `cauldronlake` 3D rendering run on Metal 4
  with `ExecuteIndirect` embedded index buffers and FSR/upscaler dispatch routed into native
  MetalFX (`MTL4FXSpatialScaler`) with bilinear compute fallback.
- **Audio**: Both original Wwise over CoreAudio WASAPI (verified sample-exact against Wwise
  `StartOutputCapture`) and `AW2_AUDIO=native` (155 hooked `AK::` exports driving `wwise-audio`
  directly into CoreAudio) are implemented.
- **Cauldron Lake movement & physics**: Fixed `unknown_14212c3e0` (`cauldron_hot_za13.rs`, `0x58`-byte AABB+Transform layout passed to `CollisionCache::fillCache`, verified 10/10 with `--diff-test`) and defaulted AW2 to real shipping PhysX 3.4 DLLs (`games/alan-wake-2/game.toml` & `aw2_hooks.rs`); verified live in Return 0: The Cult holding `W` across frames `20800..23000` (extracts `28..677` terrain triangles, walks Nightingale 44m uphill along the trail with `on_g=1` and zero cyan void).
- **Open gameplay work**: Full end-to-end campaign verification of Return 0: The Cult and Chapter 1 progression, plus long-run stability under native audio + MetalFX (`PORT_METALFX=1`).

---

## 3. Baseline Test Health

**Strict AOT on macOS ARM64**. The OS guest suite now passes all 50 cases
with 0 runtime JIT blocks and 0 strict fallbacks. The earlier release passed
42 of 50. The same eight cases cover unwind and exception continuations, VM
faults, invalid instructions, lazy host exports and secondary image views.
[Strict AOT checks and diagnostics](OPTIMIZING_AOT.md#strict-aot-and-windows-exceptions)
describe what counts as a fallback and how to test the failure path.
This result applies to the OS fixtures. It makes no additional claim about
commercial executables or the complete Wine corpus.

`RDTSC` and `RDTSCP` expose a shared 1 GHz guest clock on Apple Silicon. Translated blocks
read 1 GHz counters directly and convert 24 MHz counters without division. JIT, cached and
static AOT, and generated Rust use the self-synchronizing counter for ordered reads on
ECV-capable hosts. Differential verification can replay a fixed timestamp in all tiers.
[Guest timestamp semantics](DIAGNOSTICS.md#guest-timestamp-counter)

The [optimizing translator](OPTIMIZING_AOT.md) can join bounded register-only regions,
fold constant branches and reorder native blocks for fallthrough. Its optional ARM64
backend and interpreter paths have separate controls. The default AOT builder reuses
emission buffers and streams parallel results in guest order. VEX lane stores preserve
the full source register across both compiled execution paths.

In light-budget mode, optimizing AOT can convert consecutive comparisons
with a shared exit to ARM64 CCMP. The verifier reports early exits and
fallthroughs separately and checks both independently callable entries.

On ARM64, the opt-in [interpreter optimizer](INTERPRETER_LOOPS.md) runs loops,
short control-flow regions and integer or vector sequences in fixed handlers.
It allocates no executable memory. The [16 KiB dispatch table](INTERPRETER_LOOPS.md#wider-scalar-dispatch)
has 256 entries. The interpreter fuses local conditional moves, signed
load-and-multiply pairs and short conditional blocks,
including byte loads followed by sign tests and comparisons of two loaded bytes.
Frequent memory comparisons branch directly. Validated links can pass a stack
pointer, byte address, comparison operands or jump-table index to the next block.
A SETcc that inherits a comparison checks the flag producer on each visit.
Relative table jumps can pass both an index and a spill pointer. The dispatcher
looks up a candidate link while reading the signed offset. It checks the live
target, generation and instruction budget before using that link.
Short sequences keep a signed load live through an immediate shift or
ordered byte reads and ORs. Bit-stream plans can follow guarded cursor refills across blocks.

The [SQLite and Zstd benchmarks](INTERPRETER_LOOPS.md#performance-checkpoint)
replay each Windows program in five execution modes. The SQLite comparison runs
both interpreter builds and their warm JITs in a balanced order on the same input.
The [latest comparison](INTERPRETER_LOOPS.md#sqlite-dispatch-measurements)
on an M3 Ultra measured 6.18% less interpreter time than `dbb7692bd` on
4,096 rows. The interpreter moved from 7.84× to 7.32× warm JIT time. Separate Instruments runs attribute branch samples to
the two signed dispatchers. The guide reports complete queries, decompression
and isolated loops separately.

The Rust `crates/x86-runtime` interpreter, JIT and AOT omit the x86 auxiliary carry flag; a separate
[byte-pair check](INTERPRETER_LOOPS.md#auxiliary-carry) reproduced this limitation on both revisions
when reading flags after subtraction. *(In the Blood workspace `blood/packages/x86-*`, `242bae470`
now tracks `AF` bit 4 at `OFF_AF = 0x29E` across interpreter, JIT, and AOT, verified with
`x86-verify` `99/99` and the exhaustive `65,536` byte-pair check.)*
Frame timing and physical iOS measurements remain open.

The A64 emitter-match test re-emits the registered cases and checks each word against the
committed matches and Arm form. The optional assembler check also compares operands with
Clang. [Catalog and reproduction commands](DIAGNOSTICS.md#check-the-a64-words-emitted-by-the-jit)

[Evidence from pre-cutover builds](history/STATUS.md#historical-pre-cutover-rust-baseline-legacy-rust-2026-11-24) is kept with the historical validation notes.
