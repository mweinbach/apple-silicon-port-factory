# Apple Silicon Port Factory — Blood Workspace (`0.0.26`)

The **sole active runtime** for Apple Silicon Port Factory lives here in `blood/` via
`blood/workspace.blood` (`members: ["packages/*"]`, `318` packages; the legacy Rust `crates/`
workspace, `games/alan-wake-2/crates/`, and Rust-only tools are archived on the deletion-protected
`legacy-rust` branch and `archive/legacy-rust` tag). Target toolchain: **`blood 0.0.26`**
(`blood 0.0.26 (#26b18274, store vintage #33f2e756)`), with Clang 16+ on macOS arm64 (default codegen
targets `apple-m1`, macOS 15.0 deployment target). Because `0.0.26` uses a new store vintage
(`#33f2e756`), build a fresh store via `BLOOD_DB` / `--db` rather than reusing an older
historical `0.0.25` (`#e480e909`), `0.0.23` (`#ce5d0f30`), `0.0.21` (`#84dcf744`), or `0.0.20` (`#c0ae8ad1`) store,
**never reuse a `BLOOD_DB` across worktrees or run `blood test` in the same DB after
`blood lint`**, and **never mix `--release` and `--release --opt s --lto off` in the same
`BLOOD_DB`** (see [§5 Workflow & Store Rules](#5-workflow--store-rules)).

```text
blood/
  workspace.blood          # members: ["packages/*"] — adding a package needs no edit here
  README.md                # workspace overview, package index, invariants, and conventions
  data/
    versioned_forwards.tsv # extracted versioned DLL forwarders (tools/gen_win32_forwards.py)
    win32_shards.json      # declarative 19-shard domain map (146 W2–W5 leaves; gen_win32_shards.py)
  native/
    cryptokit/             # public Apple CryptoKit/Security @_cdecl bridge (libaspf_cryptokit.a)
  packages/
    <name>/                # 318 universal Blood library or app packages
      native/              # optional package-local C, ObjC, and ARM64 ASM shims (0.0.26 rejects `../`)
    port-runner/
      prebuilt/            # gitignored Stage 3 shards (`libw*.a`; 19) + `libaspf_cryptokit.a`
```

---

## 1. Snapshot & Scope

**Latest toolchain baseline (Wave 31, `blood 0.0.26` `#26b18274`, store vintage `#33f2e756`,
`9f83b6527`):** `blood check --all-errors` `13.47 GiB` peak RSS (`57.13s`, `0` err, `0` warn),
`port-factory` `3.93 GiB` (`16.15s`, `13.02 MiB`), `d3d12-replay` `3.22 GiB` (`10.48s`,
`6.13 MiB`), `port-runner` (`19/19`) `46.76 GiB` (`219.79s`, `134.09 MiB`),
`libport_ios_host_ios.a` `46.80 GiB` (`120.22s`, `116.72 MiB`), and plan-only workspace-wide
`blood test --list` finishes in `1.64s` (`4,300` tests, `537 MiB` RSS; `318` packages /
`4,401` tests at Wave 36 `aa3119c38`). See the
[Blood `0.0.26` build & RSS table](#blood-0026-measured-build--rss-baseline-9f83b6527-apple-silicon)
below.

The full matrix below is preserved from the Wave 29 Blood `0.0.25` quiet-machine verification campaign
(**`8bffc67af`**, `29` commits ahead of Wave 28 closeout `a19b82050`; `2,793` files changed,
`+89,143 / -48,353`) plus the two targeted polish commits (**`b6d2d3825`** and **`14c35655a`**,
`11` files `+195 / -161`; `31` commits ahead of `a19b82050`; `2,793` files changed,
`+89,200 / -48,376` [`2,643` modified, `150` added] across `173` `blood/packages/*` packages plus
`2` non-package files: `blood/data/win32_shards.json` and `tools/gen_win32_shards.py`; `0` files
touched in `crates/`, `games/`, `third_party/`, or `blood/workspace.blood`; excluding gitignored
`.blood/` stores and `port-runner/prebuilt/`; `5,929` tracked files under `blood/packages/` plus
`3` files in `blood/native/cryptokit/`). Gates verified at `1a57147a2` (unchanged `crates/`/`games/`
and earlier full-suite baselines) vs. `8bffc67af` vs. re-verified at `14c35655a` are labeled
explicitly; unchanged historical `blood 0.0.21` builds/checks from `c6536cc24` or `721a4519b` are
likewise labeled.

| Metric | Value |
|---|---|
| Packages (`blood/packages/*`) | **`317`** (`313` libraries + `4` standalone executables; unchanged in Wave 29; **`318`** [`314` libraries + `4` executables] in Wave 36 adding isolated `opendlss-nr-metal`; `232` `win32-*` = `2` shared base + `65` direct non-base leaf + `146` sharded W2–W5 leaf via `19` Stage 3 `staticlib` domain shards `win32-shard-*`, plus `port-wave-abi`, `hlsl-dxbc`, `port-ios-host`, and `port-runner-cli`) |
| `.blood` files (incl. `package.blood`) | **`5,834`** files (`3,913,129` LOC) |
| Native companion files (`.c`/`.h`/`.m`/`.S`) | **`93`** files (`80,762` LOC) in `blood/packages/` *(plus `blood/native/cryptokit/`: `3` files, `2,101` LOC; `+2` adding `port-runner/native/winusb_iokit.{h,c}`)* |
| Grand total (`blood/packages/` `.blood` + native) | **`5,927`** files (`3,993,891` LOC) *(plus `blood/packages/win32-icu-b/NOTICE.txt` and `blood/packages/wwise-vorbis/gen_codebooks.py`)* |
| Win32 live `impl` coverage & catalog | **`61,784 / 61,784` (`100.00%`)** `real`+`partial` (`0` missing, `0` dangling: `58,138` `real` + `3,646` `partial`, incl. `23` strictly ordinal-only `-noname` rows) and **`4,403 / 4,403` (`100.00%`)** named fixed ordinals (**`ord_distinct_va == 0u64`**) asserted by `40 T3 overlap` (`1a57147a2`) across **`625`** DB DLLs. Full `db/win32_apis.tsv` holds **`62,843`** rows (`58,138` `real`, `3,646` `partial`, `926` `stub`, `133` `failing` — verified in sync by `port-factory doctor` at `8bffc67af` and Rust `opsdb doctor` at `14c35655a`) |
| Runtime / ISA / CLI / shader surface | **`619`** literal `BUILTIN_DLL_NAMES` (**`613`** canonical), `port-builtin-pe/ordinal_limits.blood` **`130`** entries (`ws2_32.dll = 1142`, `d3d12.dll = 116`), **`39`** inline ARM64 `APFT` fast thunks, x86 `AF` (bit 4 at `OFF_AF = 0x29E`, `242bae470`), `942/942` `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline; `port-factory doctor --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `0.95s` at `8bffc67af`), **`91`** ported `port-factory` commands (**`0`** partial-mode, **`0`** unimplemented), **`KNOB_COUNT = 525`** (`+2`: `PORT_WINUSB`, `PORT_WLAN_ENUM`), **`WAVE_OP_COUNT == 184`** unchanged, **`0`** non-comment `std.crypto`/`pkg/tls`, **`0`** private Apple SPI (`5` macOS-only POSIX `dlopen`/`dlsym` hits in opt-in `ffmpeg_opt_bridge.c` / `dotnet_opt_bridge.c`, `0` added in Wave 29), `cubin-audit` at `14c35655a` (`sass_only=0`, `0` fail on all `13` distinct DLLs): `9` listed **`1,120/1,120`** (`--nax both` **`2,240/2,240`**, `nax=395`, `zstd=24/48`), all `13` distinct **`1,566/1,566`** (`--nax both` **`3,132/3,132`**, `nax=552`), live OW `3.7.10.0/sl/nvngx_dlssg.dll` **`112/112`** (`33.95s` `cubin-audit`; `d3d12-replay --dlssg-audit` `112/112` in `0.41s` warm / `34.43s` cold on `b6d2d3825` `#2140`); tracked DXIL **`390/392`** `crates/dxil-metal/` & **`588/590`** repo-wide (`1a57147a2`, locked by `native-dxil` `26/26` at `8bffc67af`; `2` intentional negative controls rejected); `--translate-only` scans (`8bffc67af`, `strict == compat`, `0` invalid/failed, `truncated=false`): AW2 **`1,437/1,767`** (`330` AMD AGS), SM2 **`3,241/3,242`** (`99.97%`, `100.0%` executable; sole `1` = `C5c` empty metadata-only `lib_6_6` stub `"empty DXIL library (0 functions, no RDAT function table)"`), OW **`736/892`** (`156` AMD AGS, `100.0%` non-AGS); `dstoragecore.dll` **`30/30`** strict & compat live Metal 4.0 `.metallib` |
| `blood check` / `blood lint` | `blood check --all-errors` exit `0` (`51.81s`, `19.42 GiB` RSS at `8bffc67af`; **`53.10s`, `18.58 GiB` RSS at `14c35655a`**); `blood lint` at `8bffc67af` (`2,767` non-generated `.blood` files, excl. `dispatch.blood`) `0` err / `3` warn (`runner_hooks_winusb.blood:{146,193,228}` `unwired_export`, fixed in `14c35655a`) / `239` advice (`87.47s`, `18.60 GiB` RSS); at `14c35655a` (`11/11` polish diff files) **`0` err / `0` warn / `0` advice** (`67.94s`, `18.15 GiB` RSS) |
| `blood test` (sequential, one package/run) | Full baseline at `1a57147a2`: **`1,105 / 1,105` PASS** (`1,102` distinct `(test, env)`, `1,079` distinct decls) across **`72/72`** sequential calls (**`616 / 616`** on the `v25` `23`-suite subset). At `8bffc67af`: **`549 / 549` PASS** (`543` distinct decls) across **`36/36`** targeted sequential calls (`8/8` release `port-runner -k` [`26/26`: `subpage` `5/5`, `shared_handle_contention` `4/4`, `w27_show_window` `1/1`, `w28_` `7/7`, `wave_host_w29` `1/1` default + `1/1` `PORT_WLAN_ENUM=0 PORT_WINUSB=1`, `dlss_host` `4/4`, `dlss_cubin_bridge` `3/3`] + `28/28` dev [`523/523`, incl. `win32-rt-base` `13/13`, `port-wave-abi` `6/6`, `win32-window` `17/17`, `port-manifest` `46/46`, `cubin-metal` `15/15`, `d3d12-resources` `22/22`, `d3d12-extras` `37/37` + `5/5` `cubin_rt` shader-val, `native-dxbc` `38/38`, `dxil-parse` `29/29`, `dxil-bind` `16/16`, `dxil-opt` `32/32`, `dxil-emit` `18/18`, `dxil-stages` `12/12`, `native-dxil` `26/26`, `d3d12-pipeline` `32/32`, `shader-hub` `17/17`, `port-factory` `69/69`, `win32-d3d11` `24/24`]). At `14c35655a`: **`111 / 111` PASS** across **`10/10`** targeted polish calls (`5/5` release `port-runner -k` [`14/14`: `wave_host_w29` `1/1` + `1/1`, `subpage` `5/5`, `dlss_host` `4/4`, `dlss_cubin_bridge` `3/3`] + `5/5` dev [`97/97`: `cubin-metal` `15/15`, `d3d12-extras` `37/37`, `win32-winsqlite3-ext` `8/8`, `win32-mapi32-ext` `13/13`, `d3d12-replay` `24/24`]) |
| Generators (`tools/gen_*.py --check`) | **`5 / 5`** OK at `8bffc67af` and `14c35655a`: `gen_blood_codegen_hash.py` (`lo=0x3857688b9ac934ac, hi=0x73cbf0d96d8fd912, files=71`), `gen_blood_dll_tables.py` (`7,916` / `4,558` rows), `gen_blood_ordinals.py`, `gen_win32_forwards.py` (`7,916` rows, `max_hops=1`), and `gen_win32_shards.py` (`19` shards, `146` leaves, max generated LOC **`1,270`** [`<= 1,500`]) |
| `scripts/audit_repo_hygiene.sh --doctor` | **`10 / 10` PASS** at `8bffc67af` (`244.31s`) and **`10 / 10` PASS** at `14c35655a` (`243.82s`, incl. Rust `cargo opsdb -- doctor` **`9/9` `[OK]`**; `3,184` `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted `port-manifest` files + exact `"LGPL version 2.1 or later"` string literal in `ffmpeg_opt_bridge.c`) |

- **Kept outside Blood:** `games/` (declarative `game.toml` manifests; the legacy bespoke
  `games/alan-wake-2/crates/aw2-game` decompilation target and `aw2-data` are archived on
  `legacy-rust`, and Alan Wake 2 runs on universal `port-runner`), `tests/` (relocated shader
  fixtures under `tests/fixtures/` and Windows guest corpus under `tests/guest-corpus/`),
  `tools/moltenvk/`, `macos/ASPF` (SwiftUI launcher), and `ios/PortHost` (Swift iOS host, embedding
  `port-ios-host`).
- **Retired in Blood:** `win64-abi` proc macro, the legacy `experimental-*` feature matrix, and
  Apple Metal Shader Converter wrapping (`libmetalirconverter.dylib`). *(Primary graphics rendering
  uses the native Metal 4 backends; `wined3d.dll` compatibility exports are provided by
  `win32-wined3d-ext` inside `win32-shard-gfx`.)*

---

## 2. Package Directory Index (`318` Packages)

Library packages use `snake_case` `name` in `package.blood` matching their `namespace` (e.g.
`port-bytes` → `port_bytes`); standalone apps use `kebab-case` (except `port_runner_cli`, which
matches its entry namespace `port_runner_cli.main`).

| Subsystem | Count | Packages (`blood/packages/<name>`) |
|---|---:|---|
| Standalone executables | 4 | `d3d12-replay`, `port-factory`, `port-runner` *(`.Process`-free core)*, `port-runner-cli` *(thin macOS `.Process` CLI wrapper built by `scripts/build_port_runner.sh`)* |
| Core formats & primitives | 7 | `aot-format`, `ms-cfb`, `pe-image`, `port-bytes`, `port-dll-tables`, `port-manifest`, `trace-format` |
| Loader, signals & host shims | 8 | `port-builtin-pe`, `port-guest-mem`, `port-ios-host` *(C-ABI `@export` facade for `ios/PortHost`)*, `port-loader-diag`, `port-mapper`, `port-signals`, `port-wave-abi`, `port-zlib` |
| CPU, x86-64 translation & execution | 17 | `a64-encode`, `x86-aot-cache`, `x86-audit`, `x86-avx`, `x86-avx512`, `x86-cpu`, `x86-decode-ext`, `x86-decode-mini`, `x86-eh`, `x86-exec`, `x86-interp`, `x86-ir`, `x86-jit`, `x86-jit-exec`, `x86-jit-ext`, `x86-verify`, `x86-x87-sse` |
| Factory & packaging libraries | 7 | `factory-bundle`, `factory-catalogs`, `factory-doctor`, `factory-ios-sign`, `factory-json`, `factory-report`, `factory-store` |
| Shaders & shader caching | 21 | `cubin-metal` *(pure-Blood CUDA fatbin v1 parser [incl. `std.compress.zstd`] & PTX-to-MSL 4.0 translator; `caps: []`)*, `dxbc-core`, `dxil-bind`, `dxil-emit`, `dxil-opt`, `dxil-parse`, `dxil-ray`, `dxil-stages`, `dxil-wave`, `hlsl-dxbc` *(pure-Blood SM 4/5 HLSL compiler & linker)*, `llvm-bitcode`, `native-dxbc`, `native-dxil`, `native-sm13`, `pso-manifest`, `shader-cache`, `shader-hub`, `shader-tools`, `shader-types`, `spirv-decode`, `spirv-msl` |
| Metal 4 & GPU API backends | 16 | `d3d12-cmdlist`, `d3d12-extras`, `d3d12-pipeline`, `d3d12-resources`, `d3d12-types`, `dlss45-metal` *(native Metal 4 DLSS 4.5 rrlite M/L backend; `caps: []`, `CommonCrypto` `CC_SHA256`, zero embedded weights)*, `metal-core`, `opendlss-nr-metal` *(isolated MIT-attributed `maanHimself/OpenDLSS-NR` native Metal 4 backend; `caps: []`, linked only by `d3d12-replay`, zero embedded weights)*, `opengl-metal`, `port-metal4`, `sm13-metal`, `vulkan-ext`, `vulkan-pipeline`, `vulkan-resources`, `vulkan-shader-hub`, `vulkan-types` |
| Audio & video codecs | 6 | `bink2-codec`, `bink2-vt`, `wwise-dsp`, `wwise-engine`, `wwise-format`, `wwise-vorbis` |
| Win32 shared base | 2 | `win32-abi-core`, `win32-rt-base` |
| Win32 core (direct in `port-runner`) | 8 | `win32-com-shell`, `win32-crt`, `win32-kernel32`, `win32-ntdll`, `win32-registry`, `win32-user-gdi-advapi`, `win32-winmm`, `win32-ws2` |
| Win32 extended, pre-W2 & W1 (direct in `port-runner`) | 41 | `win32-audio`, `win32-bcrypt`, `win32-bink2`, `win32-cabinet`, `win32-concrt`, `win32-crypt-extra`, `win32-crypt32`, `win32-crtdll`, `win32-d2d`, `win32-d3dcompiler`, `win32-d3dx`, `win32-dbghelp-imm`, `win32-dinput`, `win32-dsound`, `win32-eos`, `win32-gdiplus`, `win32-gpu-vendor`, `win32-input`, `win32-media-extra`, `win32-mf`, `win32-msi`, `win32-msvcp`, `win32-msvcp-facets`, `win32-msvcp-legacy`, `win32-msvcp-locale`, `win32-msvcp-streams`, `win32-msvcp-tables`, `win32-msvcrt-ext`, `win32-net`, `win32-pspc` *(17 signed-out `PsPcSdk.dll` hooks)*, `win32-setupapi`, `win32-shell-misc`, `win32-steam`, `win32-system-misc`, `win32-ucrt-io`, `win32-ucrt-sys`, `win32-unicows`, `win32-vcomp`, `win32-winevulkan`, `win32-wldap32`, `win32-xaudio2` |
| Win32 W2–W5 direct (`libs`/`frameworks` or `CrtState` borrow) | 8 | `win32-crypt32-c` (`0x15`), `win32-crt-residual-ext` (`0x70`), `win32-ncrypt-ext` (`0x6B`), `win32-bcrypt-sspi-ext` (`0x6C`), `win32-t3-middleware-1` (`0x9E`), `win32-t3-crypto-sec-1`, `win32-t3-crypto-sec-2`, `win32-t3-crypto-sec-3` (`0xA1..0xA3`) |
| Win32 Stage 3 `staticlib` domain shards | 19 | `win32-shard-{kernel,ntdll,user32,win32u,gdi-d2d,shell,ole,combase,winstor,mf,codecs,audio,gfx,net,netras,dotnet,data,diag,sysadmin}` |
| Win32 W2–W5 sharded leaf packages | 146 | Aggregated by the `19` domain shards (`5–10` leaves per shard, `0` overlap with direct deps); see `blood/data/win32_shards.json` |
| Win32 GPU shims (direct in `port-runner`) | 7 | `win32-d3d10`, `win32-d3d11`, `win32-d3d12-com`, `win32-d3d9`, `win32-dxgi`, `win32-opengl32`, `win32-vulkan` |
| Win32 AppKit host (direct in `port-runner`, opt-in `--window`) | 1 | `win32-window` |

*(232 `win32-*` packages total: `2` shared base + `19` Stage 3 `staticlib` domain shards + `211` non-base leaf packages [`65` direct in `port-runner` + `146` linked via the `19` domain shards] + `0` omitted.)*

---

## 3. Standalone ARM64 Binaries

Build the macOS runner via `scripts/build_port_runner.sh` (from the repo root; note the build
scripts live under `scripts/`, not `tools/`). It stages the `19` Stage 3 domain `staticlib` shards
(or minimal C stub archives for omitted shards) plus the public Apple `CryptoKit` /
`Security.framework` `@_cdecl` staticlib **`libaspf_cryptokit.a`** (compiled from
`blood/native/cryptokit/{aspf_cryptokit.swift,aspf_tls13.swift}` via `xcrun swiftc` + `xcrun ar`,
`52e9ca4e1`) into gitignored `blood/packages/port-runner/prebuilt/`, then compiles
**`port_runner_cli.main`** (the thin macOS `.Process` wrapper that installs the async Tier-1
`.metallib` compiler worker pool and the async Windows PE `CreateProcess{A,W}` /
`RunnerProcessSpawner` `0x0908` hook [`e21d4d7bc`] before calling `port_runner.run_cli_main`,
keeping `port-runner` and `port-ios-host` strictly `.Process`-free). Standalone unit tests that do
not link `libaspf_cryptokit.a` fall back to the fail-closed weak stubs in
`win32-crypt32/native/crypt32_ck_stub.c`, while `port-runner` pulls in all `15/15` strong external
`_aspf_ck*` symbols via the linker anchor in `port-runner/native/cryptokit_stub.c`
(`_aspf_ck_link_anchor`). Both `scripts/build_port_runner.sh` and `scripts/build_ios_staticlibs.sh`
honor `--db` and `$BLOOD_DB`. `port-factory` and `d3d12-replay` build directly from `blood/` without
`libaspf_cryptokit.a` or `libswift*` (write outputs outside the repo, e.g. `/tmp`, and remove
afterward):

```sh
export PATH="$HOME/.blood/toolchains/v0.0.26:$PATH"
export BLOOD_DB=/tmp/aspf-blood-db   # distinct store per checkout/worker & build profile; never share concurrently

# From repo root: builds the 19 domain staticlib shards (default --shard-opt s, --shard-jobs 4
# using APFS-CoW clones of the sequentially warmed store; --shard-lto thin on --release), then
# builds port_runner_cli.main (or runs `blood test` with --test)
scripts/build_port_runner.sh --release --shard-jobs 4 --db "$BLOOD_DB" -o /tmp/port-runner
scripts/build_port_runner.sh --release --for-game /path/to/Game --manifest games/<id>/game.toml -o /tmp/port-runner-game
scripts/build_port_runner.sh --release --dll-profile minimal -o /tmp/port-runner-min
scripts/build_port_runner.sh --dev -o /tmp/port-runner-dev   # --dev is the default
scripts/build_port_runner.sh --shards-only                   # stage prebuilt/libw*.a only
scripts/build_port_runner.sh --test -- -k 'tier1'            # stage shards, then run one port-runner test

# From blood/: port-factory and d3d12-replay need no prebuilt shards
cd blood
blood --db "$BLOOD_DB" build port_factory.main --release -o /tmp/port-factory
blood --db "$BLOOD_DB" build packages/d3d12-replay --release -o /tmp/d3d12-replay
```

> **Note (`prebuilt/` requirement):** `blood check packages/port-runner` works **without**
> `prebuilt/`, while linking or testing `port-runner` / `port-runner-cli` requires staging the
> `19` `prebuilt/libw*.a` archives and `prebuilt/libaspf_cryptokit.a` first via
> `scripts/build_port_runner.sh --shards-only` (or `--dll-profile minimal` for non-shard tests /
> `--test` / `--release`).

All standalone executables emit `Mach-O 64-bit executable arm64` linking only Apple system
libraries/frameworks (`0` non-Apple `otool -L` entries):

### Blood `0.0.26` measured build & RSS baseline (`9f83b6527`, Apple Silicon)

Measured on `blood 0.0.26 (#26b18274, store vintage #33f2e756)` with separate isolated `BLOOD_DB`s
(deltas vs. Blood `0.0.25`, `#2165`):

| Target / Variant | Exact Bytes | MiB | Wall | Peak RSS | Notes / Delta vs. `0.0.25` |
|---|---:|---:|---:|---:|---|
| `blood check --all-errors` | — | — | `57.13s` | `13.47 GiB` | `0` err, `0` warn, `1.4G` DB (`-25.9%` RSS vs. `18.19 GiB`) |
| `port-factory` (`--release --opt s`) | `13,651,673` | `13.02` | `16.15s` | `3.93 GiB` | **`14/14`** Apple-only (`-28.8%` RSS vs. `5.52 GiB`); fits on standard GitHub-hosted `xcode-27` (arm64, assumed `7 GiB` RAM; selected for Xcode `27.3+` / Metal 4.1 SDK) |
| `d3d12-replay` (`--release --opt s`) | `6,422,825` | `6.13` | `10.48s` | `3.22 GiB` | **`10/10`** Apple-only (`-36.4%` RSS vs. `5.06 GiB`) |
| `port-runner` (`--release --shard-jobs 6`, `19/19` shards) | `140,605,448` | `134.09` | `219.79s` | `46.76 GiB` | `112.74s` link, `4.8G` DB, **`38/38`** Apple-only, `15/15` strong `_aspf_ck*`, `0` unresolved, `19/19` shards `113,172,952` B (all `< 16 MiB`), `scan-table.v22.release` `111,355,697` B (`106.20 MiB`, `21.80 MiB` headroom under `128 MiB`; `380` `k2-objects/`, `0 >= 128 MiB`); `-8.4%` RSS / `-8.1%` size vs. `51.06 GiB` / `145.97 MiB` |
| `libport_ios_host_ios.a` (`port-ios-host --target ios-arm64 --opt s`) | `122,392,232` | `116.72` | `120.22s` | `46.80 GiB` | Sibling `libaspf_cryptokit.a` `209,792` B; `-21.3%` RSS / `-14.0%` size vs. `59.43 GiB` / `135.76 MiB` |

### Measured sizes & verification matrix (`14c35655a` + `8bffc67af`, `blood 0.0.25`, Apple Silicon 32-CPU)

*(Historical Wave 29 snapshot — see the Blood `0.0.26` table above for current build sizes and peak RSS.)*

| Artifact / Variant | Shards | Exact Bytes | MiB | Wall (total / main) | `otool -L` / Notes |
|---|---|---:|---:|---:|---|
| `port-runner` (`port_runner_cli.main`, universal) | `19/19` | `144,302,683` | `137.62` | `165.06s` / `83.02s` | At `14c35655a`: `50.71 GiB` max RSS (`+4` B vs. `8bffc67af` `144,302,679` B / `137.62 MiB`, `193.50s` / `90.78s`, `61.14 GiB` RSS; `+607,808` B vs. `e445c1938` `143,694,875` B), **`38/38`** Apple-only (`0` forbidden), `15/15` strong `_aspf_ck*` (`0` weak), `0` unresolved `_aspf_*`/`_w*_shard`, `19/19` shards `< 16 MiB` (`134,118,288` B / `127.91 MiB` total, `4.55–8.90 MiB`), `scan-table.v20.release` `115,316,893` B (`109.97 MiB`, `18.03 MiB` headroom) |
| `port-runner` AW2 domain (`2/19`) | `2/19` (`wnetras,wsysadmin`) | `78,755,096` | `75.11` | `65.34s` / `12.19s` | At `1a57147a2` *(not rebuilt in Wave 29)*: `26.42 GiB` max RSS; **`38/38`** Apple-only |
| `libaspf_cryptokit.a` (`macos15.0` / `ios17.4`) | — | `209,184` / `209,792` | `0.20` | `3.07s` *(macOS)* | `204.28` / `204.88 KiB`; public `CryptoKit` `@_cdecl` staticlib (`blood/native/cryptokit/`, `0` private SPI; macOS at `14c35655a`, iOS at `8bffc67af`) |
| `port-factory 0.1.0 (blood)` (`--release --opt s`) | — | `14,066,695` | `13.42` | `11.08s` | At `14c35655a`: `5.47 GiB` max RSS (`+4` B vs. `8bffc67af` `14,066,691` B; `+231,840` B vs. `e445c1938` `13,834,855` B); **`14/14`** Apple-only (`0` `CryptoKit`/`libswift*`); `doctor` `11/11` (`0.95s` at `8bffc67af`) |
| `d3d12-replay 0.2.0` (`--release --opt s`) | — | `6,754,955` | `6.44` | `8.94s` | At `14c35655a`: `5.09 GiB` max RSS (`+7` B vs. `8bffc67af` `6,754,948` B; `+115,872` B vs. `1a57147a2` `6,639,083` B); **`10/10`** Apple-only; includes `--dlss45-*`, `--ngx-audit`, `--dlssg-audit` (`--nr-*` stay exit-`2`) |
| `libport_ios_host_ios.a` (`ios-arm64`, `--opt s`) | core | `142,290,904` | `135.70` | `118.88s` | At `8bffc67af` (`+227,840` B vs. `1a57147a2` `142,063,064` B): `141`-pkg closure, `60.40 GiB` RSS; `29` `T _port_ios_*`, `2` `T _port_static_aot_*`, `1` raw `U _aspf_ck_link_anchor` (resolved by sibling `libaspf_cryptokit.a`) |
| `HelloProbe.app/HelloProbe` (`ios-bundle`, signed) | `0/19` | `122,480,080` | `116.81` | `5.50s` | At `8bffc67af` (`+238,416` B vs. `1a57147a2` `122,241,664` B): bundle `117M` (`CFBundleExecutable=HelloProbe`); **`44/44`** Apple-only incl. `CryptoKit`, **`0`** forbidden (`pcap`/`AppKit`/`CoreWLAN`/`SystemConfiguration`/`IOKit`/`OpenCL`/`CUPS`/`Carbon`/`libav*`/`libhostfxr`/`libmono`/`IOUSBHost`/`libusb`/`ExternalAccessory`), `0` `allow-jit`, **`0` `U _aspf_*`**, `2` pre-existing `U _dlopen`/`_dlsym` (`libport_ios_host_ios.a:prelink.o`, `0` added in Wave 29), `minos 26.0` / `sdk 27.3`, `ios-verify` `9/9`, `codesign` PASS; device deploy skipped at `8bffc67af` (locked); prior `1a57147a2` install (`rc=0`, `7.62s`) & uninstall (`devicectl` `rc=0`) succeeded on physical iPhone (`iOS 27.4`), launch blocked by lock screen (`FBSOpenApplicationErrorDomain 7`) |
| *`port-runner` `--opt s --lto thin` (hist.)* | `19/19` | `117,801,754` | `112.34` | `—` / `72.39s` | Historical `blood 0.0.21` (`c6536cc24`, not rebuilt) |
| *`port-runner` AW2 exact (hist.)* | `1/19` | `56,601,712` | `53.98` | `92.04s` / `84.25s` | Historical `blood 0.0.21` (`721a4519b`, not rebuilt) |
| *`port-runner` minimal (hist.)* | `0/19` | `55,077,354` | `52.53` | `16.01s` / `15.00s` | Historical `blood 0.0.21` (`c6536cc24`, not rebuilt) |

| Verification Gate | Commit | Result |
|---|---|---|
| Boundary (`crates/`, `games/`, `third_party/`, `blood/workspace.blood`) | `8bffc67af` / `14c35655a` | **`0`** files changed in `crates/`, `games/`, `third_party/`, or `blood/workspace.blood` across all `31` Wave 29 commits (`2,793` files ahead of `a19b82050`: `173` `blood/packages/*` + `blood/data/win32_shards.json` + `tools/gen_win32_shards.py`) |
| `tools/gen_*.py --check` / `blood check` / `blood lint` | `8bffc67af` / `14c35655a` | **`5/5`** OK at both / exit `0` (`51.81s`, `19.42 GiB` RSS at `8bffc67af`; `53.10s`, `18.58 GiB` RSS at `14c35655a`) / `8bffc67af` (`2,767` files): `0` err, `3` warn (`runner_hooks_winusb.blood` `unwired_export`, fixed in `14c35655a`), `239` advice; `14c35655a` (`11` polish diff files): **`0` err, `0` warn, `0` advice** |
| `port-factory doctor` / `audit_repo_hygiene.sh --doctor` | `8bffc67af` / `14c35655a` | **`11/11`** (`0.95s` at `8bffc67af`) / **`10/10`** PASS (`244.31s` at `8bffc67af`; `243.82s` at `14c35655a`; Rust `opsdb doctor` `9/9`) |
| `.Process` / Metal / `std.crypto` / SPI isolation | `8bffc67af` | **`0`** `.Process` in `port-runner` (`140` pkgs) & `port-ios-host` (`141` pkgs); **`0`** Metal/`objc2` in `win32-*/package.blood` & sources; **`0`** `std.crypto`/`pkg/tls`; **`0`** private Apple SPI / forbidden frameworks (`0` `dlopen`/`dlsym` added in Wave 29) |
| `cubin-audit` & `--dlssg-audit` (all `13` distinct on-disk DLLs, `sass_only=0`) | `14c35655a` | `9` listed **`1,120/1,120`** (`--nax both` **`2,240/2,240`**, `zstd=24/48`, `nax=395`); all `13` distinct **`1,566/1,566`** (`--nax both` **`3,132/3,132`**, `nax=552`, `0` fail); live `cubin-audit` OW `3.7.10.0/sl/nvngx_dlssg.dll` **`112/112`** (`33.95s`); live `d3d12-replay --dlssg-audit` OW **`112/112`** (`0.41s` warm / `34.43s` cold `#2140`) & `310.9.16.0/nvngx_dlssg.dll` **`104/104`** (`0.24s` warm / `35.64s` cold `#2140`) |
| Shader corpus (`precompile-shaders --translate-only`) | `8bffc67af` | `strict == compat`, `0` invalid/failed, `truncated=false`: SM2 **`3,241/3,242`** (`99.97%`, `100.0%` executable; sole `1` = `C5c` empty metadata-only `lib_6_6` stub), OW **`736/892`** (`156` AMD AGS, `100.0%` non-AGS), AW2 **`1,437/1,767`** (`330` AMD AGS); `dstoragecore.dll` **`30/30`** strict & compat live Metal 4.0 `.metallib`; `2/2` tracked negative controls rejected (`390/392` & `588/590` locked by `native-dxil` `26/26`) |
| Sequential Blood unit tests | `8bffc67af` / `14c35655a` | `1a57147a2` full baseline: `1,105/1,105` (`72/72` calls). `8bffc67af` (`36/36` targeted): **`549/549`** (`8/8` release `port-runner -k` `26/26` + `28/28` dev `523/523`, `543` distinct decls). `14c35655a` (`10/10` polish): **`111/111`** (`5/5` release `port-runner -k` `14/14` + `5/5` dev `97/97`) |
| Non-Wine corpora (`--mode aot-only` / `PORT_AOT_STRICT=fail`) | `14c35655a` *(also `8bffc67af`)* | **`57/57`** at both (`25/25`, `24/24`, `7/7`, `1/1`, `7,655 ms` at `14c35655a`; `7,300 ms` at `8bffc67af`) / **`52/57`** strict at both (`--mode aot-strict` == `PORT_AOT_STRICT=fail`; exact `5` exit-`87` parity) |
| GPU corpus (`--mode aot-only -j 1`, `40` cases, `MTL_DEBUG_LAYER=1`) | `14c35655a` *(also `8bffc67af`)* | **`40/40`** (`127,657 ms` harness / `127.92s` real, `0` `MTLDebug` at `14c35655a`; `40/40`, `111,498 ms` harness at `8bffc67af`) |
| Wine corpus (`--mode aot-only -j 6`, `1,651` cases, `20s`) | `14c35655a` *(was `8bffc67af`)* | **`1,651 / 1,651` raw PASS** at `14c35655a` (`100.00%`, `246,773 ms` harness, `+5/-0` vs. `8bffc67af`, `+0/-0` vs. `e445c1938`, `0` fail/skip/cerr/timeout, **`1,748/1,748`** core+GPU+Wine `rt_jit=0` + `94/94` standalone; standalone `93/93` `rc=0, busy=0`; `zero_profile498` passes with `1` expected `BUSY` on `CPrivateProfileCache_Save` `0xffff400075000040`). *(At `8bffc67af`: `1,646/1,651` raw [`4` `win32-shard-data` slab-handle `GuestIo.probe` + `zero_mapi132` per-`u16` timeout, all `5` fixed by `14c35655a`]; `zero_scn389` `20/20` solo + `20/20` `-j 6`; `zero_sync538` `10/10` + `50/50` neighbors.)* |
| AW2 canary (`8/8` `PORT_TRACE_GPU=1`) | `1a57147a2` *(not re-run in W29)* | **`8/8` `rc=124`** (`0` faults/busy/unimpl/`pso_err`/bailouts); `univ` `999`/`4,213` *(elevated `lib` compile `366.5s`/`833.9s`)*, `aw2` `2,301`/`4,248` (`lib` `204 ms`/`169 ms`, warm `arc_hits` `1,140/1,158`), `Static.app` (`721M`) `726`/`1,948`, `StaticT1.app` (`723M`, `125` `.metallib`s, stripped `pso/`) `1,125`/`1,939` (`rt_jit=0`, `0` `allow-jit`) |
| Spider-Man 2 / Overwatch (`19/19`) | `1a57147a2` / `8bffc67af` / `14c35655a` | SM2 gameplay (`1a57147a2`, `.Async`, `MTL_DEBUG_LAYER=1`): `rc=0` (`live_ctl_quit`, `216.25s`), `1,228` presents, `pso_ok=6,312/err=0`, `MessageBoxW=2`, `0` `MTLDebug`, reaches live Brooklyn gameplay + web-swinging (also `.app` `305.32s`, `2,091` presents, `rt_jit=0`, `0` `allow-jit`); DLSS 4.5 diag at `8bffc67af` (`90s`, cold cache, `PORT_DLSS=1 PORT_DLSS45=1`, `MTL_DEBUG_LAYER=1`): `rc=124` (`90.58s`), `63` presents (`first_present_ms=30,710`), `pso_ok=633/0`, `MessageBoxW=2`, Streamline `Result::eOk` (max `3` gen frames; `nvngx_dlss*.dll` not loaded yet), `0` `MTLDebug` / OW (`14c35655a`, `60s`, `--trace-exceptions`): `rc=1` (`ExitProcess(1)`, `32.56s`, **`6,221,821,442`** steps, `45,319/45,319` exc, `subpage_av=457`, `0` crashes/stubs/unresolved/`BUSY`/`UNIMPLEMENTED`; `8bffc67af` `-v` confirmed `WinVerifyTrust -> hr=0x0`, `SteamAPI_Init(0x23f942)`, honest Steam-not-running `MessageBoxW`) |

| Binary (CLI banner) | Summary |
|---|---|
| `port-runner` (`port_runner_cli.main` → `port-runner 0.2.0`) | Wires all **211** non-base leaf `win32-*` packages (`65` direct incl. `win32-pspc` + `146` via the `19` Stage 3 `staticlib` domain shards `win32-shard-*`, `0` omitted; `619` literal / `613` canonical `BUILTIN_DLL_NAMES`, **`61,784 / 61,784`** `real`+`partial` across `625` DB DLLs, `4,403 / 4,403` named-`impl` fixed ordinals, **`ord_distinct_va == 0u64`**, plus embedded `port-dll-tables`). Core `port-runner` stays strictly `.Process`-free (matching `port-ios-host` for iOS sandbox safety); on macOS, `port-runner-cli` wraps it to carry `.Process` for the non-blocking async Tier-1 `.metallib` worker pool (`PORT_SHADER_CACHE_JOBS`, `PORT_SHADER_CACHE_ASYNC_FLUSH_MS`, `PORT_SHADER_CACHE_SYNC`) and async Windows PE `CreateProcess{A,W}` (`0x0908`, `e21d4d7bc`, 32-bit exit codes via `async_proc.blood` + `native/cli_proc.c`). Includes `WaveHost` ABI v2 (`184/184` frozen ops + `12` additive ops incl. `libicucore`, `libsqlite3`, CoreText, and GDI+/DWrite), x86 `AF` (`OFF_AF = 0x29E`), `GuestIo` 4 KiB subpage-safe I/O, `x86-jit-exec` 4 KiB `SubpageCodeFetch` fallback for mixed `PROT_NONE` pages (`a0fc9aa48`/`3582b5acf`/`e445c1938`), suspended thread context / `HandleKind.Process` wait / `PORT_SHADER_BUILD`, `942/942` `Arm64` ISA coverage, **`39`** inline ARM64 `APFT` fast thunks, hot/cold split v9 `.aot` cache, signed `Contents/Frameworks/libaot_*.dylib` v7 static descriptors with `.Mapped` FNV-1a prewarm and improved jump-table discovery (`b36e4c4b0`), `hlsl-dxbc` SM 4/5 HLSL compilation/linking, D3D10/10.1 COM runtime, stream-output GS, SM 4/5 + DXIL SM 6.x GS and HS/DS emulation, Wave64-on-SIMD32 lowering (`dxil-wave`), `PORT_DXR` + `VK_KHR_ray_query`, `validate_inactive_dsv`, MoltenVK bridge (incl. whole-program shader-store capture/direct-msl/cache-only and sealed shader-kit `signed_playback`), `d3d11_frame.png` / `vk_frame.png` readback, `win32-pspc` (`17` hooks), `W3b` (`0x3D..0x42`) behavioral parity, `nw_protocol_tls` TLS 1.0–1.3 / Schannel / Authenticode (`05f716c32`) + `win32-crypt32` `CryptDecodeObjectEx(0x48)` `CNG_RSA_PUBLIC_KEY_BLOB` (`73e43787b`), `dlss45-metal` + `cubin_rt`/`dlss45_rt` + real-DLL NGX host (`--dlss*` / `PORT_DLSS*`), opt-in macOS-only `ffmpeg_opt_bridge` (`PORT_FFMPEG_LIB_DIR`, strict `"LGPL version 2.1 or later"`) & `dotnet_opt_bridge` (`PORT_HOSTFXR_PATH`/`PORT_MONO_PATH`), live RT-safe CoreAudio capture, live `ISteam*` bridging, `win32-window` via `--window` / `--headless` / `PORT_HEADLESS=0`, and macOS `.app` + flat iOS `.app` bundle auto-discovery with container isolation under `$HOME/Library/Application Support/PortFactory/Containers/<bundle_id>/`. |
| `port-factory 0.1.0 (blood)` | **`91`** ported canonical commands, **`0`** partial-mode commands, and **`0`** unimplemented commands (`737ff5398` ported `aot`, `aot-crate`, `scaffold-op`, and `scaffold-dll`); `SDK_REQUIRED_FILES` is `33` (matching Rust `33`). Includes full `ios-bundle` (`.app`/`.ipa` build, sign, and verify, plus `--plan`), `store` (Steam/Epic), `boot-triage` (offline `--log-file` and live headless), `cubin-audit` (fatbin v1 inspection incl. pure-Blood `std.compress.zstd` + PTX-to-MSL 4.0 translation incl. legacy PTX `3.7.x` & native `texture2d<ulong>` `sured.p.{min,max}.2d.b64.zero` via `cubin-metal`; raw SASS-only ELF cubins declined honestly), `precompile-shaders` (with `allow_linked_or_library` routing for linked legacy DXBC GS/HS/DS, pre-tessellation VS, and SM 6.6 `lib_6_*` DXIL libraries via `shader-hub`, `ded5f9b04`), `launcher` (loopback-only read-only status UI), `launcher-app` (`ASPF.app` via `scripts/build_aspf_app.sh`), `prune-plan` (`skipped_symlinks` aligned with `tools/plan_game_shards.py`), `bundle-plan`, `bundle-app` (with `--prune-dlls[=domain|exact]`, `Contents/Resources/Licenses/`, `--aot-dir`, `--precompiled-shaders`, symlink pruning, APFS CoW `cp -cR`, and `--static-aot`), `steam-convert <src> --format app`, `pc-map`, GPU/shader/frame audits, `bench`, `bundle-verify`, `ios-verify`, and `doctor --repo .` (**`11 ok, 0 failed/drifted, 0 skipped`** at `8bffc67af`). |
| `d3d12-replay 0.2.0` *(manifest `0.1.0`)* | Tier-2 live Metal 4 replay (streaming `Writer`, `mmap` trace, RGB8 golden compat, explicit nil-fragment mesh PSO validation, DXR ops `115`/`116`, `DEFAULT`-heap indirect `DispatchRays`, `EXISTING_COLLECTION` `pExports` filter/rename, and SBT local-root `.Descriptor`/`.DescriptorTable` relocation), `--shaders`, `--golden`, `--dispatch`, `--measure-dispatch`, `--dlss45-{inspect,bench,compare}`, `--ngx-audit`, `--dlssg-audit`, and `--nr-{bench,parity,compare}` (via isolated `opendlss-nr-metal`; all `5/5` formerly deferred specialist flags are live in Wave 36 `982791ccd` / `aa3119c38`, with `--root-msc`/`--linear-msc` and guarded `PFCDSP` replay honestly unsupported; Apple `CommonCrypto` `CC_SHA256` via `native/sha256_apple.c`, zero `std.crypto`). |

### Stage 3 domain-grouped `staticlib` shards & `WaveHost` ABI v2

To stay comfortably below Blood `0.0.26`'s **`128 MiB` `MAX_OBJECT`** store cap and **`16 MiB`
`b2.core.blob.v1`** file limit — and to allow compile-time per-game AoT pruning — the `146`
`staticlib`-safe Wave W2–W5 leaf packages are partitioned into **19 domain-grouped staticlib
shards** (`blood/packages/win32-shard-*`), replacing the former 4-shard wave layout. The layout is
declared in **`blood/data/win32_shards.json`** (`abi_version: 2`, `shard_count: 19`,
`sharded_pkg_count: 146`, `direct_w25_count: 8`) and materialized/checked by
**`tools/gen_win32_shards.py`** (`--check` verified `19` shards, `146` leaves, max generated LOC
**`1,270`**). Each shard is compiled with `--emit staticlib --rt-prefix <pfx>` (`--shard-opt s`,
`--shard-lto thin` on `--release`), keeping **`port-runner`** a single self-contained, Apple-only
Mach-O executable.

Every one of the `19` release shard archives stays **`< 16 MiB`** (total **`134,118,288` B /
`127.91 MiB`** at `14c35655a`, `+547,120` B vs. `e445c1938` `133,571,168` B; `+1,368` B vs.
`8bffc67af` `134,116,920` B from `libwdata.a` `6,785,152` B [`+64` B] and `libwnetras.a`
`8,759,312` B [`+1,304` B], with the other `17` untouched shards unchanged; min **`4.55 MiB`**,
max **`8.90 MiB`**):

| Shard package | `--rt-prefix` | Leaves | Domain scope | Release `.a` (MiB) |
|---|---|---:|---|---:|
| `win32-shard-kernel` | `wkernel` | `7` | Kernel32 & KernelBase extensions | `4.55` |
| `win32-shard-ntdll` | `wntdll` | `10` | NT native API, Advapi32, Sechost/CfgMgr, Crypt32 (safe), WinTrust | `7.90` |
| `win32-shard-user32` | `wuser32` | `9` | User32, ComCtl32, UxTheme, IMM32, MSCTF | `7.42` |
| `win32-shard-win32u` | `wwin32u` | `8` | Win32u NtUser/NtGdi syscall slices, GDI32 extensions | `7.21` |
| `win32-shard-gdi-d2d` | `wgdid2d` | `10` | GDI+, WIC, Direct2D, D3DX/D3DKMT, Text/UI, Print/Imaging | `8.06` |
| `win32-shard-shell` | `wshell` | `10` | Shell32, Shlwapi, SHCore, Shdocvw, Urlmon/Hlink, AppHelp | `8.90` |
| `win32-shard-ole` | `wole` | `8` | OLE32, OLEAUT32, PropSys, ATL/Legacy COM | `7.80` |
| `win32-shard-combase` | `wcombase` | `8` | ComBase, RPCrt4, WinRT core (`1..3`) | `7.21` |
| `win32-shard-winstor` | `wwinstor` | `8` | Windows.Storage WinRT slices (`a..f`), Web/XML | `6.67` |
| `win32-shard-mf` | `wmf` | `7` | Media Foundation (`mf`, `mfplat`, `mfreadwrite`) | `6.18` |
| `win32-shard-codecs` | `wcodecs` | `6` | MF codecs (`1..4`), DirectShow/VfW/MCI (`1..2`) | `5.79` |
| `win32-shard-audio` | `waudio` | `7` | WinMM, DirectMusic/ACM/Speech, FMOD/OpenAL, Gaming/DirectPlay | `5.90` |
| `win32-shard-gfx` | `wgfx` | `6` | WineD3D (`win32-wined3d-ext`), legacy Gfx (`1..3`), Vulkan/OpenCL/CUDA compute | `5.91` |
| `win32-shard-net` | `wnet` | `8` | Winsock, DNS, IPHelper, WinINet, WinHTTP, NetAPI32, AD/Cluster | `4.98` |
| `win32-shard-netras` | `wnetras` | `9` | Networking/RAS/SNMP/libcurl (`1..5`), MAPI32, InetComm | `8.35` |
| `win32-shard-dotnet` | `wdotnet` | `7` | .NET / CLR (`mscoree`, `mscorwks`, aux), ICU | `6.47` |
| `win32-shard-data` | `wdata` | `6` | MSI, ESENT, ODBC, WinSQLite3 | `6.47` |
| `win32-shard-diag` | `wdiag` | `7` | SetupAPI, DbgHelp, PDH, WER/WMI/Diagnostics (`1..3`) | `7.24` |
| `win32-shard-sysadmin` | `wsysadmin` | `5` | Devices/Storage/Power/KTM, OS Admin/WoW64, Middleware-2 (`libprotobuf`/`nvcloth`/`tbb`/`zstd`/`physx`) | `4.88` |

- **Optional `"unleased_hook": true`, `"lease_service": true`, and `"needs_guest_io": true` (`tools/gen_win32_shards.py`):**
  setting `"unleased_hook": true` generates a `try_bridge_unleased_<short>` pre-check before
  claiming the leaf's mutable `ShardPkgTable` slot lease (currently **`4`** leaves: `win32-icu-core`,
  `win32-mapi32-core`, `win32-rpcrt4-b`, `win32-t3-middleware-2`). Setting `"lease_service": true`
  (`577392802` onward; unchanged at **`92 / 146`** leaves across **`18 / 19`** shards; `wsysadmin`:
  `0/5`) generates a release/reacquire lease service around re-entrant guest callbacks so exports
  finish without tripping `BUSY re-entrant` (`ERROR_BUSY` = `170`). Setting `"needs_guest_io": true`
  is now complete at **`146 / 146` (`100.0%`)** across all **`19 / 19`** shards (up from `9/146` in
  Wave 28 via `e6a3134ee` + `192e89893` [`+27` -> `36/146`] + `a984c7ddd` [`+59` -> `95/146`] +
  `8bffc67af` [`+51` -> `146/146`]): adds shared `win32_rt_base.*_io` helpers, `64 MiB`
  `WaveGuestIo` chunking (`port-wave-abi/host_cb.blood`), `validate_spec` `bool` check in
  `tools/gen_win32_shards.py`, and `win32-d3dx-d3dkmt-ext`'s `win32_rt_base` dep, with **`0`**
  remaining non-`_io` cross-leaf shard calls and **`0`** non-`_io` caller-buffer string calls in
  sharded leaves (only `6` `.Unavailable` `direct_*` calls remain). *(Orthogonal layers still using
  raw `port_guest_mem`: `host_bridge*.blood` [`6,085` raw calls across `245` files] and `59`
  non-sharded `win32-*` packages.)*
- **Store headroom (`BLOOD_DB`):** on **`blood 0.0.26`** (`9f83b6527`), **`4.8G`** after the clean
  `19/19` release build (`1.4G` `check` DB); all `380` `k2-objects/` files stay `< 128 MiB` — max
  **`106.20 MiB`** (`111,355,697` B, **`21.80 MiB` headroom** under `128 MiB`,
  `scan-table.v22.release`). *(Historical `blood 0.0.25` at `8bffc67af` / `14c35655a`: **`4.5G`** after
  the clean `19/19` release build (`4,783,891,711` B at `8bffc67af`; `4.5G` at `14c35655a`);
  separate full-baseline test stores at `1a57147a2` totaled `8.0G` (`2.6G` dev across `42` calls +
  `5.4G` release across `30` calls; `8bffc67af` targeted test stores: `1.7G` dev + `2.7G` release;
  `check` DB `1.5G`, `lint` DB `1.5G`; `port-factory` DB `845M`; `d3d12-replay` DB `762M`). All
  `466` clean-build `k2-objects/` files stay below the `128 MiB` `MAX_OBJECT` cap — max
  **`109.97 MiB`** (`115,316,893` B, **`18.03 MiB` headroom**, `scan-table.v20.release`) at
  `14c35655a` (`110.06 MiB` / `115,406,006` B, `17.94 MiB` headroom at `8bffc67af`; `+173,538` B
  vs. `e445c1938` `115,143,355` B). However, **`4` non-`k2-objects` store blobs** still exceed
  `128 MiB` in `0.0.25` (measured at `8bffc67af`): `k2-cache/build/memo.pack` (**`2.56 GiB`** /
  `2,748,800,808` B), `k2-cache/selected/memo.pack` (`0.31 GiB`), `k2/objects` (`0.24 GiB`), and
  `k2-cache/build/cursor/objects` (`0.21 GiB`).)* **Profile isolation:** never mix `--release` and
  `--release --opt s --lto off` in one `BLOOD_DB`, and never run `blood test` in a DB after
  `blood lint` (triggers a stall or retired-K2 catalog refusal in `0.0.25`).
- **8 W2–W5 packages kept direct in `port-runner`:** `win32-crypt32-c` (`0x15`),
  `win32-ncrypt-ext` (`0x6B`), `win32-bcrypt-sspi-ext` (`0x6C`), `win32-t3-middleware-1` (`0x9E`),
  and `win32-t3-crypto-sec-{1,2,3}` (`0xA1..0xA3`) remain direct dependencies because they share
  `win32-bcrypt` (`Security`/`CoreFoundation`) or `port-zlib` (`-lz`) native handles/link flags;
  `win32-crt-residual-ext` (`0x70`) remains direct because it borrows `mut win32_crt.CrtState`.
- **`WaveHost` ABI v2 (`port-wave-abi`):** `MIT OR Apache-2.0` package (`caps: []`, companion
  `native/wave_host_cb.c` under `common: Link`, zero `libs`/`frameworks`/`lib_dirs`/`ld_flags` and
  zero `@indirect`/`std.Unsafe` so all 19 shards remain `--emit staticlib`-safe on macOS and
  `ios-arm64`). Defines:
  - The 8-symbol `@export` shard contract (`probe_bounds`, `set_host`, `create`, `export_count`,
    `get_export`, `contains_va`, `dispatch`, `destroy`, plus the 5 runtime hooks `<pfx>_*` from
    `--rt-prefix`), TLS `0..3` mirroring, and full 128-bit `xmm0..3` forwarding.
  - **Synchronous host callback dispatch** (`WaveHostReq` `224` B / `WaveHostRep` `96` B, flat
    `@repr(C, nopad)`) with **`184 / 184`** frozen live ops (`WAVE_OP_COUNT = 184`, incl. `0x1704`
    `WAVE_OP_SHARD_PEER_CALL`) plus `12` additive extensions (`6` prior: `0x1406`, `0x0006`,
    `0x1801`, `0x1802`, `0x0D09`, `0x1606`; plus `6` in Wave 25: `0x1109` `WAVE_OP_NET_MIB_OP`,
    `0x1607` `WAVE_OP_OPENCL_OP`, `0x1804` `WAVE_OP_WININET_OP`, `0x1901`
    `WAVE_OP_WIN32_KERNEL_STATE`, `0x1902` `WAVE_OP_CUPS_PRINT_OP`, `0x1903`
    `WAVE_OP_WIN32_COMPOSITOR_STATE`).
  - **`depth_enter` / `depth_leave`** nesting guards (`aspf_wave_depth_{enter,leave}` returning
    `true` on `0->1` / `1->0` transitions) and fail-closed `WAVE_HOST_BUSY_REENTRANT` (`-5`) on
    self-reentrant slot borrows.
  - **`GuestIo` 4 KiB subpage-safe I/O** (`RunnerGuestIo` / `WaveGuestIo`), protecting 4 KiB
    `PAGE_NOACCESS`/`PAGE_READONLY` sibling subpages inside 16 KiB Apple Silicon host pages
    atomically without partial writes.
  - **`10,957 / 10,991` (`99.69%`)** calibrated bridged shard host methods across the `19` shards
    at `8bffc67af` and `14c35655a` (`s25_calibrate.py`, `0/0/0/0` calibration diffs; `U->B=3,
    B->U=0` vs. `a19b82050` `10,954 / 10,991`, `0/0` between `8bffc67af` and `14c35655a` — completing
    **`15/15` deferred shard bridges**, **`0` deferred**, **`34` verified non-gap artifacts** ->
    **`10,991 / 10,991` real methods**, **`10/19`** shards strict `100.0%` adding `sysadmin` and
    `user32` to `gdi-d2d`, `gfx`, `net`, `ole`, `mf`, `diag`, `shell`, `codecs`):
    `initiate_system_shutdown` (`0x0C0C:34`, `b79f3b864`/`161ad5515`: macOS `NSAlert`
    `Cancel`-default -> `com.apple.loginwindow` `kAEShowRestartDialog`/`kAEShowShutdownDialog`
    [never silent reboot], iOS informative `UIAlertController`, headless fail-closed),
    `wlan_enum_interfaces` (`0x1109:43`, `b79f3b864`/`161ad5515`: macOS `SIOCGIFMEDIA`
    `IFM_IEEE80211` privacy-safe enum with `PORT_WLAN_ENUM=0` kill-switch, iOS honest empty list,
    zero SSID/BSSID/MAC, `9`-sibling `wlanapi.blood` `ERROR_NOT_SUPPORTED` consistency fix), and
    `winusb_open_device` (`0x1503:40..=43,49`, `8eb833c66`/`161ad5515`: opt-in `PORT_WINUSB=1`
    `winusb_iokit.{h,c}` non-seizing Tier-1 descriptor snapshot [`18/22` `WinUsb_*`], iOS
    fail-closed `ERROR_NOT_SUPPORTED`, `W29_PFX_USB = 0x0026_0004_0000_0000`). `KNOB_COUNT` rose
    `523 -> 525` (`PORT_WINUSB`, `PORT_WLAN_ENUM`), `WAVE_OP_COUNT == 184` stays unchanged, and
    `otool -L` added `+0` frameworks (`38/38` macOS, `44/44` iOS). Also **`0`** unintended `kind`
    collisions, **`0`** bit-63 tagged `kind` IDs, **`0`** raw hex `0x260E_` call sites, direct-slot
    `0x1704` **`multi_sccs = 0`** (`0x1D <-> 0x25` broken in `df6b68b4f`; `2` pre-existing
    inter-procedural wrapper-hidden SCCs `0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51`
    remain), and all **`7`** direct W2–W5 `*Host` services (`0x15`, `0x6B..0x6C`, `0x9E`,
    `0xA1..0xA3`, alongside `0x70`'s `RunnerCrtResidualHost`).
- **Cross-shard probing & runtime hardening:**
  - Async-signal-safe multi-probe-range registration (`ASPF_EXTRA_PROBE_RANGES = 64` in
    `port-guest-mem` + `port-signals`) registers every shard's probe bounds on startup so guest
    memory probes inside staticlib shards recover cleanly instead of faulting.
  - `SetUnhandledExceptionFilter` + Rust-parity `posix_exit_code` on unhandled `RaiseException`
    (`code & 0xFF`, or `1` when the low byte is `0`).
  - `KUSER_SHARED_DATA` (`0x7FFE_0000..0x7FFE_1000`) shadow-page read emulation on Apple Silicon
    (inside `__PAGEZERO`; writes, RMW, `LOCK`, `REP`/`REPNE`, executes, and straddles still fault
    `0xC0000005`).
  - `ExtHandle` (`port-runner/ext_cold.blood`) decouples cold extended/GPU state from `RunnerInner`
    to shrink its link-plan closure without adding actor hops on hot GPU paths.

### Compile-time per-app AoT pruning (macOS & iOS)

Because all `19` domain shard slots share one fixed ABI, omitted shards can be replaced at link
time with minimal C stub archives (`~2.2 KiB` each) with zero `port-runner` source edits:

- **`scripts/build_port_runner.sh`:** selects shards via `--dll-profile universal|minimal|shards:<csv>`,
  `--for-game <dir>` (with optional `--for-game-manifest` / `--manifest`), or `--shards-spec <json>`,
  honors `--db` / `BLOOD_DB` (enforcing per-checkout store root binding), compiles selected shards
  in parallel (`--shard-jobs 4` default using APFS-CoW clones of the sequentially warmed store;
  default `--shard-opt s`, `--shard-lto thin` on `--release`), and links `port_runner_cli.main`.
- **`tools/plan_game_shards.py`:** walks a game install's PE32+ import and delay-load tables
  (skipping symlinks and 32-bit PEs) to emit `required_shards.json` for `--profile domain` or
  `--profile exact`. With `--emit-exact-dir <dir>`, repacks only the required sharded leaf packages
  (`<= 12` per shard by default) into bespoke slot packages (e.g. `1/19` bespoke `wkernel` for Alan
  Wake 2, `53.98 MiB` total at historical `721a4519b`).
- **`port-factory prune-plan`:** native Blood implementation of the same planner, now aligned with
  `tools/plan_game_shards.py` including `skipped_symlinks` (`d42f70b17`).
- **`port-factory bundle-app --prune-dlls[=domain|exact]`:** integrates domain or exact shard
  pruning into macOS `.app` bundling (`port-factory bundle-plan` computes a dry-run bundle plan
  without writing files).
- **`port-factory ios-bundle`:** supports both `--plan` (strict reverse-DNS bundle ID validation,
  `ios >= 26.0`, zero-`MAP_JIT` empty entitlements XML, `.mobileprovision` inspection,
  `required_shards.json` + `ios_shard_flags.txt`) and full `.app`/`.ipa` build, sign, and verify
  (`d42f70b17`, `259f43999`; verified end-to-end at `8bffc67af` with signed `--require-static-aot
  --release`, `HelloProbe.app` `117M` / `HelloProbe` `122,480,080` B executable, `ios-verify` `9/9`,
  `codesign --verify --deep --strict` PASS, **`44/44`** Apple-only incl. `CryptoKit`, `0`
  `allow-jit`, `0` `U _aspf_*`, `2` pre-existing `U _dlopen`/`_dlsym` from
  `libport_ios_host_ios.a:prelink.o`, `ImageIO` + `AVFoundation` + `CryptoKit` + `MetalFX` linked,
  **`0`** forbidden libraries; device deploy skipped at `8bffc67af` as locked; `9acd22ebd` [Blood]
  and `df6b68b4f` [Rust `ios_bundle/device.rs`] map idle paired CoreDevice
  `disconnected -> available`, and at `1a57147a2` `HelloProbe.app` installed via
  `port-factory ios-install` [`rc=0`, `7.62s`] & uninstalled via `xcrun devicectl` [`rc=0`] on
  physical iPhone [`iOS 27.4`], with launch blocked solely by the device lock screen
  `FBSOpenApplicationErrorDomain 7`).
- **`scripts/build_ios_staticlibs.sh` & `port-ios-host`:** compiles requested domain shards with
  `--emit staticlib --target ios-arm64` (`MINOS=17.4`, plus minimal C stubs for omitted shards) and
  builds **`libaspf_cryptokit.a`** (`209,792` B, `arm64-apple-ios17.4`, `15` `_aspf_ck*` symbols)
  from `blood/native/cryptokit/` via `xcrun swiftc` + `xcrun ar`. With `--core --core-pkg
  port-ios-host`, it stages an APFS-CoW shadow copy of `blood/` with an isolated shadow `BLOOD_DB`
  and `libs`/`frameworks`/`lib_dirs`/`ld_flags` stripped (until upstream Blood adds `Ffi.ios`),
  builds `libport_ios_host_ios.a` (**`116.72 MiB`** / `122,392,232` B, `46.80 GiB` peak RSS with
  `--opt s` on `blood 0.0.26` at `9f83b6527`; `141`-pkg closure, `135.70 MiB` / `142,290,904` B at
  `8bffc67af` on `0.0.25`), runs `llvm-objcopy --globalize-symbol` + `ranlib` to expose
  `_port_static_aot_{register_desc,host_xfer}` as global `T` (`99dbec9cf`), and emits
  `ios_link_flags.txt` (`21` frameworks incl. `CryptoKit`, `ImageIO`, and `AVFoundation` + `4`
  libs: `-lz`, `-lresolv`, `-licucore`, `-lsqlite3`).
  `blood/packages/port-ios-host/` is the thin C-ABI `@export` facade over `port-runner` matching
  `ios/PortHost/PortHost-Bridging-Header.h` with all **`23/23`** bridging hooks implemented
  (`5905d6900`, plus `port_ios_log_path` and v6 static AOT adapter), exporting **`29`** `T`
  `_port_ios_*` symbols and **`2`** `T` `_port_static_aot_*` symbols (`1` intentional raw
  `U _aspf_ck_link_anchor` resolved by sibling `libaspf_cryptokit.a` -> `0` `U _aspf_*` in
  `HelloProbe`).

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

- **Read-only bundle & container isolation:** `port-runner` detects both macOS
  `<App>.app/Contents/MacOS/<exec>` and flat iOS `<App>.app/<exec>` bundles via
  `_NSGetExecutablePath`, ignores Finder `-psn_*` args, loads bundled `Resources/game.toml`,
  `Resources/Game`, `Resources/AotCache` (via `PORT_AOT_FALLBACK_DIR`), `Resources/ShaderCache`
  (auto-loaded with zero env vars), and embedded forward/export TSVs, refuses any writable path
  (`--drive-c`, `PORT_AOT_DIR`, `--emit-static-o`, `PORT_PSO_CACHE`) pointing inside `Contents/`,
  and routes mutable `drive_c`, `AotCache`, and `ShaderCache` under
  `$HOME/Library/Application Support/PortFactory/Containers/<bundle_id>/`. `bundle-app` rejects
  any host-specific `*.mtl4a` inside the bundle. Use `--precompiled-shaders` when bundling
  `--static-aot` apps to seed `Contents/Resources/ShaderCache/` and avoid cold macOS 27.3
  `MTL4Compiler` per-bundle `libraries.data` latency.
- **Deterministic PE bases:** `port-mapper` hints each module's preferred base and, when occupied
  (e.g. inside the dyld shared cache), probes a deterministic FNV-1a-seeded slot in
  `[0x90_0000_0000, 0xF0_0000_0000)` so offline AOT keys match across every run.
- **Static AOT packaging (`0.0.26` limitation):** `blood 0.0.26` still lacks an `Ffi.ios` field,
  rejects `--emit staticlib` on packages with active `-l`/`-framework` link flags, and restricts
  `ld_flags` (all native `c_sources` have been moved under `common:`, leaving `0` `macos:`-only
  `c_sources`). On macOS, `--static-aot` emits v7 `StaticAotModuleDesc` objects (`136` bytes,
  appending 128-bit `codegen_hash_lo`/`hi`) — prewarming extra DLLs (`--include-all-game-dlls`) in
  `.Mapped` (virtual RVA) layout at their deterministic FNV-1a slot with DIR64 relocations and
  supplying a non-binding `forced_bases` hint on dynamic `load_dll` (`35e52f55b`) — and links each
  `.aot.o` via `xcrun clang -arch arm64 -dynamiclib -Wl,-U,_port_static_aot_register_desc
  -Wl,-U,_port_static_aot_host_xfer` into signed `Contents/Frameworks/libaot_<stem>.dylib`, which
  `port-runner` `dlopen`s so `__mod_init_func` registers its descriptor into `port-guest-mem` (zero
  `MAP_JIT`). `bundle-app` also supports `--aot-dir`, `--precompiled-shaders`, and
  `--prune-dlls[=domain|exact]`, and persists `PortStaticExeBase` in `Info.plist` alongside
  `PortStaticAOTModules` so `port-runner` maps large `.exe` images at their compiled base
  automatically without `--static-exe-base`. On iOS, `scripts/build_ios_staticlibs.sh --core
  --core-pkg port-ios-host` stages a stripped shadow copy to emit `libport_ios_host_ios.a` and
  globalizes `_port_static_aot_*` via `llvm-objcopy --globalize-symbol` + `ranlib` (see
  [§9 Known Caveats](#9-known-caveats--honest-notes) for the remaining `--lto thin` `PMULL` crash).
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
  - `PORT_FAST_THUNKS` — default on (unless `-v`/`--verbose`); enables **`39`** zero-spill inline
    ARM64 `APFT` pinned fast thunks (`kernel32`/`ntdll` sync, TLS/TEB, and clock helpers, `7` FP
    CRT ops, plus `RtlQueryPerformanceCounter`, `msvcp140!_Thrd_{yield,id}`, `winmm!timeGetTime`,
    `GetCurrentProcess`, `GetCurrentProcessorNumber`, `EncodePointer`/`DecodePointer` using the
    per-context pointer cookie, and `tolower`; backed by `PinnedStubBank` [`<= 256` words =
    `1024` B], the embedded PIC `APFT` table at bank 0 `+1024`, and `ExtPinnedStubBank` at `+3456`).
  - `PORT_JIT_OPT` — bitmask controlling optional JIT lowering (`bit 1` atomic `cmpxchg`, `bit 4`
    `pshufd`/`vpshufd`), alongside `ldapur`/`stlur` folding, `ldp`/`stp` pairing, and `ro_bytes`
    `ldr_lit` folding.
  - `PORT_INTERP_LOOPS` / `PORT_INTERP_HW_TSO` — default off; opt-in (`=1`) data-only `FastOp` loop
    kernel optimizer (`34` `fast_loops` kernels) paired with the 256-entry 16 KiB ARM64 scalar
    interpreter (`aspf_interp_arm64_scalar_run`) and per-thread hardware x86 TSO gate
    (`PORT_INTERP_HW_TSO=1`, requires `PORT_INTERP_LOOPS`).
  - `PORT_AOT=0|1|2` — `0` disables `.aot` loading, `1` loads cached `.aot` files, `2` loads and
    enables background-worker AOT mode (use `--aot-only` / `PORT_AOT_ONLY=1` for AOT + interp only).
  - `--trace-exceptions` / `PORT_TRACE_EXCEPTIONS=1` — enables structured guest exception tracing
    (`[exc]` lines covering `enter`, `hw`, `wow64`, `seh`, `uef`, `subpage_av`, and `result`;
    `6b55ec7c4`, `6573f01b7`).
  - `tools/gen_blood_codegen_hash.py` (`python3 -B ... --check`) — regenerates/verifies the 128-bit
    SHA-256 codegen digest in `blood/packages/x86-aot-cache/codegen_digest.blood` (`71` files).
  - `tools/gen_win32_shards.py` (`python3 -B ... --check`) — regenerates/verifies the `19` domain
    shard packages (`146` leaves, max `1,270` LOC, optional `"unleased_hook"` / `"lease_service"` /
    `"needs_guest_io"`, with `bool` validation in `validate_spec`) from
    `blood/data/win32_shards.json`.
  - `tools/plan_game_shards.py` — offline PE32+ import/delay-load shard closure planner
    (`--profile domain|exact`, `--emit-exact-dir`).
  - `tools/gen_blood_ordinals.py` (`python3 -B ... --check`) — regenerates/verifies deterministic
    fixed-ordinal maps for `12` target Win32 DLLs (`gdiplus`, `oleaut32`, `comctl32`, `shlwapi`,
    `shell32`, `ole32`, `uxtheme`, `msi`, `ws2_32`, `user32`, `gdi32`, `advapi32`; `4` generated
    `ordinals_data.blood` files + `2` verified `dispatch.blood` tables), binding only already
    implemented named exports.
  - `tools/gen_blood_dll_tables.py` (`python3 -B ... --check`) — regenerates/verifies
    `blood/packages/port-dll-tables/{versioned_forwards_data,wine12_exports_data}.blood` from
    `blood/data/versioned_forwards.tsv` (`7,916` rows, `59` DLLs) and `db/wine12_exports.tsv`
    (`4,558` rows, `96` DLLs).
  - `tools/blood_guest_corpus.py` — standalone stdlib-only runner for Rust's headless Win64 guest
    corpus suites (`os`, `stubs`, `abi`, `wine`, `gpu`, `e2e`) against Blood's `port-runner`
    (forwards `PORT_AOT_OPT` through `PASSTHROUGH_ENV_KEYS`).

### `port-runner` windowing, GPU smoke & guest corpora status

All **211** non-base leaf `win32-*` packages are wired into `port-runner` (`65` direct + `146` via
the `19` Stage 3 `staticlib` domain shards; `0` omitted). **`win32-window`**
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

**Unmodified `tests/guest-corpus/os_guests/*.c` (`10 / 10` passing; relocated from `crates/port-loader/tests/os_guests/`)** — compiled with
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

Through `tools/blood_guest_corpus.py` (universal `19/19` release `port-runner`, `--mode aot-only`):
- **Non-Wine core (`8bffc67af` & `14c35655a`):** **`57 / 57` PASS** (`abi` `25/25`, `os` `24/24`,
  `e2e` `7/7`, `stubs` `1/1`, `7,655 ms` harness at `14c35655a`; `7,300 ms` at `8bffc67af`).
  Under `PORT_AOT_STRICT=fail` / `--mode aot-strict` (identical at both commits): **`52 / 57`**
  (`abi` `25/25`, `stubs` `1/1`, `os` `22/24` intentional trap tests, `e2e` `4/7` intentional
  `fail_loudly_*` controls; exact `5` exit-`87` parity).
- **GPU (`-j 1 --timeout 120`, `40` cases, `MTL_DEBUG_LAYER=1`, `14c35655a`):** **`40 / 40` PASS**
  (`127,657 ms` harness / `127.92s` real, `0` fail/skip/`compile_err`/timeout/`MTLDebug`; also
  `40/40`, `111,498 ms` harness at `8bffc67af`).
- **Wine (`-j 6 --timeout 20`, `1,651` cases, `1,651/1,651` cache hits):**
  - At **`14c35655a`** (`246,773 ms` harness / `247.08s` real): **`1,651 / 1,651` raw PASS**
    (`100.00%`, **`+5 / -0`** vs. `8bffc67af`, **`+0 / -0`** vs. `e445c1938`, `0`
    crash/timeout/skip/`compile_err`/`rc=0` non-pass/`UNIMPLEMENTED`/`BUSY`). **`1,748 / 1,748`**
    exiting core+GPU+Wine AOT-only runs verified `runtime_jit_compiles == 0` (+ `94/94`
    standalone). Standalone `93` audit: **`93/93` `rc=0`, `busy=0`, `unimpl=0`,
    `nz_rt_jit=0`** (`12.12s`). `zero_profile498` passed with `1` expected `BUSY re-entrant
    wwinstor` on `CPrivateProfileCache_Save` `0xffff400075000040` (`win32-winstorage-d` `#127`).
  - At **`8bffc67af`** (`237,418 ms` harness): `1,646 / 1,651` raw (`4` `win32-shard-data`
    slab-handle `GuestIo.probe` failures + `zero_mapi132` per-`u16` `20,148 ms` timeout, all `5`
    fixed in `14c35655a`); `zero_scn389` passed **`20/20` solo + `20/20` `-j 6`**, and
    `zero_sync538` passed `10/10` + `50/50` neighbors.

See [`docs/STATUS.md`](../docs/STATUS.md) for the full `1a57147a2` / `8bffc67af` / `14c35655a`
coverage breakdown, Alan Wake 2 (including `Static.app` / `StaticT1.app`), Spider-Man 2, and
Overwatch runs, and explicit per-commit baselines.

---

## 4. Graphics, Shader & OS Highlights

- **Backends & shims:** 4 Metal 4 GPU backends (`d3d12-*`, `vulkan-*`, `sm13-metal`, `opengl-metal`)
  paired with all 7 Win32 graphics shims (`win32-{dxgi,d3d10,d3d11,d3d12-com,d3d9,opengl32,vulkan}`),
  including a live **D3D10/10.1 COM runtime** (`win32-d3d10` backed by `win32-d3d11`, with
  `D3D10CompileShader`, `D3D10ReflectShader`, and `ID3D10StateBlock`).
- **`hlsl-dxbc`:** clean-room `MIT OR Apache-2.0` pure-Blood SM 4.0/4.1/5.0 HLSL compiler and
  linker (`caps: []`, zero FFI, retail MD5 signing via `dxbc-core`, standalone
  `rootsig_1_0`/`rootsig_1_1` blobs, module loading, and slot rebinding), wired into
  `win32-d3dcompiler` (`D3DCompile`, `D3DCompile2`, `D3DCompileFromFile`, `D3DLoadModule`,
  `D3DCreateLinker`) and `win32-d3d10`.
- **`cubin-metal` (`TRANSLATOR_VERSION = "v22"`):** clean-room `MIT OR Apache-2.0` pure-Blood CUDA
  fatbin v1 (`0xBA55ED50`) container parser (including pure-Blood `std.compress.zstd` fatbin
  decoding, `91ed685d1`) and PTX-to-MSL 4.0 compute shader translator (`caps: []`, zero FFI;
  `1b2b05a69`), extended in `73e43787b` with legacy PTX `3.7.x` lowering (`cvta.local`,
  `__assertfail`, format-aware `suld.b.2d`, `sust.b.2d.b64`), in `cbb7d5474` (`32` B `CudaSurfSlot`
  + `sured_faults` in `CudaObjTableHeader`) with native Metal 4
  `texture2d<ulong, access::read_write>::atomic_{min,max}` lowering for
  `sured.p.{min,max}.2d.b64.zero` (with `mem_texture` fence + `lower_bar` `mem_texture`,
  `R32G32_TYPELESS` UAV promotion to `RG32Uint` in `d3d12-resources`, `resolve_texture_view_info`,
  and fail-closed non-`RG32Uint` `sured_fault_mask()`), and in `b6d2d3825` with the
  `ptx_suld_bytes_2d` `noinline` fix (eliminating the AGX backend stall on `suld.b.2d`-heavy
  kernels). Wired into `port-factory cubin-audit` and `d3d12-replay` (`--ngx-audit`/`--dlssg-audit`;
  at `14c35655a`, `sass_only=0` on all `13` distinct on-disk DLLs: `9` listed **`1,120/1,120`**, all
  `13` **`1,566/1,566`**; `--nax both`: **`2,240/2,240`** & **`3,132/3,132`**, `zstd=24/48`).
  Declines raw SASS-only ELF cubins (`0` on disk) honestly with structured `CubinError` values.
- **`dlss45-metal` & ML compute bridges:** clean-room `MIT OR Apache-2.0` native Metal 4 DLSS 4.5
  (rrlite preset M/L) backend (`190efa8f2`, `caps: []` with `CommonCrypto` `CC_SHA256`, zero
  embedded weights), alongside isolated **`opendlss-nr-metal`** (`dd262af9a` / `a4fa67ef1`, `318`th
  package, `caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`, linked only by `d3d12-replay` for
  live `--nr-{bench,parity,compare}` while keeping `port-runner` and `port-ios-host` untouched;
  live `PORT_NR=1` hook intentionally not wired), paired with **`port-metal4` v5**
  `MTLTensor`/`MTL4MachineLearning*` (`ab2130afd`), **`metal-core`** `ml_tensor.blood`
  (`ResidentTensor`/`MlGraphPipeline`), **`d3d12-cmdlist`** `ml_ext.blood` (`124a2e446`), and
  **`d3d12-extras`** `cubin_rt.blood` (`d5f6cf3c0`) & `dlss45_rt.blood` (`83fdab7ce`).
- **Advanced Metal 4 pipelines:** live Metal 4 **GS + HS/DS** emulation for both SM 4/5 and DXIL
  SM 6.x, D3D10/11 stream-output GS, `validate_inactive_dsv` diagnostics (`a4f7a29e6`),
  **`MTL4FXFrameInterpolator`** wired for Streamline/NGX `.FrameInterp` (`e345dec5b`; live `128x128`
  test `w27_runner_frame_interp` PASS under `MTL_DEBUG_LAYER=1`), **`PORT_DXR`** (AS headers, GPU TLAS conversion, local root signatures, `StateObject`/
  `DispatchRays`, and bad-SBT execution fault parity [`4c7ba3ca6`]), end-to-end
  **`VK_KHR_ray_query`** on Metal 4, MoltenVK bridge with whole-program capture/direct-msl/
  cache-only store (`d9f22e9f3`, `d4d8b38d6`, `01d8257eb`), `d3d11_frame.png` / `vk_frame.png`
  readback, GPU-encoded indirect ICB pool + `DispatchMesh` indirect, and **`PORT_D3D12_TRACE`**
  (`AW2DTRC\0` v1) binary trace recording. `#13` `CounterHeap.pipeline_statistics` remains
  `Unavailable` (`ASPF_M4_ERR_UNSUPPORTED`: `MTL4CounterHeapType` defines only `Invalid` and
  `Timestamp`).
- **Shader translation parity (`8bffc67af`, `W29-S1..S5`):** Wave 29 landed FXC `hs_5_0` decoder
  fixes (`a49240b34`), lifted legacy DXBC GS/HS/DS/VS emitters from `d3d12-pipeline` to
  `dxil-stages/legacy_dxbc.blood` (`527ef2bc2`), cleared SM 6.6 `lib_6_6` blockers (`3bdb8ac2f`:
  empty `llvm.global_ctors`, `hostlayout.*` extern cbuffer, `1<<25`/`1<<30`/`1<<31`, covering RS
  `0x400`/`0x800`, global `TypedBuffer`), added `allow_linked_or_library` routing in `shader-hub` +
  `port-factory precompile-shaders` (`ded5f9b04`), and added sound single-wave convergence
  (`6a044898e`: `dx.op.117`, `OptHints.broadcast_loads` + `simd_broadcast(..., 0u)`,
  barrier-bracketed TGSM broadcast).
  - **Tracked DXIL (`DXIL_REQUIRE_METAL=1`):** **`390 / 392`** `tests/fixtures/dxil-metal/` (formerly
    `crates/dxil-metal/`; standalone `380/392`, stage-aware routed `390/392`) and **`588 / 590`** repo-wide (`1a57147a2`, locked by
    `native-dxil` `26/26` at `8bffc67af`; all `588` live Metal 4.0 compiled, `0` invalid; `2`
    intentional negative controls — intentionally rejected, not bugs: `split_sync.dxil`,
    `include_helpers.dxil`).
  - **Game PE32+ scans (`--translate-only`, `0` invalid/failed, `strict == compat`, `8bffc67af`):**
    AW2 **`1,437 / 1,767`** (`330` AMD AGS: `969/1,299` `dxil-sm6`, `243/243` `dxbc-sm45`,
    `225/225` `spirv`), SM2 **`3,241 / 3,242`** (`99.97%`, `100.0%` executable, `+75` vs. `v28`:
    `1,732/1,733` `dxil-sm6`, `1,279/1,279` `dxbc-sm45`, `230/230` `spirv`; sole `1` = `C5c` empty
    metadata-only `lib_6_6` stub `"empty DXIL library (0 functions, no RDAT function table)"`;
    `dstoragecore.dll` `30/30` strict & compat live Metal 4.0 `.metallib`), and OW
    **`736 / 892`** (`156` AMD AGS, `100.0%` non-AGS, `+4` vs. `v28`: `526/682` `dxil-sm6`,
    `203/203` `dxbc-sm45`, `7/7` `spirv`).
- **Tier-1 `.metallib` cache:** `port-runner` and `port-ios-host` intentionally omit `.Process` for
  iOS sandbox safety. On macOS, the thin `port-runner-cli` wrapper holds `.Process` and registers a
  non-blocking async Tier-1 `.metallib` worker pool (`a00bfdb46`, `632799e6d`) calling
  `xcrun metal`/`metallib` with shutdown drain (disabled under `PORT_SHADER_BACKEND=cache-only`).
  For `--static-aot` / iOS bundles, use `bundle-app --precompiled-shaders` for offline pre-bundling
  into `Contents/Resources/ShaderCache/` alongside live Tier-2 `MTL4Archive` files.
- **OS, text, TLS & middleware highlights:** Apple **CoreText/CoreGraphics DirectWrite**
  (`IDWriteFactory`..`IDWriteFactory7` in `win32-d2d`), optional `W3b` (`0x3D..0x42`) behavioral
  parity (`9840dd974` D3DX9/10/11 + `4f1d8d022` DirectWrite/D2D1/WIC/GDI+), Apple
  **`Network.framework` `nw_protocol_tls`** + public Apple **`CryptoKit`** `@_cdecl` staticlib
  (`blood/native/cryptokit/`, `libaspf_cryptokit.a`, ChaCha20-Poly1305 & RFC 8446 TLS 1.3
  memory-BIO, `0` private SPI, `52e9ca4e1`) for TLS 1.0–1.3 / Schannel / Authenticode & CryptoAPI
  (`win32-crypt32`, `win32-crypt-extra`, `win32-bcrypt-sspi-ext`), shared `CommonCrypto` digest
  helpers (`win32-bcrypt/digest.blood`, `0` `std.crypto` across `blood/packages/`, `03031b816`,
  `6573f01b7`), DirectStorage GPU copy uploader & Win32 event sync (`d819290be`), live RT-safe CoreAudio capture
  (`win32-audio`), live `ISteam*` vtable and callback bridging (`win32-steam`), clean-room
  `win32-pspc` (`17` signed-out `PsPcSdk.dll` hooks) + `512 MiB` MSI cap (`d42f70b17`),
  `set_last_write_time_ft` via `std.sys.Fs.set_times` (`utimensat`, `a00bfdb46`), `kqueue`
  Winsock reactor (`win32-ws2`), `win32-crypt32` `CryptDecodeObjectEx(0x48)`
  `CNG_RSA_PUBLIC_KEY_BLOB` (`73e43787b`), `x86-jit-exec` 4 KiB `SubpageCodeFetch`
  (`a0fc9aa48`/`3582b5acf`/`e445c1938`), strictly opt-in macOS-only `#if !TARGET_OS_IPHONE`
  `dlopen` bridges `ffmpeg_opt_bridge` (`PORT_FFMPEG_LIB_DIR`, exact `"LGPL version 2.1 or later"`
  check on every loaded dylib's `*_license()`) & `dotnet_opt_bridge`
  (`PORT_HOSTFXR_PATH`/`PORT_MONO_PATH`, zero system probing), and `port-ios-host` (`23/23`
  bridging hooks, `ios-arm64` staticlib facade).
- **Live-Metal test gating:** live-Metal shader tests guard on `find_metal_compiler()` and
  `DXIL_REQUIRE_METAL=1`, so CLT-only hosts skip cleanly while Xcode hosts compile live with
  `xcrun -sdk macosx metal -std=metal4.0`.

---

## 5. Workflow & Store Rules

Run all workspace commands **from `blood/`** (the directory containing `workspace.blood`):

```sh
cd blood
export PATH="$HOME/.blood/toolchains/v0.0.26:$PATH"
# Use separate isolated BLOOD_DB directories for check, lint, test, and release builds!
blood --db /tmp/aspf-check-db check --all-errors
blood --db /tmp/aspf-lint-db lint
# Run strictly ONE `packages/<name>` per invocation in a DB separate from `blood lint`
# (workspace-wide `--list` is plan-only and finishes in ~1.6s in 0.0.26; multi-package `blood test` runs risk `memo.a` bloat)
blood --db /tmp/aspf-test-db test packages/<name>
# Use a SEPARATE BLOOD_DB for `--release` tests vs. `--release --opt s --lto off` builds!
# For `packages/port-runner`, filter to a single test with `-k` (20.2–48.5 GiB RSS with --release on 0.0.25)
blood --db /tmp/aspf-rtest-db test packages/port-runner --release --timeout 300 -k 'tier1'
```

- **Never run `blood check`, `blood test`, or `blood load` inside a member directory**
  (`blood/packages/<name>`). Blood `0.0.26` writes `.blood/store-main/` into the current working
  directory when `BLOOD_DB` is unset instead of ascending to `blood/.blood/`, leaving a stray
  `<member>/.blood/` and causing cold recompiles. Scope a single package from `blood/` by path
  (`blood test packages/port-bytes`) or unique name (`blood test port_bytes` — prefer the path if
  a short name collides with a `std` method such as `sub`).
- **Isolate `BLOOD_DB` per checkout/worker, per build profile, & run sequentially.** Never point
  two checkouts or two concurrent `blood` commands at the same `BLOOD_DB` / `.blood/` store:
  concurrent runs abort with exit `2` (`source was superseded by a newer owner` / `superseded K2
  test selection`), and `--store-branch` does not work for parallel tests. **Never mix `--release`
  and `--release --opt s --lto off` in the same `BLOOD_DB`:** `blood 0.0.25` stalls when switching
  between those optimization profiles in one store (use distinct stores for `check`/`lint`,
  `port-factory`, release `port-runner`, dev `blood test`, and release `blood test`). Give every
  worker its own **git worktree** and a unique `BLOOD_DB` (or `--db /tmp/...`). Both
  `scripts/build_port_runner.sh` (which verifies the store's recorded checkout root and uses
  APFS-CoW clones for `--shard-jobs`) and `scripts/build_ios_staticlibs.sh` (which isolates an
  APFS-CoW shadow DB for `--core`) honor `BLOOD_DB` / `--db`. (`BLOOD_NO_VERDICT_CACHE=1` bypasses
  the verdict cache; `blood daemon` was retired in `0.0.26`.)
- **One `packages/<name>` per `blood test` invocation:** in `blood 0.0.26`, workspace-wide
  `blood test --list` is plan-only and finishes cleanly in **`~1.6s`** (`4,401` tests at
  `aa3119c38`; `1.64s` / `537 MiB` RSS measured on `9f83b6527`; it no longer hangs). For test
  execution, still loop sequentially with one `packages/<name>`
  argument per call because passing multiple packages to one `blood test` invocation triggers
  `memo.a` cohort bloat.
- **Staging `port-runner` shards & CryptoKit:** `blood check packages/port-runner` works without
  `prebuilt/`, while linking or testing `port-runner` / `port-runner-cli` requires staging the `19`
  `packages/port-runner/prebuilt/libw*.a` archives plus `libaspf_cryptokit.a` via
  `../scripts/build_port_runner.sh --shards-only` (or `--dll-profile minimal` for non-shard tests /
  `--test` / `--release`). All `19` release shards are `4.55–8.90 MiB` (`< 16 MiB`).
- **Peak memory of `port-runner` builds & tests:** on **`blood 0.0.26`** (`9f83b6527`),
  `port-runner`'s release build (`--shard-jobs 6`, `19/19` shards) peaks at **`46.76 GiB` RSS**
  (`219.79s`, `134.09 MiB`; `-8.4%` vs. `51.06 GiB` on `0.0.25`), `libport_ios_host_ios.a`
  (`--target ios-arm64 --opt s`) peaks at **`46.80 GiB` RSS** (`120.22s`, `116.72 MiB`; `-21.3%`
  vs. `59.43 GiB` on `0.0.25`), `port-factory` peaks at **`3.93 GiB` RSS**, and `d3d12-replay` at
  **`3.22 GiB` RSS**. On `0.0.25`, single-test `-k --release` invocations of
  `blood test packages/port-runner` peaked at `20.22–48.54 GiB` RSS at `1a57147a2` (5-test
  `subpage` hit **`75.06 GiB` RSS** at `8bffc67af`). Always pass `-k` (pre-checking with `--list`
  that `listed=1 picked=1`) for `packages/port-runner`, run sequentially, and iterate on leaf
  package tests and `blood check --all-errors` (`57.13s`, **`13.47 GiB` RSS** on `0.0.26` at
  `9f83b6527`) when possible. Prime each separate `blood test` `BLOOD_DB` with a single-package
  `blood check packages/<pkg>` (never run `blood test` on an empty DB or a DB previously used by
  `blood lint` or workspace-wide `blood check --all-errors`).
- **`RunnerBaseLayers` `needs` hygiene:** the upstream `blood 0.0.23` `dispatch` cap hit at `685`
  non-test `RunnerBaseLayers` clauses on `18ba3eba4` is **fixed in `blood 0.0.25`**, and
  `port-runner` keeps `priv fn` `needs` clauses narrowed (`545` non-test lines at `14c35655a`) for
  minimal compile-time closure.
- **`memo.pack` vs. `k2-objects/` size caveat:** on `blood 0.0.26` (`9f83b6527`), all `380`
  clean-build `k2-objects/` files remain `< 128 MiB` (max **`106.20 MiB`** / `111,355,697` B,
  `21.80 MiB` headroom, `scan-table.v22.release`; **`4.8G`** total after the clean `19/19` build).
  On `0.0.25` (measured at `8bffc67af`), `4` non-`k2-objects` store pack/object blobs still
  exceeded `128 MiB` (`k2-cache/build/memo.pack` **`2.56 GiB`**, `k2-cache/selected/memo.pack`
  `0.31 GiB`, `k2/objects` `0.24 GiB`, `k2-cache/build/cursor/objects` `0.21 GiB`; `scan-table.v20.release`
  `109.97 MiB` at `14c35655a`, `4.5G` total after the clean `19/19` build; `8bffc67af` targeted
  dev/release test stores `1.7G` + `2.7G`).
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
  `blood pkg add <name>` fetches lazily from `anomalyco/blood` tag `v0.0.26` into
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
  `deps`, Blood `0.0.26` stops treating `P` as a root (and rejects `entry:` root layer wiring on
  non-root dependency packages); if `P`'s tests `provide` a dependency's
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
    name: "port_runner_cli"
    version: "0.2.0"
    entry: "port_runner_cli.main"
    deps: [
        Dep { name: "port_bytes" }
        Dep { name: "x86_jit_exec", allow_ffi: true }
    ]
}
```

---

## 7. Verified Blood `0.0.26` Systems & FFI Rules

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
     `c_flags` still compile into `.a`) and pass `-l` / `-framework` flags from `clang` / Xcode —
     or emit `--emit cdylib` (which allows `frameworks` and hides the runtime).
   - When linking from an external host toolchain, set `MACOSX_DEPLOYMENT_TARGET=15.0` to match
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

7. **Security rule (TLS & cryptography):** Blood `0.0.26` warns that `pkg/tls`, `std.crypto`,
   BLAKE3 in `std.hash`, and `pkg/{bls,jwt,kzg,merkle,secp256k1}` are **unaudited — never use them
   for Schannel, certificate validation, or any production cryptography**. Back crypto/hashing/TLS
   with Apple `libSystem` (`CommonCrypto`, `arc4random_buf`), public Apple `CryptoKit` (via
   `blood/native/cryptokit/`), and `Security.framework` / `Network.framework`.

8. **Missing language features & companion shims (`blood/packages/<name>/native/`):**
   Blood `0.0.26` does **not** have inline `asm!`, `extern "win64"`, `@repr(C, packed)`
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

- `[1/10]`–`[6/10]`: zero submodules/gitlinks, `third_party/` untracked, `db/*.tsv` policy,
  Blood-native package boundaries (and zero tracked `.rs`/`Cargo.toml`/`Cargo.lock` post-cutover),
  zero tracked game binaries/assets/captures, zero personal machine paths or Steam64 IDs, and
  `db/stub_inventory.tsv` schema validation.
- `[7/10]`: optional `tools/opsdb.sh doctor --repo .` (pass `--doctor`).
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
  exact license filename literals in `port-factory` / `factory-bundle`, and the exact
  `"LGPL version 2.1 or later"` runtime check literal in `port-runner/native/ffmpeg_opt_bridge.c`;
  inside `blood/packages/win32-*/`, permits `LGPL-2.1-or-later` ports when the first 20 lines
  include both `// SPDX-License-Identifier: LGPL-2.1-or-later` and an explicit upstream
  copyright/origin comment (`3,184` files at `8bffc67af` / `14c35655a`).
- **Additional audited invariants (`8bffc67af` / `14c35655a`):** **`0`** non-comment `std.crypto` or `pkg/tls`
  references across `blood/packages/` (down from `10` pre-existing qualified non-keyed digest calls
  in `v25`, migrated to Apple `CommonCrypto` via `win32-bcrypt/digest.blood` in `03031b816` and
  `6573f01b7`), **`0`** private Apple SPI (`5` standard macOS-only POSIX `dlopen`/`dlsym` hits in
  opt-in `ffmpeg_opt_bridge.c` / `dotnet_opt_bridge.c`, matching `opencl_bridge.c` and
  `moltenvk_bridge.c`), `15/15` strong external `_aspf_ck*` (`0` weak) in `port-runner`
  from `libaspf_cryptokit.a` (fail-closed weak stubs in `win32-crypt32/native/crypt32_ck_stub.c`
  for standalone tests; `port-factory` links `14/14` Apple-only with `0` `CryptoKit`/`libswift*`),
  licensing per [§11 Licensing](#11-licensing), strict W^X (`PROT_RWX = 7`
  is defined only as a constant in `port-guest-mem/lib.blood:28`, and `VM_PROT_RWX = 7` in
  `factory-bundle/static_aot.blood:87` is used solely in `MH_OBJECT` `LC_SEGMENT_64` header fields
  — never passed to `mmap`/`mprotect`), and unaligned `port_guest_mem` access only.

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
| `32` | `d3d12-pipeline` | `GLOBAL_SLOT_RECIPE_WRITER` | Optional `RecipeWriter` handle |
| `33..35` | *unallocated* | — | Free |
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
- **Extended 41 bands (unique top 40 bits, `>= 16 MiB` apart, ASCII-mnemonic prefixes; `28` prior + `12` Wave W1 + `1` `win32-pspc`):**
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
  `0xFFFF_5053_5000_0000` (`win32-pspc`), `0xFFFF_5345_5400_0000` (`win32-setupapi`), `0xFFFF_5348_4D00_0000` (`win32-shell-misc`),
  `0xFFFF_5354_4D00_0000` (`win32-steam`), `0xFFFF_5359_4D00_0000` (`win32-system-misc`),
  `0xFFFF_5543_4900_0000` (`win32-ucrt-io`), `0xFFFF_5543_5300_0000` (`win32-ucrt-sys`),
  `0xFFFF_554E_4900_0000` (`win32-unicows`), `0xFFFF_5643_4D00_0000` (`win32-vcomp`),
  `0xFFFF_564B_5700_0000` (`win32-winevulkan`, forwards-only to `vulkan-1.dll`),
  `0xFFFF_574C_4400_0000` (`win32-wldap32`), `0xFFFF_5841_3200_0000` (`win32-xaudio2`),
  `0xFFFF_5849_4E00_0000` (`win32-input`).
- **W2–W5 16 MiB slots (`0xFFFF_4000_XX00_0000`):** `8` direct W2–W5 (`0x15`, `0x70`,
  `0x6B..0x6C`, `0x9E`, `0xA1..0xA3`) + `146` sharded W2–W5 across the `19` domain shards
  (`win32-shard-*`; see `blood/data/win32_shards.json`).
- **7 GPU shim bands (unique top 40 bits, `>= 16 MiB` apart):**
  `0xFFFF_4431_3000_0000` (`win32-d3d10`), `0xFFFF_4431_3100_0000` (`win32-d3d11`),
  `0xFFFF_4433_3900_0000` (`win32-d3d9`), `0xFFFF_4433_4400_0000` (`win32-d3d12-com`),
  `0xFFFF_4F50_4700_0000` (`win32-opengl32`), `0xFFFF_564B_3100_0000` (`win32-vulkan`),
  `0xFFFF_5744_5800_0000` (`win32-dxgi`).

### Top-byte handle tags (`<< 56`, `blood/packages/win32-*/`)

All 56 tag constants checked by `scripts/audit_repo_hygiene.sh` `[9/10]` (`55` primary + `1`
intentional `ASPF_WIN_TAG_WINDOW` alias; `53` distinct non-zero top bytes, `0` collisions; `0x00` is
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
| `0x76` | `'v'` | `win32-crypt32` | `HWVTSTATE_TAG` |
| `0x77` | `'w'` | `win32-ws2` | `WSA_EVENT_HANDLE_TAG` |
| `0x78` | `'x'` | `win32-crypt-extra` | `HSSPI_CTX_TAG` |
| `0x80` | — | `win32-ws2` | `WS2_TAG_OP` (`1ULL << 63`, `native/ws2_posix.c`) |

*(Note: in `port-runner`, `ExternalHandleHook.try_close` routes only `'T'`/`0x54` token handles so `CloseHandle` never touches `HDC`, `HKEY`, `HWND`, or `SOCKET`. `win32-kernel32`'s `K32_PIPE_HANDLE_TAG = 0x0000_0000_4000_0000` uses a 32-bit sign-extended named-pipe encoding with top byte `0x00`, distinct from the `<< 56` top-byte tags above. `port-runner`'s opt-in WinUSB bridge prefix `W29_PFX_USB = 0x0026_0004_0000_0000` likewise uses top byte `0x00` outside `win32-*/`.)*

---

## 9. Known Caveats & Honest Notes

### Explicit hard limits & `blood 0.0.26` caveats

1. **`ios-arm64` on `blood 0.0.26`:** `0.0.26` still lacks `Ffi.ios`, rejects `--emit staticlib` on
   packages with active `-l`/`-framework`/`lib_dirs`/`ld_flags`, and restricts `ld_flags` — so
   direct `--emit staticlib` fails on `port-runner` / `port-ios-host`; use
   `scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host`. In addition, `--lto thin` on
   `ios-arm64` still crashes `prelink` (`LLVM ERROR: Cannot select: v16i8 = AArch64ISD::PMULL` on
   `std.hash.crc32_from`, observed on `0.0.25`). Native `--emit staticlib` still localizes `_port_static_aot_register_desc`
   / `_port_static_aot_host_xfer` to `t`, which `scripts/build_ios_staticlibs.sh` resolves via
   `llvm-objcopy --globalize-symbol` + `ranlib` (`99dbec9cf`) until upstream adds native export. On
   macOS, static AOT continues to use signed `Contents/Frameworks/libaot_*.dylib`.
2. **`.Process` split & MoltenVK 1.4.0 guard:** `port-runner` (`140` pkgs) and `port-ios-host`
   (`141` pkgs) remain strictly `.Process`-free for iOS sandbox safety; `port-runner-cli` holds
   `.Process` on macOS for the async Tier-1 `.metallib` worker pool and async Windows PE
   `CreateProcess{A,W}` (`0x0908`, `e21d4d7bc`). `c6ec1e78d` added the MoltenVK 1.4.0 `1x1`
   swapchain `drawableSize` guard and patch (`6` files, relocated to `tools/moltenvk/`);
   the full `40`-case GPU corpus passed **`40/40`** in `--mode aot-only` (`MTL_DEBUG_LAYER=1`,
   `127.66s` harness at `14c35655a`, `0` `MTLDebug`).
3. **`WaveHost` v2, 19-shard bridges & Win32 behavioral parity:** all `184 / 184` frozen `WaveHost`
   v2 ops plus `12` additive extensions are live, `ord_distinct_va == 0u64`, and 19-shard bridging
   is at **`10,957 / 10,991` (`99.69%`)** (`15/15` deferred shard bridges wired, `0` deferred, `34`
   verified non-gap artifacts -> `10,991/10,991` real methods, `10/19` shards strict `100.0%`;
   `92/146` `lease_service`, **`146/146` `needs_guest_io`**, `4` `unleased_hook`). Honest bridge
   caveats: `token_default_privileges()` only seeds LUID `23` (not `19` `SeShutdownPrivilege`), so
   default-token `AdjustTokenPrivileges(SeShutdownPrivilege)` returns `ERROR_NOT_ALL_ASSIGNED`
   unless LUID `19` is already present; `WinUSB` Tier-1 (`PORT_WINUSB=1`) covers `18/22` exports
   (`4` transfer APIs `ReadPipe`/`WritePipe`/`ControlTransfer`/`GetOverlappedResult` remain
   `ERROR_NOT_SUPPORTED`); `WLAN` (`SIOCGIFMEDIA`, `PORT_WLAN_ENUM=0` kill-switch) also reports
   virtual `ap1`/`awdl0`/`llw0`/`nan0` `IFM_IEEE80211` interfaces alongside `en1` (iOS empty list;
   zero SSID/BSSID/MAC); and `host_bridge*.blood` (`6,085` raw calls) + `59` non-sharded `win32-*`
   packages remain orthogonal to `needs_guest_io`. At `14c35655a`, raw Wine is **`1,651 / 1,651`
   (`100.00%`)** (`1,748/1,748` core+GPU+Wine `rt_jit=0`), standalone `93` is **`93/93` `rc=0,
   busy=0`**, and `zero_profile498` passes with `1` expected `BUSY re-entrant wwinstor` on
   `CPrivateProfileCache_Save` `0xffff400075000040` (`win32-winstorage-d` `#127`). Direct-slot
   `0x1704` `multi_sccs = 0` (`2` pre-existing inter-procedural wrapper-hidden SCCs
   `0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51` remain). **`926`**
   `EXCEPTION_WINE_STUB` entries remain. `blood/packages/win32-*/` continues to mix
   `LGPL-2.1-or-later` Wine-derived ports (with per-file SPDX and origin headers) with clean-room
   `MIT OR Apache-2.0` code.
4. **Game, bundle & host hardware caveats (`1a57147a2` / `8bffc67af` / `14c35655a`):** Spider-Man 2
   reaches live Brooklyn gameplay + web-swinging (`1a57147a2`) on both `port-runner` (`.Async`,
   `MTL_DEBUG_LAYER=1`, `1,228` presents, `MessageBoxW=2`, `0` `MTLDebug`) and packaged
   zero-`allow-jit` `SpiderMan2.app` (`305.32s`, `2,091` presents, `rt_jit=0`, `0` `allow-jit`),
   with soft-edged dark rectangular foreground blocks, `8× [NxUpscaler] Failed to evalulate FSR,
   code = 3` / `0x80070057` on menu→gameplay transition, and a `live-ctl` `moveto` hover quirk on
   `2` startup screens; at `8bffc67af` (`90s`, cold cache), `PORT_DLSS=1 PORT_DLSS45=1` unlocks
   Streamline (`Result::eOk`, max `3` gen frames, `63` presents, `0` `MTLDebug`) while
   `nvngx_dlss*.dll` was not loaded yet (saved settings stayed `FSR`/`None`, and
   `sl.interposer.dll` is `builtin=true` in `game.toml`). Overwatch (`14c35655a`, `60s`,
   `--trace-exceptions`) exits `ExitProcess(1)` matching Rust parity (`32.56s`, `6.22B` steps,
   `45,319/45,319` exc, `subpage_av=457`; `8bffc67af` `-v` confirmed `WinVerifyTrust -> hr=0x0`
   and the honest Steam-not-running `MessageBoxW`; requires a live running Steam client for
   `SteamAPI_Init(2357570)`). AW2 (`1a57147a2`, not re-run in Wave 29) `Static.app`
   `required_shards.json` auto-selected `3` shards (`wnetras,wntdll,wsysadmin`) vs. the supplied
   `2/19` runner, `StaticT1.app` seeded `125` `.metallib`s (stripped `pso/`), and `univ_cold30` /
   `univ_warm45` saw elevated `lib` compile time (`366.5s` / `833.9s` vs. `aw2_cold30` /
   `aw2_warm45` `204 ms` / `169 ms`). On iOS (`8bffc67af`), `HelloProbe` carries `2` pre-existing
   `U _dlopen`/`_dlsym` symbols from `libport_ios_host_ios.a:prelink.o` (`0` added in Wave 29);
   physical iPhone deploy was skipped at `8bffc67af` (locked; prior `1a57147a2` install `rc=0` &
   `devicectl` uninstall `rc=0` succeeded on physical iPhone [`iOS 27.4`], launch blocked by lock
   screen `FBSOpenApplicationErrorDomain 7`). **`0`** `Developer ID Application` identities are
   installed (`1` `Apple Development`).
5. **Hardware shader & compute limits (`8bffc67af` / `14c35655a`):** tracked DXIL is **`390/392`**
   `tests/fixtures/dxil-metal/` and **`588/590`** repo-wide (`2` intentional negative controls —
   `split_sync.dxil`, `include_helpers.dxil`). Game scans leave `486` AMD AGS `0x7fff0ade` shaders
   (`330` AW2 + `156` OW) declined and `1` SM2 unsupported entry (`C5c` empty metadata-only
   `lib_6_6` stub `"empty DXIL library (0 functions, no RDAT function table)"`). Live DXR 1.0/1.1
   `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is wired via
   `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
   `CheckFeatureSupport`; `shader-hub` precompile stays offline translation/compile only; in Wave
   36, `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap buffers via
   `pf_rt_prepare_indirect` + `dispatch_threads_indirect` [bounded `max_command_count <= 4096`,
   `va_ranges <= 65_536`, non-DXIL-linked state object → `E_NOTIMPL`,
   `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow], and `d3d12-replay` supports DXR ops
   `115`/`116`, `DEFAULT`-heap indirect args/counts, `EXISTING_COLLECTION` `pExports`
   filter/rename, and SBT local-root `.Descriptor`/`.DescriptorTable` relocation, keeping legacy
   ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable` honestly
   `.Unsupported`). Pure zero-FFI `cubin-metal` (`v22`) now translates **`1,120/1,120`** (`9`
   listed) and **`1,566/1,566`** (`13` distinct), while raw SASS-only ELF `cubin` payloads (`0` on
   disk across all `13` distinct DLLs) remain declined; OpenDLSS-NR is now ported as isolated
   `opendlss-nr-metal` (linked only by `d3d12-replay` for live `--nr-{bench,parity,compare}`, with
   `--dispatch` and `--measure-dispatch` also live in `d3d12-replay`, and `--root-msc`/
   `--linear-msc`, guarded `PFCDSP` replay, and the optional live `PORT_NR=1` hook unwired).
   `games/alan-wake-2/crates/aw2-game` is archived on `legacy-rust`.

### Language & implementation notes

- **Blood `0.0.26` notes:**
  - Store vintage is `#33f2e756`; `blood daemon` was retired and foreign `--db` paths exit `2`.
    Non-root workspace dependencies cannot declare a standalone `entry:` (macOS CLI entry is
    `port_runner_cli.main`).
  - `blood build --symbols` emits DWARF v4 plus `.dSYM` bundles (verified clean with
    `dwarfdump --verify`).
  - `std.Box<T>` exposes `view_of` and `view_of_mut` for in-place mutation (`slot` is `priv`).
  - `is`-pattern bindings are immutable borrows (`cannot_mutate_immutable_borrow`): bind an
    explicit local copy (`let x = x`) for `Copy` payloads or take ownership via `std.mem.take` for
    affine payloads, then write back to the owner.
  - Workspace-wide `blood test --list` is now plan-only in `0.0.26` and finishes cleanly in
    **`~1.6s`** (`4,401` tests at `aa3119c38`; `1.64s` / `537 MiB` RSS measured on `9f83b6527`; no
    longer hangs). For test execution, multi-package
    `blood test` cohorts cause `memo.a` bloat, and mixing `--release` and
    `--release --opt s --lto off` in one `BLOOD_DB` (or reusing a DB after `blood lint`) stalls
    (observed on `0.0.25`); run strictly one `packages/<name>` per invocation with profile-isolated
    stores.
  - Store caps (`128 MiB` `MAX_OBJECT` companion frame, `16 MiB` `b2.core.blob.v1` blob) motivate
    Stage 3 `staticlib` domain sharding (`19` shards, all `< 16 MiB`; `113,172,952` B total on
    `0.0.26` at `9f83b6527`). On `0.0.26` (`9f83b6527`), all `380` clean-build `k2-objects/` stay
    `< 128 MiB` (max `106.20 MiB` / `111,355,697` B, `21.80 MiB` headroom,
    `scan-table.v22.release`), release `port-runner` peaked at `46.76 GiB` RSS (`134.09 MiB`,
    `219.79s`), `libport_ios_host_ios.a` at `46.80 GiB` RSS (`116.72 MiB`, `120.22s`),
    `blood check --all-errors` at `13.47 GiB` RSS (`57.13s`), `port-factory` at `3.93 GiB`, and
    `d3d12-replay` at `3.22 GiB`. On `0.0.25`, `4` non-`k2-objects` store blobs exceeded `128 MiB`
    (max `2.56 GiB` at `8bffc67af`), and single-test `-k --release` runs of `packages/port-runner`
    peaked at `20.22–48.54 GiB` RSS at `1a57147a2` (5-test `subpage` `75.06 GiB` RSS at
    `8bffc67af`). The `0.0.23` `RunnerBaseLayers` `685` `dispatch` cap is fixed in `0.0.25` (kept
    narrowed at `545` non-test lines).
  - `--emit staticlib --target ios-arm64` still lacks `Ffi.ios`, rejects active
    `frameworks`/`libs` in `Link` blocks, crashes `prelink` under `--lto thin`
    (`AArch64ISD::PMULL` on `std.hash.crc32_from`), and localizes
    `_port_static_aot_{register_desc,host_xfer}` as `t` (globalized by
    `scripts/build_ios_staticlibs.sh` via `llvm-objcopy --globalize-symbol` + `ranlib`).

- **`pspc.rs` vs `pspc.blood`:** Archived `legacy-rust:crates/port-loader/src/pspc.rs` (ported to
  `blood/packages/port-loader-diag/pspc_sdk.blood`) implements opt-in offline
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

The Blood workspace uses the repository's combined SPDX expression
**`(MIT OR Apache-2.0) AND LGPL-2.1-or-later`** (original code dual-licensed under
[`LICENSE-MIT`](../LICENSE-MIT) or [`LICENSE-APACHE`](../LICENSE-APACHE), plus
[`LICENSE-LGPL-2.1`](../LICENSE-LGPL-2.1) for the Wine-derived portions below; see
[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) for attributions and `LGPL-2.1` §6 relinking
terms):

- **Clean-room `MIT OR Apache-2.0` core packages:** all non-`win32` Blood packages outside the 6
  `port-manifest` files below (plus `blood/native/cryptokit/`) remain strictly clean-room
  `MIT OR Apache-2.0` (including the `MIT OR Apache-2.0` `lewton` 0.10.2 Vorbis port under
  `blood/packages/wwise-vorbis/lewton/`), plus the MIT-licensed `maanHimself/OpenDLSS-NR` port
  under `blood/packages/opendlss-nr-metal/`.
- **Wine-derived `LGPL-2.1-or-later` ports (`blood/packages/win32-*/`):** `LGPL-2.1-or-later`
  ports derived from Wine (or ReactOS/other `LGPL-2.1-or-later` references archived in
  `legacy-rust:crates/win32-rt/`)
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
- **Standalone binaries:** `port-manifest` (and `win32-*/` for `port-runner` / `port-runner-cli`)
  links statically into **`port-runner`** (built via `port_runner_cli.main`; `port-runner-cli`
  and `win32-pspc` sources are `MIT OR Apache-2.0`) and **`port-factory`**, so those executables
  follow the repository's combined `(MIT OR Apache-2.0) AND LGPL-2.1-or-later` license.
  `d3d12-replay` does not depend on `port-manifest` or `win32-*/` and links MIT-licensed
  `opendlss-nr-metal` with zero LGPL dependencies.
- **`db/wine12_exports.tsv`:** pure tabular `(module, symbol, ordinal, route, target)` metadata
  (`4,558` rows, parsed by `port-manifest/wine.blood` and embedded into `port-dll-tables` alongside
  `blood/data/versioned_forwards.tsv` via `tools/gen_blood_dll_tables.py`), not Wine source code.
- **Automated check:** `scripts/audit_repo_hygiene.sh` `[10/10]` enforces this boundary: outside
  `blood/packages/win32-*/`, it rejects `LGPL` / `Wine project authors` / `CodeWeavers` /
  `Julliard` tokens except in the 6 allowlisted `port-manifest` files, negated clean-room
  disclaimer comments, and the exact filename literals `"licenses/LICENSE-LGPL-2.1"` and
  `"LICENSE-LGPL-2.1"` in `port-factory` and `factory-bundle`, plus the exact
  `"LGPL version 2.1 or later"` literal in `blood/packages/port-runner/native/ffmpeg_opt_bridge.c`;
  inside `blood/packages/win32-*/`,
  any file carrying those markers must include both `// SPDX-License-Identifier: LGPL-2.1-or-later`
  and an explicit upstream copyright/origin comment in its first 20 lines; `SPDX-License-Identifier:
  GPL-` is rejected everywhere.
