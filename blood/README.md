# Apple Silicon Port Factory — Blood Workspace (`0.0.21`)

Incremental Blood `0.0.21` rewrite workspace living alongside the existing Rust `crates/` via
`blood/workspace.blood` (`members: ["packages/*"]`). Target toolchain: **`blood 0.0.21`**
(`blood 0.0.21 (#6a1e4800, store vintage #84dcf744)`), with Clang 16+ on macOS arm64 (default
codegen targets `apple-m1`, macOS 15.0 deployment target). Because `0.0.21` uses a new store
vintage (`#84dcf744`), build a fresh `blood/.blood` store rather than reusing a `0.0.20`
(`#c0ae8ad1`) store.

```text
blood/
  workspace.blood          # members: ["packages/*"] — adding a package needs no edit here
  README.md                # workspace overview, package index, invariants, and conventions
  data/
    versioned_forwards.tsv # extracted versioned DLL forwarders (tools/gen_win32_forwards.py)
  packages/
    <name>/                # 296 universal Blood library or app packages
      native/              # optional package-local C, ObjC, and ARM64 ASM shims (0.0.21 rejects `../`)
    port-runner/
      prebuilt/            # gitignored Stage 2 staticlib wave shards (`libwave*.a`)
```

---

## 1. Snapshot & Scope

Verified at completion of the Wave W2–W5 Win32 `impl` coverage campaign (`342a0f3d9`, building on
the `134cc2259` / `cc86cd425` / `cf393eff3` baselines below; excluding gitignored `.blood/` stores
and `port-runner/prebuilt/`; `4,615` tracked files under `blood/packages/`):

| Metric | Value |
|---|---|
| Packages (`blood/packages/*`) | **`296`** (`293` libraries + `3` standalone executables; `216` `win32-*` = `2` shared base + `118` direct leaf + `92` sharded leaf via `4` Stage 2 `staticlib` wave shards, plus `port-wave-abi`) |
| `.blood` source files | **`4,581`** files (`3,125,068` LOC) |
| Native companion files (`.c`/`.h`/`.m`/`.S`) | **`32`** files (`34,421` LOC) |
| Grand total (`.blood` + native) | **`4,613`** files (`3,159,489` LOC) *(plus `blood/packages/win32-icu-b/NOTICE.txt` and `blood/packages/wwise-vorbis/gen_codebooks.py`)* |
| Win32 live `impl` coverage (`--ops-report --no-run -v`) | **`61,737 / 61,737` (`100.00%`)** vs. `db/win32_apis.tsv` `impl` (`real + partial`) across **`625 / 625`** DB DLLs (**`626`** canonical DLLs / **`69,237`** registry entries): **`61,714`** named (`58,107 / 58,130` `real`, `3,607 / 3,607` `partial`) + **`23`** strictly ordinal-only `-noname` exports resolved by ordinal (`profapi.dll` `17` `@101..@117`, `wmp.dll` `4` `@3000,@3002..@3004`, `xpsprint.dll` `2` `@3,@5` — not fabricated by synthetic Rust wrapper names); **`4,402 / 4,402` (`100.00%`)** fixed ordinals on named `impl` (`5,322 / 5,322` all `impl` with ordinal); **`965 / 965`** `WineStub` rows preserved (`693` `stub` + `272` `syscall`, `0` unresolved), **`0`** `.WineStub`s on `impl`, `failing` `14 / 133` (`119` unresolved); **`0`** dangling forwards on `impl` and `versioned_forwards.tsv` (`7,916 / 7,916`), `3,616 / 3,620` `wine12_exports.tsv` (`4` unchanged `sspicli.dll -> secur32.dll` `failing` rows); `HASH_NAMES`: `eat=0, reg=0` (`0 / 5,477` literal `#<ord>` lookups) |
| Runtime / ISA / CLI surface | **`619`** literal `BUILTIN_DLL_NAMES` (**`613`** canonical; `+449` across W3–W5 over W2's `170`), `port-builtin-pe/ordinal_limits.blood` **`130`** entries (`+28` additions, `ws2_32.dll: 500 -> 1142`, preserving `d3d12.dll = 116`), `30` inline ARM64 `APFT` fast thunks, `942/942` `db/isa_coverage.tsv` `Arm64` mnemonics (`port-factory doctor --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** at `342a0f3d9`), `647` EVEX + `467/467` decoded VEX + `34` `fast_loops` kernels, `83` ported `port-factory` commands (`7` Rust-crate-only unimplemented), `native-dxil` `371/392` live Metal 4 |
| `blood check` / `blood lint` | `ok: check` and **`0` lint findings** on all checked/built targets at `342a0f3d9` (`port-runner`, `port-factory`, `d3d12-replay`, `win32-wave4`, `win32-setupapi-core`, `win32-dbghelp-imm`, `win32-wininet-ext`; prior workspace-wide `blood lint` `0` at `cc86cd425`) |
| `blood test` | Targeted at `342a0f3d9`: `port-runner` **`58/58`**, `win32-setupapi-core` **`7/7`**, `win32-dbghelp-imm` **`11/11`**, `win32-wininet-ext` **`7/7`**, `win32-wave4` **`3/3`** (`0` fail/skip/refused; Stage 2 infra **`110/110`** incl. `port-wave-abi` `3/3`, `port-guest-mem` `18/18`, `port-signals` `4/4`, `port-builtin-pe` `16/16`, `win32-abi-core` `14/14`); prior baseline **`2,077 / 2,079`** full workspace at `cf393eff3` + `249/249` & `147/147` reverse-deps at `cc86cd425` |
| `x86-verify` (JIT required) | **`92 / 92`** passed (`X86_VERIFY_REQUIRE_JIT=1 X86_JIT_EXT_REQUIRE_JIT=1`, prior baseline) |
| Codegen, DLL table, ordinal & forward generators | All `4` generators PASS `--check` at `342a0f3d9`: `gen_blood_ordinals.py`, `gen_blood_codegen_hash.py`, `gen_blood_dll_tables.py`, and `gen_win32_forwards.py` |
| `scripts/audit_repo_hygiene.sh --staged` | **PASS** (`[1/10]`–`[6/10]`, `[8/10]`–`[10/10]` `[OK]`, `[7/10]` skipped without `--doctor`; `2,940` `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted `port-manifest` files) |

- **Kept outside Blood:** `games/` (including the bespoke `games/alan-wake-2/crates/aw2-game`
  decompilation target, lifted shards, and per-game profiles, which remain separate from universal
  `port-runner`), `macos/ASPF` (SwiftUI launcher), and `ios/PortHost` (Swift iOS host). The Rust
  `crates/` tree remains intact alongside `blood/`.
- **Retired in Blood:** `win64-abi` proc macro, the legacy `experimental-*` feature matrix,
  `wined3d`, and Apple Metal Shader Converter wrapping (`libmetalirconverter.dylib`).

---

## 2. Package Directory Index (`296` Packages)

Library packages use `snake_case` `name` in `package.blood` matching their `namespace` (e.g.
`port-bytes` → `port_bytes`); standalone apps use `kebab-case`.

| Subsystem | Count | Packages (`blood/packages/<name>`) |
|---|---:|---|
| Standalone executables | 3 | `d3d12-replay`, `port-factory`, `port-runner` |
| Core formats & primitives | 7 | `aot-format`, `ms-cfb`, `pe-image`, `port-bytes`, `port-dll-tables`, `port-manifest`, `trace-format` |
| Loader, signals & host shims | 7 | `port-builtin-pe`, `port-guest-mem`, `port-loader-diag`, `port-mapper`, `port-signals`, `port-wave-abi`, `port-zlib` |
| CPU, x86-64 translation & execution | 17 | `a64-encode`, `x86-aot-cache`, `x86-audit`, `x86-avx`, `x86-avx512`, `x86-cpu`, `x86-decode-ext`, `x86-decode-mini`, `x86-eh`, `x86-exec`, `x86-interp`, `x86-ir`, `x86-jit`, `x86-jit-exec`, `x86-jit-ext`, `x86-verify`, `x86-x87-sse` |
| Factory & packaging libraries | 7 | `factory-bundle`, `factory-catalogs`, `factory-doctor`, `factory-ios-sign`, `factory-json`, `factory-report`, `factory-store` |
| Shaders & shader caching | 19 | `dxbc-core`, `dxil-bind`, `dxil-emit`, `dxil-opt`, `dxil-parse`, `dxil-ray`, `dxil-stages`, `dxil-wave`, `llvm-bitcode`, `native-dxbc`, `native-dxil`, `native-sm13`, `pso-manifest`, `shader-cache`, `shader-hub`, `shader-tools`, `shader-types`, `spirv-decode`, `spirv-msl` |
| Metal 4 & GPU API backends | 14 | `d3d12-cmdlist`, `d3d12-extras`, `d3d12-pipeline`, `d3d12-resources`, `d3d12-types`, `metal-core`, `opengl-metal`, `port-metal4`, `sm13-metal`, `vulkan-ext`, `vulkan-pipeline`, `vulkan-resources`, `vulkan-shader-hub`, `vulkan-types` |
| Audio & video codecs | 6 | `bink2-codec`, `bink2-vt`, `wwise-dsp`, `wwise-engine`, `wwise-format`, `wwise-vorbis` |
| Win32 shared base | 2 | `win32-abi-core`, `win32-rt-base` |
| Win32 core (direct in `port-runner`) | 8 | `win32-com-shell`, `win32-crt`, `win32-kernel32`, `win32-ntdll`, `win32-registry`, `win32-user-gdi-advapi`, `win32-winmm`, `win32-ws2` |
| Win32 extended, pre-W2 & W1 (direct in `port-runner`) | 40 | `win32-audio`, `win32-bcrypt`, `win32-bink2`, `win32-cabinet`, `win32-concrt`, `win32-crypt-extra`, `win32-crypt32`, `win32-crtdll`, `win32-d2d`, `win32-d3dcompiler`, `win32-d3dx`, `win32-dbghelp-imm`, `win32-dinput`, `win32-dsound`, `win32-eos`, `win32-gdiplus`, `win32-gpu-vendor`, `win32-input`, `win32-media-extra`, `win32-mf`, `win32-msi`, `win32-msvcp`, `win32-msvcp-facets`, `win32-msvcp-legacy`, `win32-msvcp-locale`, `win32-msvcp-streams`, `win32-msvcp-tables`, `win32-msvcrt-ext`, `win32-net`, `win32-setupapi`, `win32-shell-misc`, `win32-steam`, `win32-system-misc`, `win32-ucrt-io`, `win32-ucrt-sys`, `win32-unicows`, `win32-vcomp`, `win32-winevulkan`, `win32-wldap32`, `win32-xaudio2` |
| Win32 W2 & W3 (direct in `port-runner`) | 56 | `43` Wave W2 packages (incl. `0x70..0x71`) + `13` Wave W3 packages (`0x30..0x3C`); see `blood/packages/port-runner/package.blood` |
| Win32 W4/W5 direct (`libs`/`frameworks`) | 6 | `win32-ncrypt-ext`, `win32-bcrypt-sspi-ext`, `win32-t3-middleware-1`, `win32-t3-crypto-sec-1`, `win32-t3-crypto-sec-2`, `win32-t3-crypto-sec-3` (`0x6B..0x6C`, `0x9E`, `0xA1..0xA3`) |
| Win32 Stage 2 `staticlib` wave shards | 4 | `win32-wave4`, `win32-wave5a`, `win32-wave5b`, `win32-wave5c` |
| Win32 W4/W5 sharded leaf packages | 92 | Aggregated by the 4 wave shards (`27` + `22` + `21` + `22`, `0` overlap with direct deps); see `blood/packages/win32-wave*/package.blood` |
| Win32 GPU shims (direct in `port-runner`) | 7 | `win32-d3d10`, `win32-d3d11`, `win32-d3d12-com`, `win32-d3d9`, `win32-dxgi`, `win32-opengl32`, `win32-vulkan` |
| Win32 AppKit host (direct in `port-runner`, opt-in `--window`) | 1 | `win32-window` |

*(216 `win32-*` packages total: `2` shared base + `4` Stage 2 `staticlib` wave shards + `210` non-base leaf packages [`118` direct in `port-runner` + `92` linked via the 4 wave shards] + `0` omitted.)*

---

## 3. Standalone ARM64 Binaries

Build `port-runner` via `scripts/build_port_runner.sh` (from the repo root) so the four Stage 2
`staticlib` wave shards are staged into gitignored `blood/packages/port-runner/prebuilt/libwave*.a`
before linking or testing. `port-factory` and `d3d12-replay` build directly from `blood/` (write
outputs outside the repo, e.g. `/tmp`, and remove afterward):

```sh
export PATH="$HOME/.blood/toolchains/v0.0.21:$PATH"

# From repo root: builds the 4 wave staticlib shards, then builds or tests port-runner
scripts/build_port_runner.sh --release --opt 3 --lto thin -o /tmp/port-runner
scripts/build_port_runner.sh --dev -o /tmp/port-runner-dev   # --dev is the default
scripts/build_port_runner.sh --shards-only                   # stage prebuilt/libwave*.a only
scripts/build_port_runner.sh --test                          # stage shards, then run blood test

# From blood/: port-factory and d3d12-replay need no prebuilt shards
cd blood
blood build packages/port-factory --release --opt 3 --lto thin -o /tmp/port-factory
blood build packages/d3d12-replay --release --opt 3 --lto thin -o /tmp/d3d12-replay
```

> **Note (`prebuilt/` requirement):** `blood check packages/port-runner` works **without**
> `prebuilt/`, while linking or testing `port-runner` requires staging `prebuilt/libwave*.a` first
> via `scripts/build_port_runner.sh --shards-only` (or `--test` / `--release`).

All three emit `Mach-O 64-bit executable arm64` linking only Apple system libraries/frameworks
(`0` warnings, `0` lint findings on checked/built targets, release builds with
`--release --opt 3 --lto thin` at `342a0f3d9`):

| Binary (CLI banner) | Size | `otool -L` system libs / frameworks | Summary |
|---|---:|---|---|
| `port-runner 0.2.0 (blood)` | `101.09 MiB` (`106,002,924` B; `130.32s` total release incl. 4 shards) | `21` Apple-only: `/usr/lib/{libz.1,libresolv.9,libSystem.B,libobjc.A}.dylib` + `Security`, `CoreFoundation`, `Foundation`, `VideoToolbox`, `CoreVideo`, `CoreMedia`, `GameController`, `CoreHaptics`, `IOKit`, `AudioToolbox`, `CoreAudio`, `AVFoundation`, `Metal`, `MetalFX`, `QuartzCore`, `CoreGraphics`, `AppKit` | Wires all **210** non-base leaf `win32-*` packages (`118` direct + `92` via the 4 Stage 2 `staticlib` wave shards `win32-wave{4,5a,5b,5c}`, `0` omitted; `619` literal / `613` canonical `BUILTIN_DLL_NAMES`, `626` canonical DLLs / `69,237` live `DllRegistry` entries, **`61,737 / 61,737` (`100.00%`)** `db/win32_apis.tsv` `impl` across `625 / 625` DLLs, `4,402 / 4,402` named-`impl` fixed ordinals, `965 / 965` `WineStub` rows preserved, plus embedded `port-dll-tables` from `blood/data/versioned_forwards.tsv` [`7,916` rows, `59` DLLs] and `db/wine12_exports.tsv` [`4,585` rows, `96` DLLs]). Includes `ExtHandle` decoupling of cold state from `RunnerInner`, `SetUnhandledExceptionFilter` + Rust-parity `posix_exit_code` on unhandled `RaiseException`, `KUSER_SHARED_DATA` (`0x7FFE_0000..0x7FFE_1000`) shadow-page read emulation, MSVC SEH/FH4/FH3 and RTTI unwind support, permanent GPR/XMM pinning (`new_pinned()`), `ExtPinnedStubBank`, `942/942` `Arm64` ISA coverage (`647` EVEX + `467/467` decoded VEX + `34` `fast_loops` kernels + static `PORT_INTERP_ARM64`), `30` inline ARM64 `APFT` fast thunks (`PORT_FAST_THUNKS`), boxed per-thread `RunnerJitSlot`, 64-shard call-count tracing, default-on LSE2 TSO JIT/AOT on `LSE2 + LRCPC2` hosts, hot/cold split v9 `.aot` cache (`--prewarm-aot`, `--aot-opt`, `--no-aot-lse2`, `--emit-static-o`, `--aot-only`, `--aot-pcmap`), signed `Contents/Frameworks/libaot_*.dylib` v7 static descriptors with `PortStaticExeBase`, Tier-2 `MTL4Archive` + read-only runtime Tier-1 `.metallib` `StageCache`, `win32-window` via `--window` / `--headless` / `PORT_HEADLESS=0` (headless default on CLI, windowed inside `.app` bundles), and `.app` bundle auto-discovery with container isolation under `$HOME/Library/Application Support/PortFactory/Containers/<bundle_id>/`. Intentionally omits `.Process` (`CreateProcess{A,W}` returns `ERROR_NOT_SUPPORTED`). |
| `port-factory 0.1.0 (blood)` | `11.95 MiB` (`12,526,173` B; `12.63s` release) | `13` Apple-only: `/usr/lib/{libz.1,libSystem.B,libobjc.A}.dylib` + `VideoToolbox`, `CoreVideo`, `CoreMedia`, `CoreFoundation`, `Foundation`, `Metal`, `MetalFX`, `QuartzCore`, `CoreGraphics`, `IOKit` | **`83`** ported canonical commands, **`7`** honest `rc=2` Rust-crate-only unimplemented commands (`aot`, `aot-crate`, `cubin-audit`, `launcher`, `launcher-app`, `scaffold-op`, `scaffold-dll`); `SDK_REQUIRED_FILES` is `33` (matching Rust `33`). Includes macOS `.app` packaging via `bundle-app` (staging `Contents/Resources/Licenses/` alongside `--aot-dir` reuse, `--precompiled-shaders`, symlink pruning, APFS CoW `cp -cR`, and `--static-aot` linking `.aot.o` into signed `Contents/Frameworks/libaot_*.dylib` with zero `allow-jit`), `steam-convert <src> --format app`, `pc-map`, GPU/shader/frame audits, `bundle-verify`, and `doctor --repo .` reporting **`11 ok, 0 failed/drifted, 0 skipped`** at `342a0f3d9`. |
| `d3d12-replay 0.2.0` *(manifest `0.1.0`)* | `5.64 MiB` (`5,908,893` B; `9.72s` release) | `10` Apple-only: `/usr/lib/{libz.1,libSystem.B,libobjc.A}.dylib` + `Foundation`, `Metal`, `MetalFX`, `QuartzCore`, `CoreFoundation`, `CoreGraphics`, `IOKit` | Tier-2 live Metal 4 replay (streaming `Writer`, `mmap` trace, RGB8 golden compat, explicit nil-fragment mesh PSO validation), `--shaders`, and `--golden` (Apple `CommonCrypto` `CC_SHA256` via `native/sha256_apple.c`, zero `std.crypto`). |

### Stage 2 `staticlib` wave sharding

Linking all 210 non-base `win32-*` packages into a single Blood `0.0.21` compilation unit would
exceed Blood `0.0.21`'s **`128 MiB` `MAX_OBJECT`** companion-frame and **`16 MiB`
`b2.core.blob.v1`** store caps. Stage 2 sharding splits the `92` `staticlib`-safe Wave W4/W5 leaf
packages into four static archives compiled with `--emit staticlib --rt-prefix wave{4,5a,5b,5c}`
while keeping `port-runner` a single self-contained, Apple-only Mach-O executable:

| Shard package | `--rt-prefix` | Leaf pkgs | Slot range | Release `.a` (time / link plan, `342a0f3d9`) |
|---|---|---:|---|---|
| `win32-wave4` | `wave4` | `27` | `0x50..0x6A` | `libwave4.a` (`24,312,992` B, `10.50s`, `13,628,388` B) |
| `win32-wave5a` | `wave5a` | `22` | `0x72..0x87` | `libwave5a.a` (`22,788,968` B, `10.05s`, `10,895,371` B) |
| `win32-wave5b` | `wave5b` | `21` | `0x88..0x9C` | `libwave5b.a` (`24,501,176` B, `9.76s`, `11,524,132` B) |
| `win32-wave5c` | `wave5c` | `22` | `0x9D..0xB6` *(excl. bcrypt/zlib)* | `libwave5c.a` (`26,447,000` B, `10.33s`, `12,455,287` B) |

- **Build driver (`scripts/build_port_runner.sh`):** supports `--release`, `--dev` (default),
  `--shards-only`, `--test`, `--opt`, `--lto`, `-o` (plus `--self-profile`, `--db`, and extra
  forwarded flags). It builds the 4 shards sequentially (avoiding `.blood` store lock contention),
  removes stale `libwave*.dylib` files, writes `blood/packages/port-runner/prebuilt/libwave*.a`
  (gitignored), and then builds or tests `port-runner`. Each shard is `10.9–13.6 MB` link plan and
  `~10s` to build.
- **Measured `port-runner` store headroom (`342a0f3d9`):** `port-runner` link plan **`74.59 MB`**
  (**`71.13 MiB`**), companion `close` frame **`97.80 MiB` / `128 MiB`** (`30.20 MiB` headroom),
  and largest remaining blob frame **`14.53 MiB` / `16 MiB`** (`1.47 MiB` headroom).
- **Shard ABI (`port-wave-abi`):** pure-Blood `MIT OR Apache-2.0` package (`caps: []`, zero
  `c_sources`/`libs`/`frameworks`/`std.Unsafe`) defining the `@repr(C, nopad)` 7-symbol shard ABI
  (`probe_bounds`, `create`, `export_count`, `get_export`, `contains_va`, `dispatch`, `destroy`,
  plus the 5 runtime hooks `<pfx>_*` from `--rt-prefix`), TLS `0..3` mirroring, full 128-bit
  `xmm0..3` forwarding, and cross-thread `std.hot` handle helpers.
- **6 W4/W5 packages kept direct in `port-runner`:** `win32-ncrypt-ext`, `win32-bcrypt-sspi-ext`,
  `win32-t3-middleware-1`, and `win32-t3-crypto-sec-{1,2,3}` (`0x6B..0x6C`, `0x9E`, `0xA1..0xA3`)
  remain direct dependencies to satisfy `--emit staticlib`'s ban on `libs`/`frameworks` and to
  share `bcrypt_apple.c` / `zlib_shim.c` handle tables.
- **Cross-shard probing & runtime hardening:**
  - Async-signal-safe multi-probe-range registration (`ASPF_EXTRA_PROBE_RANGES = 16` in
    `port-guest-mem` + `port-signals`) registers each shard's probe bounds on startup so guest
    memory probes inside staticlib shards recover cleanly instead of faulting.
  - `SetUnhandledExceptionFilter` + Rust-parity `posix_exit_code` on unhandled `RaiseException`
    (`code & 0xFF`, or `1` when the low byte is `0`).
  - `KUSER_SHARED_DATA` (`0x7FFE_0000..0x7FFE_1000`) shadow-page read emulation on Apple Silicon
    (inside `__PAGEZERO`; writes, RMW, `LOCK`, `REP`/`REPNE`, executes, and straddles still fault
    `0xC0000005`).
  - `ExtHandle` (`port-runner/ext_cold.blood`) decouples cold extended/GPU state from `RunnerInner`
    to shrink its link-plan closure without adding actor hops on hot GPU paths.

### AOT caching, static `.aot.o` dylibs & macOS `.app` bundling

Build a self-contained macOS `.app` bundle using `port-factory bundle-app` (or `steam-convert <src> --format app`):

```sh
# Hybrid disk .aot cache + JIT fallback (default; signs with com.apple.security.cs.allow-jit)
/tmp/port-factory bundle-app /path/to/Game --out /tmp/MyGame.app \
  --manifest games/<id>/game.toml --runner /tmp/port-runner \
  --name "My Game" --aot-max-blocks 0

# Zero-MAP_JIT static AOT (emits .aot.o -> signed Contents/Frameworks/libaot_*.dylib,
# omits com.apple.security.cs.allow-jit, auto-defaults to --aot-only via PortStaticAOTModules)
/tmp/port-factory bundle-app /path/to/Game --out /tmp/MyGameStatic.app \
  --manifest games/<id>/game.toml --runner /tmp/port-runner \
  --name "My Game" --static-aot --aot-max-blocks 0
```

- **Read-only bundle & container isolation:** `port-runner` detects `<App>.app/Contents` via
  `_NSGetExecutablePath`, ignores Finder `-psn_*` args, loads bundled `Resources/game.toml`,
  `Resources/Game`, `Resources/AotCache` (via `PORT_AOT_FALLBACK_DIR`), and embedded forward/export
  TSVs, refuses any writable path (`--drive-c`, `PORT_AOT_DIR`, `--emit-static-o`,
  `PORT_PSO_CACHE`) pointing inside `Contents/`, and routes mutable `drive_c`, `AotCache`, and
  `ShaderCache` under `$HOME/Library/Application Support/PortFactory/Containers/<bundle_id>/`.
  `bundle-app` rejects any host-specific `*.mtl4a` inside the bundle.
- **Deterministic PE bases:** `port-mapper` hints each module's preferred base and, when occupied
  (e.g. inside the dyld shared cache), probes a deterministic FNV-1a-seeded slot in
  `[0x90_0000_0000, 0xF0_0000_0000)` so offline AOT keys match across every run.
- **Static AOT packaging (`0.0.21` limitation):** `blood 0.0.21` still lacks an `Ffi.ios` field,
  rejects `--emit staticlib` on packages with active `-l`/`-framework` link flags, and restricts
  `ld_flags` (in addition, 5 packages keep `c_sources` only under `macos:`). On macOS,
  `--static-aot` emits v7 `StaticAotModuleDesc` objects (`136` bytes, appending 128-bit
  `codegen_hash_lo`/`hi`) and links each `.aot.o` via
  `xcrun clang -arch arm64 -dynamiclib -Wl,-U,_port_static_aot_register_desc -Wl,-U,_port_static_aot_host_xfer`
  into signed `Contents/Frameworks/libaot_<stem>.dylib`, which `port-runner` `dlopen`s so
  `__mod_init_func` registers its descriptor into `port-guest-mem` (zero `MAP_JIT`). `bundle-app`
  also supports `--aot-dir` to reuse prewarmed disk `.aot` caches and persists `PortStaticExeBase`
  in `Info.plist` alongside `PortStaticAOTModules` so `port-runner` maps large `.exe` images at
  their compiled base automatically without `--static-exe-base`. Single-binary static-linked
  `ios/PortHost` linking awaits a toolchain fix.
- **Offline prewarm scope:** `x86-aot-cache` emits hot/cold split `.aot` v9 (reads v5–v9 via
  zero-copy `mmap`, `AOT_CODEGEN_VERSION = 6`) covering `942/942` `db/isa_coverage.tsv` `Arm64`
  mnemonics (`647` EVEX + `467/467` decoded VEX) with deterministic parallel prewarm
  (`--aot-threads`). Remaining unsupported blocks execute via `x86_interp` (or the 32-byte
  `FastOp` block arena / `34` `fast_loops` kernels / `PORT_INTERP_ARM64`).
- **Key AOT/JIT/interpreter flags, env vars & helper scripts:**
  - `--aot-opt` / `PORT_AOT_OPT=1` — opt-in Phase 3 optimizing region and counted-loop AOT
    translator (default off; bundled `--aot-opt` `.aot` files are auto-loaded even when
    `PORT_AOT_OPT` is unset).
  - `--aot-lse2` / `--no-aot-lse2` / `PORT_AOT_LSE2=1|0` — LSE2 TSO AOT codegen (default **on** on
    `LSE2 + LRCPC2` hosts; off for `--emit-static-o`).
  - `PORT_JIT_LSE2=1|0` — LSE2 TSO runtime JIT codegen with lock-free `MAP_JIT` 16 B self-patching
    exact-TSO islands on misaligned traps (default **on** on `LSE2 + LRCPC2` hosts with
    `port_signals` installed).
  - `PORT_FAST_THUNKS` — default on (unless `-v`/`--verbose`); enables **`30`** zero-spill inline
    ARM64 `APFT` pinned fast thunks (`kernel32`/`ntdll` synchronization, TLS/TEB, and clock helpers
    plus `7` FP CRT ops: `ceil`, `ceilf`, `_isnan`, `floorf`, `fmaxf`, `fminf`, `roundf`; backed by
    the embedded PIC `APFT` table in static AOT bank 0 under `--aot-only`).
  - `PORT_INTERP_LOOPS` — default off; opt-in (`=1`) data-only `FastOp` loop kernel optimizer in
    `x86-exec` (`34` `fast_loops` kernels).
  - `PORT_AOT=0|1|2` — `0` disables `.aot` loading, `1` loads cached `.aot` files, `2` loads and
    enables background-worker AOT mode (use `--aot-only` / `PORT_AOT_ONLY=1` for AOT + interp only).
  - `tools/gen_blood_codegen_hash.py` (`python3 -B ... --check`) — regenerates/verifies the 128-bit
    SHA-256 codegen digest in `blood/packages/x86-aot-cache/codegen_digest.blood` (`67` files).
  - `tools/gen_blood_ordinals.py` (`python3 -B ... --check`) — regenerates/verifies deterministic
    fixed-ordinal maps for `12` target Win32 DLLs (`gdiplus`, `oleaut32`, `comctl32`, `shlwapi`,
    `shell32`, `ole32`, `uxtheme`, `msi`, `ws2_32`, `user32`, `gdi32`, `advapi32`; `4` generated
    `ordinals_data.blood` files + `2` verified `dispatch.blood` tables), binding only already
    implemented named exports.
  - `tools/gen_blood_dll_tables.py` (`python3 -B ... --check`) — regenerates/verifies
    `blood/packages/port-dll-tables/{versioned_forwards_data,wine12_exports_data}.blood` from
    `blood/data/versioned_forwards.tsv` (`7,916` rows, `59` DLLs) and `db/wine12_exports.tsv`
    (`4,585` rows, `96` DLLs).
  - `tools/blood_guest_corpus.py` — standalone stdlib-only runner for Rust's headless Win64 guest
    corpus suites (`os`, `stubs`, `abi`, `wine`, `gpu`, `e2e`) against Blood's `port-runner`
    (forwards `PORT_AOT_OPT` through `PASSTHROUGH_ENV_KEYS`).

### `port-runner` windowing, GPU smoke & guest corpora status

All **210** non-base leaf `win32-*` packages are wired into `port-runner` (`118` direct + `92` via
the 4 Stage 2 `staticlib` wave shards; `0` omitted). **`win32-window`**
(AppKit `native/window_appkit.m`, 0 DLL exports) is enabled lazily only when `--window` or
`PORT_HEADLESS=0` is passed; headless mode is the default and invokes zero `WindowAppkitFfi` calls
at runtime (`RunnerDxgiSurfaceHook` and `RunnerVulkanSurfaceHook` fall back to headless surfaces,
and `win32-d3d9` receives `std.sys.Env.Empty` and `sm13_metal.Sm13ArtifactStore.Unavailable`). A
real `x86_64-windows-gnu` smoke guest calling `CreateDXGIFactory1` + `EnumAdapters1`,
`D3D12CreateDevice` (`12_0`), `D3D11CreateDevice` (`0xb100`), `vkEnumerateInstanceVersion`
(`0x403000`), `Direct3DCreate9(32)`, and `glGetError()` passed with `0` failures in both
`InterpOnly` (`0.05s`) and `--jit` (`0.06s`) on live Metal 4 hardware, and a 29-check VFS-backed
CRT file I/O guest (including traversal rejection) passed in both `InterpOnly` and `--jit`
(`0.01s`).

**Unmodified `crates/port-loader/tests/os_guests/*.c` (`10 / 10` passing)** — compiled with
`zig cc -target x86_64-windows-gnu -O2 -Wall -Wextra` (`0` static unresolved imports on all 10
guests after exposing `kernel32`/`kernelbase!__C_specific_handler`; 100% `InterpOnly` / `--jit`
parity with `0` diffs):

| Guest | `InterpOnly` `rc` (time) | `--jit` `rc` (time) | Result |
|---|---|---|---|
| `process_crt` | `0` (`0.01s`) | `0` (`0.02s`) | `PASS process_crt` |
| `system_time` | `0` (`0.05s`) | `0` (`0.05s`) | `PASS system_time` |
| `messages_security` | `0` (`0.01s`) | `0` (`0.02s`) | `PASS messages_security` |
| `winsock_msg` | `0` (`0.01s`) | `0` (`0.02s`) | `PASS winsock_msg` |
| `sync_timer` | `0` (`0.03s`) | `0` (`0.03s`) | `PASS sync_timer` |
| `memory_file` | `0` (`0.02s`) | `0` (`0.02s`) | `PASS memory_file` |
| `threadpool` | `0` (`0.07s`) | `0` (`0.07s`) | `PASS threadpool` |
| `module` | `0` (`0.03s`) | `0` (`0.04s`) | `PASS module` |
| `win32_bindings` | `0` (`0.02s`) | `0` (`0.02s`) | `PASS win32_bindings` |
| `win32_services` | `0` (`0.02s`) | `0` (`0.02s`) | `PASS win32_services` |

Through `tools/blood_guest_corpus.py` (release `port-runner`, `ulimit -s 8176`, `342a0f3d9`), all
**`65 / 65`** unique non-Wine guest suites pass (**`114 / 114`** runs, `0` fail: `os` jit/aot
`24/24`, `abi` jit/aot `25/25`, `stubs` jit `1/1`, `gpu` jit `8/8`, `e2e` jit `7/7`), and the full
`1,651`-test `wine_guest_corpus` (`--suite wine --mode jit -j 32 --timeout 15`) passes
**`138 / 1,651`** (`1,513` fail, `0` skip, `0` compile_err, **`0` timeout**, **`0` `SIGSEGV`**,
**`0` `SIGBUS`**, **`0` `SIGABRT`**, **`0` `SIGILL`**, **`0` `SIGTRAP`**, **`0` `exit 125`**,
**`0` `exit 126`**). The `1,513` failures consist of `1,490` `exit 1` plus `23` Rust-parity
unhandled SEH `posix_exit_code`s under unbridged `*Host.Unavailable` (`17` `247`, `2` `166`, `2`
`228`, `1` `13`, `1` `99`); remaining failures are overwhelmingly unbridged `*Host.Unavailable`
leaf host hooks and optional behavioral parity (tracked in [`docs/TODOS.md`](../docs/TODOS.md)).
See [`docs/STATUS.md`](../docs/STATUS.md) for the live coverage breakdown, `342a0f3d9` Alan Wake 2
15s headless smoke, Wave G5 benchmark table, and explicit per-commit baselines.

---

## 4. Graphics & Shader Highlights

- **Backends & shims:** 4 Metal 4 GPU backends (`d3d12-*`, `vulkan-*`, `sm13-metal`, `opengl-metal`)
  paired with all 7 Win32 graphics shims (`win32-{dxgi,d3d10,d3d11,d3d12-com,d3d9,opengl32,vulkan}`).
- **`port-metal4`:** Backed against Metal 4 / MetalFX headers (with v4 DXR/mesh/VFT/IFT/offset
  selectors and explicit nil-fragment mesh PSO validation). Two honest notes:
  - `#13` `CounterHeap.pipeline_statistics` returns `Unavailable` (`ASPF_M4_ERR_UNSUPPORTED`):
    `MTL4CounterHeapType` only defines `Invalid` (`0`) and `Timestamp` (`1`).
  - Opt-in `PORT_DXR` (`RS_LOCAL_ROOT_SIGNATURE` / full `DispatchRays`) remains unimplemented/deferred.
- **`native-dxil`:** **`371 Ok / 21 Unsupported / 0 Invalid`** across the `392` tracked fixtures on
  live Metal 4 (`strict`, `unopt`, and `compat`; covering CS/VS/PS, wave/quad, AS/MS, DXR library,
  HS/DS, GS adjacency, ROV, `Texture2dMs`, and inline `RayQuery`).
- **Tier-1 `.metallib` cache:** Metal 4 exposes no runtime `MTLLibrary` export API; Tier-1
  `.metallib` caches are read-only at runtime (use `bundle-app --precompiled-shaders` for offline
  pre-bundling).
- **`spirv-msl`:** **`55`** supported `GLSL.std.450` ops (including `Radians`, `Degrees`, `NMin`,
  `NMax`, and `NClamp`), plus `OpImageGather`, `OpImageDrefGather`, and `OpMemoryBarrier`. On the
  Alan Wake 2 install (`48` PEs, `1,767` unique embedded shaders,
  `precompile-shaders --translate-only`): **`1,023`** `Ok` (`744` unsupported, `0` invalid/failed;
  `1.52s`) in `strict` and **`1,143`** `Ok` (`64.7%`, `624` unsupported, `0` invalid/failed;
  `1.55s`) in `compat` (`224 / 225` SPIR-V `Ok`; only `1` unstructured `OpBranchConditional`
  without `OpSelectionMerge` remains).
- **Live-Metal test gating:** live-Metal shader tests guard on `find_metal_compiler()` and
  `DXIL_REQUIRE_METAL=1`, so CLT-only hosts skip cleanly while Xcode hosts compile live with
  `xcrun -sdk macosx metal -std=metal4.0`.

---

## 5. Workflow & Store Rules

Run all workspace commands **from `blood/`** (the directory containing `workspace.blood`):

```sh
cd blood
export PATH="$HOME/.blood/toolchains/v0.0.21:$PATH"
blood check --all-errors
blood lint
blood test packages/<name>   # run per package/file (workspace-wide `blood test --list` still hangs in 0.0.21)
```

- **Never run `blood check`, `blood test`, or `blood load` inside a member directory**
  (`blood/packages/<name>`). Blood `0.0.21` writes `.blood/store-main/` into the current working
  directory instead of ascending to `blood/.blood/`, leaving a stray `<member>/.blood/` and causing
  cold recompiles. Scope a single package from `blood/` by path (`blood test packages/port-bytes`)
  or unique name (`blood test port_bytes` — prefer the path if a short name collides with a `std`
  method such as `sub`).
- **No concurrent cold `blood` commands against the same `.blood/` store.** Warm read-only checks
  succeed concurrently, but concurrent cold `check` / `test` runs abort with exit `2` (`source was
  superseded by a newer owner` / `superseded K2 test selection`), and `--store-branch` does not
  work for parallel tests. Give every parallel worker its own **git worktree**, or pass a distinct
  `--db /tmp/...` for parallel read-only runs (and `BLOOD_NO_VERDICT_CACHE=1` to bypass the verdict
  cache). (`BLOOD_DAEMON=1` serializes calls via a `slots=1` resident daemon if desired.)
- **Staging `port-runner` shards:** `blood check packages/port-runner` works without `prebuilt/`,
  while linking or testing `port-runner` requires staging `packages/port-runner/prebuilt/libwave*.a`
  via `../scripts/build_port_runner.sh --shards-only` (or `--test` / `--release`). Blood logs
  `test verdict cache disabled for packages/port-runner` because `libwave4.a` exceeds the
  `16,777,216 B` file limit.
- **Inner loop vs. finish gate:** iterate with `blood test`; finish with `blood check --all-errors`,
  `blood lint`, and `blood build` (for binaries/archives). Note `--frozen` fails if disk edits
  differ from the accepted store head.
- **Avoid test-name / function-name collisions:** `test "foo"` shares the enclosing namespace's
  symbol table with `fn foo` (`duplicate_definition`). Use descriptive multi-word test titles (e.g.
  `test "foo handles empty input"`).
- **Keep pure tests cacheable:** `str.clear()` demotes pure tests to uncacheable `HostEffectful`;
  use a fresh `let s: str = ""` or reuse `std.bytes.Bytes.clear()`. Put tests in sibling
  `*_tests.blood` files.
- **External `pkg/*` packages are not bundled offline.** `std-store` contains only `std`, `bind`,
  `cli`, and `ws` (offline signature indexes live under `~/.blood/default/share/skill/{std,pkg}.sig`).
  `blood pkg add <name>` fetches lazily from `anomalyco/blood` tag `v0.0.21` into
  `$XDG_CACHE_HOME/blood/pkgs` (default `~/.cache/blood/pkgs`). Note `core` is reserved
  (`blood_core` is the package name). Reuse `std.hash.{fnv1a, xxh64, crc32c}` and
  `std.compress.{deflate, gzip, zstd}` instead of rewriting them.

---

## 6. `package.blood` Templates

Blood has no `no_ffi` manifest field. A pure, sandboxed library sets `caps: []` and omits `ffi:`.

### Pure library (zero FFI, zero host capabilities)

```blood
Package {
    name: "ms_cfb"
    version: "0.1.0"
    src: "."
    caps: []
    deps: [
        Dep { name: "port_bytes" }
    ]
}
```

### FFI library (libc, `@indirect` JIT, companion `.c`/`.m`/`.S`, frameworks)

```blood
Package {
    name: "port_guest_mem"
    version: "0.1.0"
    src: "."
    deps: [
        Dep { name: "port_bytes" }
    ]
    ffi: Ffi {
        symbols: [
            "mmap"
            "munmap"
            "mprotect"
            "pthread_jit_write_protect_np"
            "sys_icache_invalidate"
            "@indirect"
            "aspf_mem_*"
        ]
        common: Link {
            include_dirs: ["native"]
        }
        macos: Link {
            c_sources: ["native/guest_mem.c", "native/arm64_trampoline.S"]
            c_flags: ["-O2", "-std=c11", "-Wall", "-Wextra"]
        }
    }
}
```

- Relative `.Path { path: "../port-bytes" }` and omitted-`source` `Dep { name: "port_bytes" }` both
  work inside `workspace.blood`; `.Path` outside a workspace is rejected.
- `Ffi {}` alone is sufficient when a package only uses `std.os.Libc`.
- Custom `extern service`s are **not** auto-wired by `needs { ... }` on `main()`; always wire them
  explicitly with `provide { MyService } { ... }` inside `main()` and `test` blocks.
- Keep native source paths inside the package directory (`c_flags` / `c_sources` reject `../` paths
  escaping the package root). Place companion C, ObjC, and ARM64 ASM shims inside each owning FFI
  package's `blood/packages/<name>/native/` directory, and expose shared shims through a dedicated
  FFI package that other packages depend on.

### Consumer of an FFI package (app or library)

Even for a **local workspace member**, any package that calls into an FFI member must set
`allow_ffi: true` on its `Dep` (it does **not** need its own `ffi:` field to `provide` the
dependency's `extern service` or build an executable — **while it remains a workspace root**).

- **Non-root FFI-consuming workspace members:** once **any** other workspace member lists `P` in
  `deps`, Blood `0.0.21` stops treating `P` as a root; if `P`'s tests `provide` a dependency's
  `extern service` (e.g. `port_guest_mem.GuestMemSys`), `P` must also declare
  `ffi: Ffi { symbols: [] }` (keeps `caps: []`, zero C symbols, zero `libs`/`frameworks`,
  `--emit staticlib`-safe; `test_caps: [.Ffi]` is invalid) **and** be reachable from a workspace
  root via transitive `Dep { ..., allow_ffi: true }` edges (set `allow_ffi: true` on every
  dependent's `Dep` to `P`).
- **`pub bundle` aliases:** shared service bundles are declared via `pub bundle` — notably
  `win32_com_shell.BcryptRngSys` (`win32-com-shell/bcrypt.blood`) and `metal_core.GpuSys`
  (`metal-core/lib.blood`, re-exported with the same name by `d3d12-resources`, `vulkan-resources`,
  `sm13-metal`, and `opengl-metal`; plus `win32_abi_core.RuntimeHooks`/`RuntimeHooksNoop`,
  `win32_kernel32.Kernel32Hooks`/`Kernel32HooksDefault`, and `port_runner.RunnerHostServices`).
  Providing both `win32_com_shell.BcryptRngSys` and `win32_bcrypt.BcryptAppleFfi` in the same scope
  fails with `ambiguous_provider` (e.g. `port-runner` replaces `BcryptRngSys` with
  `win32_bcrypt.BcryptAppleFfi`).

```blood
Package {
    name: "port-runner"
    version: "0.2.0"
    entry: "port_runner.main"
    deps: [
        Dep { name: "port_bytes" }
        Dep { name: "x86_exec", allow_ffi: true }
    ]
}
```

---

## 7. Verified Blood `0.0.21` Systems & FFI Rules

1. **Unaligned `Ptr` UB hazard:** `std.ffi.Ptr.read<T>` and `std.ffi.MutPtr.write<T>` emit
   **naturally aligned** LLVM loads/stores (`align 2`, `align 4`, `align 8`), even though ARM64
   hardware and `blood test --ubsan` may pass silently. On unaligned x86-64 guest addresses that is
   LLVM UB under `-O3` (and `Ptr.read(0)` traps `requires_violation` with exit `101`).
   - For slices, use **`port_bytes`** (or `std.bytes.load_*_le` / `store_*_le_slice`, verified `align 1`).
   - For raw `u64` guest pointers, use `port_guest_mem` (C `memcpy` helpers, `align 1`).
   - Use `@ptr data: [u8]` on an `extern service` op to pass a single `const uint8_t *` (without
     `@ptr`, `[T]` passes `(ptr, size_t)`).

2. **Nested `provide` for `@indirect`:** An `extern service` containing `@indirect` operations
   requires `std.Unsafe` in an **enclosing** `provide` block — combining both in one `provide` fails
   with a misleading `service_wiring` error:
   ```blood
   provide { std.Unsafe } {
       provide { SysMem } {
           // SysMem.call_u64_u64(jit_ptr, 41)
       }
   }
   ```
   List `"@indirect"` literally in `ffi.symbols` (no `*` wildcard covers it). `@export` functions
   cannot declare `needs` on an `@indirect` service; `provide` it inside the `@export` body instead.

3. **Objective-C (`@objc` / `@objc_class`):**
   - Opaque handle structs passed to `@objc` or returned as `Option<Id>` **must** keep their pointer
     field private (`@repr(transparent) @derive(Copy) pub struct Id { priv raw: u64 }`, or use
     `pkg/objc`'s `Id<T>`/`Retained<T>`). A `pub raw: u64` passes `check` and fails lowering with
     `[lower] unsupported effects`.
   - Using `@objc` alone omits `__DATA_CONST,__objc_imageinfo`, causing `dyld` to skip selector
     fixups (`NSForwarding` `SIGABRT`). Always either depend on `pkg/objc` (wiring `objc.TryRuntime`)
     or include at least one `.m` source file in `c_sources`.

4. **`@export` dead-stripping:** In `blood test` and `--emit exe`, `@export("sym")` functions
   unreferenced from Blood are dead-stripped, causing undefined-symbol link errors when referenced
   from companion `.c` code. Anchor them via `@c_symbol("sym")` in an `extern service`.
   (`--emit staticlib` and `--emit cdylib` automatically root all `@export`s.)

5. **`staticlib` / `cdylib` incremental builds (linking into Rust or C):**
   - Always pass a **unique `--rt-prefix <name>`** (no trailing `_`, matches
     `[A-Za-z][A-Za-z0-9_]{0,31}`) to `blood build <pkg> --emit staticlib --emit-header <out.h> -o lib<name>.a`.
     Without `--rt-prefix`, linking two Blood archives fails with duplicate internal symbols; with
     distinct prefixes, Blood prelinks a single `prelink.o` exposing only `@export` functions and
     the 5 `<prefix>_*` runtime hooks.
   - `staticlib` **refuses** any `Link` block containing `libs`, `lib_dirs`, `frameworks`, or
     `ld_flags`. Omit those from the `staticlib` package manifest (`.c`/`.m`/`.S` `c_sources` and
     `c_flags` still compile into `.a`) and pass `-l` / `-framework` flags from Cargo `build.rs` or
     `clang` — or emit `--emit cdylib` (which allows `frameworks` and hides the runtime).
   - When linking from Rust (`rustc` / `cargo`), set `MACOSX_DEPLOYMENT_TARGET=15.0` to match
     Blood's deployment target.
   - For long-lived foreign threads calling into a Blood library, call `<prefix>_thread_enter()`
     (returns `i32`) on entry and `<prefix>_thread_leave()` on exit so thread-local arenas are
     released cleanly.

6. **`Ffi` platform keys & flag allowlists:**
   - `Ffi` accepts only `common`, `macos`, `linux`, and `windows` (**no `ios` or `darwin` field**).
     Put shared Apple settings under `macos:` and split macOS-only code (e.g. AppKit) into separate
     packages.
   - `Link.c_sources` accepts `.c`, `.m`, `.mm`, `.cpp`, `.S`, and `.s` (C++ stdlib needs
     `libs: ["c++"]`).
   - Allowed `c_flags` include `-O*`, `-g`, `-std=c11`/`c23`/`c++20`, `-fobjc-arc`, `-fPIC`, `-Wall`,
     `-Wextra`, `-Wno-*`, `-D*`, `-U*`, `-I*`, `-pthread`. Rejected: `-fno-exceptions`, `-fno-rtti`,
     `-fvisibility=hidden`, `-march=*`, `-mcpu=*`, `-mmacosx-version-min=*`, `-Xclang`, `-x`,
     `-isystem`.
   - Allowed `ld_flags` include `-pthread`, `-L<dir>`, `-Wl,-rpath,<dir>`. Rejected: `-lm` (use
     `libs`), `-framework` (use `frameworks`), `-ObjC`, `-Wl,-dead_strip`,
     `-Wl,-undefined,dynamic_lookup`, `-Wl,-exported_symbols_list,...`.

7. **Security rule (TLS & cryptography):** Blood `0.0.21` warns that `pkg/tls`, `std.crypto`,
   BLAKE3 in `std.hash`, and `pkg/{bls,jwt,kzg,merkle,secp256k1}` are **unaudited — never use them
   for Schannel, certificate validation, or any production cryptography**. Back crypto/hashing/TLS
   with Apple `libSystem` (`CommonCrypto`, `arc4random_buf`) and `Security.framework` /
   `Network.framework`.

8. **Missing language features & companion shims (`blood/packages/<name>/native/`):**
   Blood `0.0.21` does **not** have inline `asm!`, `extern "win64"`, `@repr(C, packed)`
   (`@repr(C, nopad)` only asserts zero padding during lowering and does **not** pack), `offset_of`,
   `u128`/`i128` primitives (use `pkg/uint` or `std.u64.Wide`), `Atomic.fetch_xor` (use a CAS loop
   or `port_guest_mem`), mutable `static`/`global`/`thread_local`, `const Atomic`, or detached OS
   threads (`scope`/`fork` are strictly scoped).
   - Keep ARM64 trampolines, Win64↔AAPCS64 thunks, `CONTEXT`/SEH capture, `cntvct_el0`, signal-safe
     glue (`@c_fn("sym", signal_safe: true)` + `@c_symbol`), `_Thread_local` / `pthread_key_*`
     slots, `pthread_create` guest threads, and thin Metal 4 / AppKit / CoreAudio / HID /
     VideoToolbox bridges in small companion `.c`/`.m`/`.S` files under `native/` (named
     `aspf_<area>_*` to avoid symbol collisions).
   - Use `@overflow(wrap)` on functions doing wrapping arithmetic or masked shifts (division by zero
     and `MIN / -1` still trap).

---

## 8. Runtime Invariants & Reserved Allocations

### Security & boundary gates (`scripts/audit_repo_hygiene.sh`, `[1/10]`–`[10/10]`)

- `[1/10]`–`[6/10]`: zero submodules/gitlinks, `third_party/` untracked, `db/*.tsv` LFS policy, Rust
  crate boundaries, zero tracked game binaries/assets/captures, zero personal machine paths or
  Steam64 IDs, zero new Rust stubs beyond `db/stub_inventory.tsv`.
- `[7/10]`: optional `cargo opsdb -- doctor` (pass `--doctor`).
- `[8/10]`: zero non-comment `port_metal4`, `Metal`, `MetalFX`, or `objc2` references in
  `blood/packages/win32-*/package.blood` (also verified `0` across non-test, non-comment
  `blood/packages/win32-*/` sources).
- `[9/10]`: unique top-byte handle tags across `blood/packages/win32-*/` (excluding `0x00` and
  `0xFF`, allowing a single package to subdivide its own exclusive top byte via distinct 32-bit
  prefixes, and whitelisting the intentional `win32-window` `0x57` alias below).
- `[10/10]`: scans `blood/packages/` (skipping `.blood/`) for `LGPL`, `LGPL-2.1`,
  `Wine project authors`, `CodeWeavers`, and `Julliard` headers. Rejects `SPDX-License-Identifier:
  GPL-` everywhere; outside `blood/packages/win32-*/`, allows only the 6 `port-manifest` files
  listed under [§11 Licensing](#11-licensing), negated clean-room disclaimer comments, and the
  exact license filename literals in `port-factory` / `factory-bundle`; inside
  `blood/packages/win32-*/`, permits `LGPL-2.1-or-later` ports when the first 20 lines include both
  `// SPDX-License-Identifier: LGPL-2.1-or-later` and an explicit upstream copyright/origin comment
  (`2,940` files at `342a0f3d9`).
- **Additional audited invariants (last audited across `137` non-test, non-comment `.blood` packages at `134cc2259`; W2–W5 additions stay covered by `scripts/audit_repo_hygiene.sh` `[1/10]`–`[10/10]`):**
  zero `pkg/tls` imports, zero `std.crypto` references in `win32-*/`, `port-runner`, or
  `d3d12-replay` (`9` offline SHA-256/SHA-1 digest calls remain in `port-factory` and
  `port-loader-diag/pspc_sdk.blood`; runtime crypto uses Apple `libSystem`
  `CommonCrypto`/`arc4random_buf` and `Security.framework`), licensing per
  [§11 Licensing](#11-licensing), strict W^X (`PROT_RWX = 7` is defined only as a constant in
  `port-guest-mem/lib.blood:28`, and `VM_PROT_RWX = 7` in `factory-bundle/static_aot.blood:87` is
  used solely in `MH_OBJECT` `LC_SEGMENT_64` header fields — never passed to `mmap`/`mprotect`),
  and unaligned `port_guest_mem` access only (zero `Ptr.read` / `MutPtr.write` calls).

### Fast `_Thread_local` slots (`port_guest_mem`, `0..31`)

| Slot | Owner | Constant | Purpose |
|---:|---|---|---|
| `0` | `win32-rt-base` *(read-only in `x86-exec`)* | `TLS_SLOT_TEB` | Current thread's Win64 TEB VA (`0` = unset) |
| `1` | `x86-exec` *(shared w/ `win32-rt-base`, `x86-eh`)* | `TLS_SLOT_CUR_CPU` | 16-byte-aligned active `x86_cpu.Cpu` VA (`0x390` B; `0` = none) |
| `2` | `x86-exec` *(shared w/ `win32-rt-base`, `x86-eh`)* | `TLS_SLOT_CALL_CTX` | 16-byte-aligned active `CallCtx` VA (`0` = none) |
| `3` | `win32-rt-base` *(exported by `x86-exec` for coordination)* | `TLS_SLOT_LAST_ERROR` | Win32 `GetLastError` value |
| `4` | `x86-exec` | `TLS_SLOT_CALL_DEPTH` | Active `call_guest*` nesting depth (`0` = idle) |
| `5` | `x86-exec` | `TLS_SLOT_CALL_ARENA` | Base VA of thread's `CallSlot` scratch arena (`0` = none) |
| `6` | `x86-exec` | `TLS_SLOT_CALL_ARENA_CAP` | Slot capacity of `TLS_SLOT_CALL_ARENA` (`0` = none) |
| `7` | `x86-exec` | `TLS_SLOT_RESERVED_7` | Reserved (`x86-exec` JIT/lstack state; currently untouched) |
| `8` | `x86-eh` | `TLS_SLOT_EH_CHAIN` | Head VA of intrusive `EhLink` chain (`CallCtx::eh_top`) |
| `9` | `x86-eh` | `TLS_SLOT_ANCHOR_HEAD` | Head VA of active `AnchorNode` chain |
| `10` | `x86-eh` | `TLS_SLOT_FH4_STATE_OVERRIDE` | MSVC FH4 state override (`0` = none / `-2`; else `state + 2`) |
| `11` | *unallocated* | — | Free |
| `12` | `port-signals` | `TLS_SLOT_SIG_TRAP` | Head VA of active 16-byte-aligned `GuardTrap` chain |
| `13..15` | *unallocated* | — | Free *(slot `13` kept free alongside `port-signals`)* |
| `16` | `metal-core` | `TLS_SLOT_ARCHIVE_ONLY` | `metal_core.pipeline.run_archive_only` flag (`0` / `1`) |
| `17..31` | *unallocated* | — | Free |

### Process-global atomic slots (`port_guest_mem`, `0..63`)

| Slot | Owner | Constant | Purpose |
|---:|---|---|---|
| `0..7` | *unallocated* | — | Free |
| `8` | `x86-exec` | `GLOBAL_SLOT_VA_GEN` | Monotonic dispatch/hook invalidation generation |
| `9` | `x86-exec` | `GLOBAL_SLOT_CODE_GEN` | Monotonic code-patch invalidation generation |
| `10` | `x86-exec` | `GLOBAL_SLOT_EXEC_MODE_OVERRIDE` | Mode override (`0` unset, `1` `InterpOnly`, `2` `JitWithFallback`, `3` `AotOnly`) |
| `11` | `x86-exec` | `GLOBAL_SLOT_RESERVED_11` | Reserved (JIT/AOT directory handle) |
| `12` | `port-signals` | `GLOBAL_SLOT_SIG_STATE` | VA of immutable (`PROT_READ`) `SignalState` record |
| `13` | `port-signals` | `GLOBAL_SLOT_SIG_LIFECYCLE` | Signal installation lifecycle mask (bit `0` lock + installed mask) |
| `14..15` | *unallocated* | — | Free |
| `16` | `metal-core` | `SLOT_DEVICE_STATE` | `Device` singleton state (`0` uninit, `1` init, `2` none, `3` ready) |
| `17` | `metal-core` | `SLOT_DEVICE_BOX` | `Shared<DeviceState>` handle |
| `18` | `metal-core` | `SLOT_DEVICE_META` | `Shared<DeviceMeta>` handle |
| `19` | `metal-core` | `SLOT_RES_GLOBALS` | `Shared<ResidencyGlobals>` handle |
| `20` | `metal-core` | `SLOT_VRAM_OVERRIDE` | `PORT_VRAM_MB` / `AW2_VRAM_MB` cache (`0` uninit, `1` none, `>=2` `mb+2`) |
| `21` | `metal-core` | `SLOT_EVENT_EPOCH_ADDR` | `Shared<port_metal4.AtomicSlot>` (`ANY_EVENT_COMPLETED_EPOCH`) |
| `22` | `metal-core` | `SLOT_SHARED_LISTENER` | `Shared<port_metal4.SharedEventListener>` handle |
| `23` | `metal-core` | `SLOT_SYNC_RETIRED` | Reserved (retired `AtomicSlot` pool; now ARC-managed) |
| `24` | `metal-core` | `SLOT_UPLOAD_POOL` | `Shared<Mutex<ChunkPool>>` handle |
| `25` | `metal-core` | `SLOT_LIFECYCLE_STATE` | `Shared<LifecycleState>` handle |
| `26` | `metal-core` | `SLOT_LIFECYCLE_INFLIGHT_ADDR` | `Shared<port_metal4.AtomicSlot>` in-flight commit count |
| `27` | `metal-core` | `SLOT_LIFECYCLE_SEM` | `Shared<port_metal4.Semaphore>` drain-wakeup semaphore |
| `28` | `metal-core` | `SLOT_M41_CACHE` | Bit-packed `PORT_METAL41*` / `PORT_SHADER_PROFILE` env cache |
| `29` | `metal-core` | `SLOT_GPUCAPTURE` | `Shared<GpuCaptureGlobals>` handle |
| `30` | `metal-core` | `SLOT_PIPELINE` | `Shared<PipelineGlobals>` handle |
| `31` | `metal-core` | `SLOT_RECIPES` | `Shared<RecipesGlobals>` handle |
| `32..35` | *unallocated* | — | Free |
| `36` | `opengl-metal` | `GLOBAL_SLOT_POOL` | Singleton `ResourcePool` handle |
| `37..39` | *unallocated* | — | Free |
| `40` | `sm13-metal` | `GLOBAL_SLOT_SM13` | Singleton `sm13_metal` state handle |
| `41..63` | *unallocated* | — | Free |

### Synthetic dispatch VA bands (`port-runner`)

Reserved non-guest range: `[0xFFFF_4000_0000_0000, 0xFFFF_5900_0000_0000)` (`BAND_STRIDE = 16`,
`bands.blood` + `ext_bands.blood`, `0` overlaps):

- **Core 8 bands (4 GiB spacing):** `0xFFFF_5700_0000_0000` (`win32-ntdll`), `0xFFFF_5701_0000_0000`
  (`win32-kernel32`), `0xFFFF_5702_0000_0000` (`win32-crt`), `0xFFFF_5703_0000_0000` (`win32-winmm`),
  `0xFFFF_5704_0000_0000` (`win32-user-gdi-advapi`), `0xFFFF_5705_0000_0000` (`win32-ws2`),
  `0xFFFF_5706_0000_0000` (`win32-registry`), `0xFFFF_5707_0000_0000` (`win32-com-shell`).
- **Trap sentinel:** `TRAP_HANDLER_VA = 0xFFFF_57FF_0000_0000`.
- **Extended 40 bands (unique top 40 bits, `>= 16 MiB` apart, ASCII-mnemonic prefixes; `28` prior + `12` Wave W1):**
  `0xFFFF_4155_4400_0000` (`win32-audio`), `0xFFFF_4243_5200_0000` (`win32-bcrypt`),
  `0xFFFF_4249_4B00_0000` (`win32-bink2`), `0xFFFF_4333_3200_0000` (`win32-crypt32`),
  `0xFFFF_4341_4200_0000` (`win32-cabinet`), `0xFFFF_434F_4E00_0000` (`win32-concrt`, plus slab
  `META_THUNK`s), `0xFFFF_4352_4400_0000` (`win32-crtdll`), `0xFFFF_4352_5800_0000`
  (`win32-crypt-extra`), `0xFFFF_4432_4400_0000` (`win32-d2d`), `0xFFFF_4433_4300_0000`
  (`win32-d3dcompiler`), `0xFFFF_4433_5800_0000` (`win32-d3dx`), `0xFFFF_4442_4700_0000`
  (`win32-dbghelp-imm`), `0xFFFF_4449_3800_0000` (`win32-dinput`), `0xFFFF_4453_4E00_0000`
  (`win32-dsound`), `0xFFFF_454F_5300_0000` (`win32-eos`), `0xFFFF_4744_5000_0000`
  (`win32-gdiplus`), `0xFFFF_4750_5600_0000` (`win32-gpu-vendor`), `0xFFFF_4D45_5800_0000`
  (`win32-media-extra`), `0xFFFF_4D46_5000_0000` (`win32-mf`), `0xFFFF_4D53_4600_0000`
  (`win32-msvcp-facets`, `VTHUNK_BASE` `0xFFFF_4D53_4601_0000`), `0xFFFF_4D53_4700_0000`
  (`win32-msvcp-legacy`, `THUNK_BASE` `0xFFFF_4D53_4701_0000`, `VERSIONED_BASE`
  `0xFFFF_4D53_4702_0000`, plus slab `META_THUNK`s), `0xFFFF_4D53_4900_0000` (`win32-msi`),
  `0xFFFF_4D53_4C00_0000` (`win32-msvcp-locale`, `VTHUNK_BASE` `0xFFFF_4D53_4C10_0000`,
  `HELPER_CB_BASE` `0xFFFF_4D53_4C20_0000`), `0xFFFF_4D53_5200_0000` (`win32-msvcrt-ext`),
  `0xFFFF_4D53_5300_0000` (`win32-msvcp-streams`, `THUNK_BASE` `0xFFFF_4D53_5310_0000`, plus slab
  `META_THUNK`s), `0xFFFF_4D53_5400_0000` (`win32-msvcp-tables`, plus slab `META_THUNK`s),
  `0xFFFF_4D53_5600_0000` (`win32-msvcp`), `0xFFFF_4E45_5400_0000` (`win32-net`),
  `0xFFFF_5345_5400_0000` (`win32-setupapi`), `0xFFFF_5348_4D00_0000` (`win32-shell-misc`),
  `0xFFFF_5354_4D00_0000` (`win32-steam`), `0xFFFF_5359_4D00_0000` (`win32-system-misc`),
  `0xFFFF_5543_4900_0000` (`win32-ucrt-io`), `0xFFFF_5543_5300_0000` (`win32-ucrt-sys`),
  `0xFFFF_554E_4900_0000` (`win32-unicows`), `0xFFFF_5643_4D00_0000` (`win32-vcomp`),
  `0xFFFF_564B_5700_0000` (`win32-winevulkan`, forwards-only to `vulkan-1.dll`),
  `0xFFFF_574C_4400_0000` (`win32-wldap32`), `0xFFFF_5841_3200_0000` (`win32-xaudio2`),
  `0xFFFF_5849_4E00_0000` (`win32-input`).
- **W2–W5 16 MiB slots (`0xFFFF_4000_XX00_0000`):** `43` direct Wave W2 (incl. `0x70..0x71`) +
  `13` direct Wave W3 (`0x30..0x3C`) + `6` direct Wave W4/W5 (`0x6B..0x6C`, `0x9E`, `0xA1..0xA3`) +
  `92` sharded Wave W4/W5 across `win32-wave4` (`0x50..0x6A`), `win32-wave5a` (`0x72..0x87`),
  `win32-wave5b` (`0x88..0x9C`), and `win32-wave5c` (`0x9D..0xB6` excl. bcrypt/zlib).
- **7 GPU shim bands (unique top 40 bits, `>= 16 MiB` apart):**
  `0xFFFF_4431_3000_0000` (`win32-d3d10`), `0xFFFF_4431_3100_0000` (`win32-d3d11`),
  `0xFFFF_4433_3900_0000` (`win32-d3d9`), `0xFFFF_4433_4400_0000` (`win32-d3d12-com`),
  `0xFFFF_4F50_4700_0000` (`win32-opengl32`), `0xFFFF_564B_3100_0000` (`win32-vulkan`),
  `0xFFFF_5744_5800_0000` (`win32-dxgi`).

### Top-byte handle tags (`<< 56`, `blood/packages/win32-*/`)

All 55 tag constants checked by `scripts/audit_repo_hygiene.sh` `[9/10]` (`54` primary + `1`
intentional `ASPF_WIN_TAG_WINDOW` alias; `52` distinct non-zero top bytes, `0` collisions; `0x00` is
untagged kernel/`SOCKET` handles and `0xFF` is excluded; `0x39` `'9'` is reserved in `port-runner`
as `THREAD_HANDLE_TAG`):

| Top byte | ASCII | Package | Constant(s) |
|---:|:---:|---|---|
| `0x10` | — | `win32-bcrypt` | `BC_TAG_HASH` (`0x1ULL << 60`, `native/bcrypt_apple.c`) |
| `0x20` | — | `win32-bcrypt` | `BC_TAG_CIPHER` (`0x2ULL << 60`, `native/bcrypt_apple.c`) |
| `0x30` | `'0'` | `win32-bcrypt` | `BC_TAG_RSA` (`0x3ULL << 60`, `native/bcrypt_apple.c`) |
| `0x31` | `'1'` | `win32-crypt-extra` | `HCRYPTPROV_TAG` |
| `0x32` | `'2'` | `win32-bink2` | `BINK_HANDLE_TAG` |
| `0x33` | `'3'` | `win32-crypt-extra` | `HCRYPTHASH_TAG` |
| `0x34` | `'4'` | `win32-crypt-extra` | `HCRYPTKEY_TAG` |
| `0x35` | `'5'` | `win32-crypt-extra` | `HASN1_TAG` |
| `0x36` | `'6'` | `win32-gdiplus` | `GDIPLUS_HANDLE_TAG` |
| `0x37` | `'7'` | `win32-media-extra` | `MEDIA_EXTRA_HANDLE_TAG` |
| `0x38` | `'8'` | `win32-kernel32` | `FIND_HANDLE_TAG` |
| `0x3A` | `':'` | `win32-user-gdi-advapi` | `HICON_HANDLE_TAG` |
| `0x41` | `'A'` | `win32-shell-misc` | `DPA_HANDLE_TAG` |
| `0x42` | `'B'` | `win32-cabinet` | `HFDI_STREAM_HANDLE_TAG` |
| `0x43` | `'C'` | `win32-crypt32` | `HCERTSTORE_TAG` |
| `0x44` | `'D'` | `win32-user-gdi-advapi` | `HDC_HANDLE_TAG` |
| `0x45` | `'E'` | `win32-system-misc` | `WNET_ENUM_HANDLE_TAG` |
| `0x46` | `'F'` | `win32-cabinet` | `HFDI_HANDLE_TAG` |
| `0x47` | `'G'` | `win32-opengl32` | `HGLRC_HANDLE_TAG` |
| `0x48` | `'H'` | `win32-input` | `HID_DEVICE_HANDLE_TAG` |
| `0x49` | `'I'` | `win32-setupapi` | `HINF_HANDLE_TAG` |
| `0x4A` | `'J'` | `win32-gpu-vendor` | `DS_EVENT_HANDLE_TAG` |
| `0x4B` | `'K'` | `win32-crypt32` | `HCERTCHAIN_TAG` |
| `0x4C` | `'L'` | `win32-shell-misc` | `IMAGELIST_HANDLE_TAG` |
| `0x4D` | `'M'` | `win32-dbghelp-imm` | `HIMC_HANDLE_TAG` |
| `0x4E` | `'N'` | `win32-net` | `HINTERNET_TAG` |
| `0x4F` | `'O'` | `win32-dbghelp-imm` | `POWER_NOTIFY_HANDLE_TAG` |
| `0x50` | `'P'` | `win32-input` | `HID_PREPARSED_HANDLE_TAG` |
| `0x51` | `'Q'` | `win32-kernel32` | `TP_HANDLE_TAG` |
| `0x52` | `'R'` | `win32-registry` | `HKEY_TAG` |
| `0x53` | `'S'` | `win32-setupapi` | `HDEVINFO_HANDLE_TAG` |
| `0x54` | `'T'` | `win32-user-gdi-advapi` | `TOKEN_HANDLE_TAG` |
| `0x55` | `'U'` | `win32-user-gdi-advapi` | `HBITMAP_HANDLE_TAG` |
| `0x56` | `'V'` | `win32-vcomp` | Subdivided by 32-bit ASCII prefix: `CRITSEC_TOKEN_TAG` (`0x5643_4353_0000_0000`, `"VCCS"`), `LOCK_TOKEN_TAG` (`0x5643_4C4B_0000_0000`, `"VCLK"`), `NEST_LOCK_TOKEN_TAG` (`0x5643_4E4C_0000_0000`, `"VCNL"`) |
| `0x57` | `'W'` | `win32-user-gdi-advapi` | `HWND_HANDLE_TAG` *(intentional cross-package alias: `win32-window/native/window_appkit.m` `ASPF_WIN_TAG_WINDOW = 0x5700000000000000ULL`)* |
| `0x58` | `'X'` | `win32-shell-misc` | `THEME_HANDLE_TAG` |
| `0x59` | `'Y'` | `win32-kernel32` | `FILE_MAP_HANDLE_TAG` |
| `0x5A` | `'Z'` | `win32-kernel32` | `HGLOBAL_HANDLE_TAG` |
| `0x62` | `'b'` | `win32-user-gdi-advapi` | `HBRUSH_HANDLE_TAG` |
| `0x63` | `'c'` | `win32-crypt-extra` | `HSSPI_CRED_TAG` |
| `0x64` | `'d'` | `win32-dxgi` | `DXGI_WAITABLE_HANDLE_TAG` |
| `0x65` | `'e'` | `win32-crypt32` | `HCERTENGINE_TAG` |
| `0x6B` | `'k'` | `win32-kernel32` | `K32_EXT_HANDLE_TAG` |
| `0x6C` | `'l'` | `win32-wldap32` | `LDAP_HANDLE_TAG` |
| `0x6D` | `'m'` | `win32-crypt32` | `HCRYPTMSG_TAG` |
| `0x6F` | `'o'` | `win32-eos` | `EOS_HANDLE_TAG` |
| `0x70` | `'p'` | `win32-user-gdi-advapi` | `HPEN_HANDLE_TAG` |
| `0x72` | `'r'` | `win32-user-gdi-advapi` | `HRAWINPUT_HANDLE_TAG` |
| `0x73` | `'s'` | `win32-steam` | `STEAM_LIB_HANDLE_TAG` |
| `0x77` | `'w'` | `win32-ws2` | `WSA_EVENT_HANDLE_TAG` |
| `0x78` | `'x'` | `win32-crypt-extra` | `HSSPI_CTX_TAG` |
| `0x80` | — | `win32-ws2` | `WS2_TAG_OP` (`1ULL << 63`, `native/ws2_posix.c`) |

*(Note: in `port-runner`, `ExternalHandleHook.try_close` routes only `'T'`/`0x54` token handles so `CloseHandle` never touches `HDC`, `HKEY`, `HWND`, or `SOCKET`.)*

---

## 9. Known Caveats & Honest Notes

### Explicit hard limits

1. **Win32 scope vs. Rust `win32-rt`:** `blood/packages/win32-*/` permits `LGPL-2.1-or-later`
   Wine-derived ports (with per-file SPDX and upstream copyright/origin headers) alongside
   clean-room `MIT OR Apache-2.0` code. Live entry-point coverage reaches **`61,737 / 61,737`
   (`100.00%`)** of `db/win32_apis.tsv` `impl` across `625 / 625` DLLs (`61,714` named + `23`
   strictly ordinal-only), while behavioral parity still trails Rust because most W2–W5 leaf
   packages run against unbridged `*Host.Unavailable` (`138 / 1,651` `wine_guest_corpus` PASS).
2. **`blood 0.0.21` `staticlib` / `Ffi.ios` / `ld_flags`:** `blood 0.0.21` still lacks `Ffi.ios`,
   rejects `--emit staticlib` on packages with active `frameworks`/`libs` in `Link` blocks, and
   restricts `ld_flags`. Stage 2 `win32-wave{4,5a,5b,5c}` shards stay `staticlib`-safe (with the 6
   `libs`/`frameworks`-bearing W4/W5 packages kept direct in `port-runner`), while macOS static AOT
   uses signed `Contents/Frameworks/libaot_*.dylib` and `ios/PortHost` `staticlib` linking awaits a
   toolchain fix.
3. **Bespoke Alan Wake 2 decompilation target:** `games/alan-wake-2/crates/aw2-game` remains
   separate from universal `port-runner`.
4. **Unimplemented / deferred runtime APIs:** `d3dcompiler_47` `D3DCompile*`, opt-in `PORT_DXR`
   (`RS_LOCAL_ROOT_SIGNATURE` / full `DispatchRays`), binary `PORT_D3D12_TRACE` writer,
   `cubin`/PTX/framegen ML runtimes, and `CreateProcess{A,W}` (`port-runner` intentionally omits
   `.Process`).
5. **Read-only runtime Tier-1 `.metallib` cache:** Metal 4 exposes no runtime `MTLLibrary` export
   API; Tier-1 `.metallib` caches are read-only at runtime (`bundle-app --precompiled-shaders` for
   offline pre-bundling).
6. **Rust-crate-only `port-factory` commands & SDK list:** `port-factory` leaves `7`
   Rust-crate-only commands unimplemented (`aot`, `aot-crate`, `cubin-audit`, `launcher`,
   `launcher-app`, `scaffold-op`, `scaffold-dll`); `SDK_REQUIRED_FILES` matches Rust `33/33`.

### Language & implementation notes

- **Blood `0.0.21` notes:**
  - `blood build --symbols` emits DWARF v4 plus `.dSYM` bundles (verified clean with
    `dwarfdump --verify`).
  - `std.Box<T>` now exposes `view_of` and `view_of_mut` for in-place mutation (`slot` is `priv`).
  - `is`-pattern bindings are immutable borrows (`cannot_mutate_immutable_borrow`): bind an
    explicit local copy (`let x = x`) for `Copy` payloads or take ownership via `std.mem.take` for
    affine payloads, then write back to the owner.
  - Full-workspace `blood test --list` still hangs in `0.0.21`; run `blood test` per package or
    file.
  - Store caps (`128 MiB` `MAX_OBJECT` companion frame, `16 MiB` `b2.core.blob.v1` blob) motivate
    Stage 2 `staticlib` wave sharding in `port-runner` (and `blood test` disables the verdict cache
    for `packages/port-runner` because `libwave4.a` exceeds `16,777,216 B`).
  - `--emit staticlib --target ios-arm64` still lacks `Ffi.ios` and rejects active
    `frameworks`/`libs` in `Link` blocks.

- **`pspc.rs` vs `pspc.blood`:** `crates/port-loader/src/pspc.rs` implements opt-in offline
  PlayStation PC SDK discovery (not a binary cache), whereas
  `blood/packages/port-loader-diag/pspc.blood` is a standalone, bounds-checked `PSPC` v1
  little-endian precompiled shader pipeline cache binary codec (32-byte header, 56-byte entry rows
  with CRC32C, 8-byte XXH64 trailer).
- **`win32-opengl32` `glDrawArrays(first > 0)`:** for non-indexed draws with active vertex
  attributes, `gl.blood` packs attributes starting at `start_vertex` and passes `draw_first = 0` to
  `opengl-metal.Draw` (compacting the uploaded attribute buffer rather than passing a nonzero
  vertex offset).
- **`x86-jit-exec` vs `x86-interp` alignment parity:** the 7 legacy SSE bitwise ops (`xorps`,
  `xorpd`, `pxor`, `andps`, `andpd`, `orps`, `orpd`) with `.Mem` operands stay on baseline
  `x86-jit` (unaligned-tolerant, matching `x86-interp/sse_ops.blood`). Similarly, `x86-jit-ext`
  emits a 16-byte alignment guard on `cmpxchg16b` that bails out with `.AlignmentGp`, and
  `x86-jit-exec` routes bailouts back to `x86-interp` (`port_guest_mem.atomic_cas_u128`), keeping
  misaligned `cmpxchg16b` matching `x86-interp` instead of diverging.

---

## 10. Repository Rules

- **Zero personal paths, emails, or Steam64 IDs:** never put absolute home directory paths,
  personal volume names, personal emails, or Steam64 IDs in code, manifests, or docs. Use `$HOME`
  or repo-relative paths.
- **Keep `blood/packages/` strictly game-agnostic:** no game-specific virtual addresses, game names,
  autoplay bots, or engine-specific asset parsers. Per-game config belongs in `games/<id>/game.toml`
  and hook interfaces.
- **Match real specs, wire formats, and OS/hardware ABIs — not Rust bugs or quirks:** preserve only
  external format/ABI compatibility (PE32+, MS-CFB, DXBC, DXIL, SPIR-V, AOT, Win64, ARM64, Wwise)
  and fix latent bugs cleanly in Blood.
- **Honest errors and stubs:** never fake success or silently swallow failures. Return explicit
  typed errors (or documented Windows failure codes) and keep unimplemented paths visible.
- **Zero warnings & clean commits:** fix all compiler and `blood lint` findings before committing;
  never commit `.blood/`, build binaries, `.o`/`.a`/`.dylib` artifacts, or copyrighted game files.
- **Clean up worktrees as you go:** each parallel worker operates in its own isolated git
  worktree/branch and removes temporary probe directories and finished worktrees once merged.

---

## 11. Licensing

The Blood workspace follows the root [`Cargo.toml`](../Cargo.toml#L30) combined SPDX expression
**`(MIT OR Apache-2.0) AND LGPL-2.1-or-later`** (original code dual-licensed under
[`LICENSE-MIT`](../LICENSE-MIT) or [`LICENSE-APACHE`](../LICENSE-APACHE), plus
[`LICENSE-LGPL-2.1`](../LICENSE-LGPL-2.1) for the Wine-derived portions below; see
[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) for attributions and `LGPL-2.1` §6 relinking
terms):

- **Clean-room `MIT OR Apache-2.0` core packages:** all non-`win32` Blood packages outside the 6
  `port-manifest` files below remain strictly clean-room `MIT OR Apache-2.0` (including the
  `MIT OR Apache-2.0` `lewton` 0.10.2 Vorbis port under `blood/packages/wwise-vorbis/lewton/`).
- **Wine-derived `LGPL-2.1-or-later` ports (`blood/packages/win32-*/`):** `LGPL-2.1-or-later`
  ports derived from Wine (or ReactOS/other `LGPL-2.1-or-later` references in `crates/win32-rt/`)
  are permitted under `blood/packages/win32-*/` when the file's first 20 lines contain both
  `// SPDX-License-Identifier: LGPL-2.1-or-later` and a verbatim upstream copyright/origin comment.
  Files written independently remain `MIT OR Apache-2.0`. `SPDX-License-Identifier: GPL-` remains
  rejected everywhere in `blood/packages/`.
- **Wine-derived `LGPL-2.1-or-later` files (`blood/packages/port-manifest/`, 6 files):**
  - `api_sets.blood` and `api_sets_data.blood` — adapted from Wine 11.23 / 12.0-rc2
    `apisetschema.spec` (`LGPL-2.1-or-later` headers).
  - `crt_forwards.blood` and `crt_forwards_data.blood` — paired lookup helper and static tables
    derived from Wine 12.0-rc2 `msvcr{80,90,100,110}.spec` (`crt_forwards_data.blood` carries an
    explicit `LGPL-2.1-or-later` header; `crt_forwards.blood` cites the same Wine 12.0-rc2 `.spec`
    provenance alongside it).
  - `d3dx_forwards.blood` and `d3dx_forwards_data.blood` — derived from Wine 12.0-rc2
    `dlls/d3dx{9,10,11}_*/` (`LGPL-2.1-or-later` headers).
- **Standalone binaries:** `port-manifest` (and `win32-*/` for `port-runner`) links statically into
  **`port-runner`** and **`port-factory`**, so those two binaries follow the repository's combined
  `(MIT OR Apache-2.0) AND LGPL-2.1-or-later` license. `d3d12-replay` does not depend on
  `port-manifest` or `win32-*/` and remains `MIT OR Apache-2.0`.
- **`db/wine12_exports.tsv`:** pure tabular `(module, symbol, ordinal, route, target)` metadata
  (`4,585` rows, parsed by `port-manifest/wine.blood` and embedded into `port-dll-tables` alongside
  `blood/data/versioned_forwards.tsv` via `tools/gen_blood_dll_tables.py`), not Wine source code.
- **Automated check:** `scripts/audit_repo_hygiene.sh` `[10/10]` enforces this boundary: outside
  `blood/packages/win32-*/`, it rejects `LGPL` / `Wine project authors` / `CodeWeavers` /
  `Julliard` tokens except in the 6 allowlisted `port-manifest` files, negated clean-room
  disclaimer comments, and the exact filename literals `"licenses/LICENSE-LGPL-2.1"` and
  `"LICENSE-LGPL-2.1"` in `port-factory` and `factory-bundle`; inside `blood/packages/win32-*/`,
  any file carrying those markers must include both `// SPDX-License-Identifier: LGPL-2.1-or-later`
  and an explicit upstream copyright/origin comment in its first 20 lines; `SPDX-License-Identifier:
  GPL-` is rejected everywhere.
