# Factory CLI (`blood/packages/port-factory`), Ops DB, Win32 DB & Virtual Filesystem

`blood/packages/port-factory` (with helper packages `factory-{catalogs,doctor,bundle,ios-sign,json,report,store}`)
is the analysis, auditing, precompilation, and packaging toolkit for the port factory (`91`
canonical commands). Run it via `./tools/opsdb.sh <command>` (or directly via a built
`port-factory` binary; `tools/opsdb.sh` uses `$PORT_FACTORY` if executable, else `port-factory` on
`PATH`, else builds `port_factory.main --release --opt s` from `blood/` in an isolated `BLOOD_DB`,
`3.93 GiB` peak RSS on `blood 0.0.26`).

*(The legacy Rust `crates/port-factory` and `cargo opsdb` alias are archived on `legacy-rust`.)*

---

## 1. Architecture & Catalogs

`doctor` validates the checked-in `db/*.tsv` catalogs (`db/ops_x86_to_arm64.tsv`,
`db/win32_apis.tsv`, `db/isa_coverage.tsv`, `db/shader_formats.tsv`, `db/game_profiles.tsv`,
`db/stub_inventory.tsv`, `db/compatibility.tsv`, `db/a64_*.tsv`) and the `<!-- opsdb:catalog -->`
block in `docs/STATUS.md`. When `crates/` is absent (post-cutover), `doctor` validates
`db/win32_apis.tsv` and `db/stub_inventory.tsv` schemas directly without scanning `crates/`, and
skips disk-existence checks for archived `crates/...` source links.

| Component | Code & Data | What it does |
|---|---|---|
| **x86-64 → ARM64 Ops DB** | `blood/packages/factory-catalogs/ops_db_{gp,simd}.blood`, `db/ops_x86_to_arm64.tsv` | Groups mnemonics by implementation tier, with vector counts. [Current totals and known gaps](STATUS.md#catalog-totals) |
| **x86-64 ISA Coverage Ledger** | `blood/packages/factory-doctor/`, `db/isa_coverage.tsv` | Validates schema, `ops_db`, and live `x86-jit` `942/942` `Arm64` mnemonics. Exhaustive `iced_x86::Code` regeneration of `db/isa_coverage.tsv` is frozen from `legacy-rust`. Checked by `doctor`. |
| **A64 encoding forms and JIT emitter matches** | [A64 catalog](../db/a64_encodings.tsv), [emitter matches](../db/a64_emitter_matches.tsv) | Look up an Arm operation's encodings, operand fields and feature requirements, or find the form used by a JIT test word. [Verification and regeneration](DIAGNOSTICS.md#check-the-a64-words-emitted-by-the-jit) |
| **Win32 API DB** | `blood/packages/factory-catalogs/`, `db/win32_apis.tsv` | Canonical catalog indexing exports by DLL, symbol, ordinal and implementation kind. Supports `api-ms-win-*` normalization and `kernel32 ↔ ntdll` forwarding. |
| **PE Coverage Scanner** | `blood/packages/port-factory/`, `db/ops_profiles.tsv` | Disassembles any Windows x86-64 `.exe`/`.dll` and measures ARM64 JIT coverage, instruction mix, and Win32 import readiness. |
| **Offline `.aot` & PSO Prewarmers** | `blood/packages/x86-aot-cache/`, `port-factory {aot-prewarm,pso-prewarm}` | Drives `port-runner --prewarm-aot` to compile PE `.pdata` + exports + entry + static CFG closures into relocatable ARM64 `.aot` block caches ahead of launch, and drives portable `PsoManifest` inspection, `.app` bundle export (zero `*.mtl4a`), offline `MTL4Archive` prewarming, and strict archive-only cache-hit verification (`--verify`). |
| **Auditors** | `blood/packages/port-factory/`, `factory-report/` | Audits anti-cheat / direct syscalls / VEH traps, .NET CLR / ReadyToRun / Unity Mono / IL2CPP, desktop/GPU capabilities, embedded shaders, and known engine profiles (`db/game_profiles.tsv`, `db/shader_formats.tsv`). |
| **Steam Scanner & `.app` Bundler** | `blood/packages/factory-bundle/`, `factory-store/`, `port-factory` | Scans macOS/CrossOver/Heroic Steam libraries, runs `installscript.vdf` post-install, and packages self-contained macOS apps with [signed ARM64 code](OPTIMIZING_AOT.md#signed-apps). Use `--no-static-aot` for a prewarmed disk cache and JIT. |
| **iOS Bundler & Storage Optimizer** | `blood/packages/factory-bundle/`, `factory-ios-sign/`, `bink2-codec/` | Packages any Windows game into a signed ARM64 iOS `.app`/`.ipa` with static `.aot.o` code, trimmed runtime-only `ShaderCache/`, and opt-in storage optimization (`optimize-assets` / `ios-bundle --optimize-storage`). Calls `scripts/build_ios_staticlibs.sh` directly. |
| **Scaffolding & Prototype Rust AOT** | `cmd_scaffold.blood`, `cmd_aot_rust.blood` | `aot` / `aot-crate` remain in the CLI and emit standalone Rust snippets/crates; `scaffold-op` and `scaffold-dll` return honest errors when archived `crates/` is absent. |
| **Diagnostic & Verification Toolkit** | `port-factory`, `x86-verify`, `tools/debug/{x86_oracle,bisect_runtime,live_probe}.py` | Static runtime-hazard auditing (`runtime-audit`), offline differential verification (`verify-x86 --oracle`), Rosetta 2 x86-64 snapshot replay (`oracle`), knob-matrix + VA bisection (`bisect-runtime`), frame-paced game automation (`live-probe`), and `PORT_NAN_TRACE` runner (`nan-trace`). See [docs/DIAGNOSTICS.md](DIAGNOSTICS.md). |
| **Virtual Windows VFS** | `blood/packages/port-factory/`, `port-manifest/` | Maps standard Windows paths and env vars onto `~/Translator`. |

---

## 2. Everyday Commands

### Auditing a new game or binary
```sh
# 1. Measure x86-64 -> ARM64 instruction coverage (add --record to log to db/ops_profiles.tsv)
tools/opsdb.sh scan /path/to/Game/ --record

# 2. Check which Win32/CRT/middleware imports are implemented vs missing
tools/opsdb.sh win32-audit /path/to/Game/

# 3. Check for anti-cheat drivers, direct syscalls, .NET runtimes, and embedded shaders
tools/opsdb.sh anticheat-audit /path/to/Game/Game.exe
tools/opsdb.sh dotnet-audit /path/to/Game/
tools/opsdb.sh app-audit /path/to/Game/Game.exe
tools/opsdb.sh game-profiles /path/to/Game/Game.exe
```

### Offline `.aot` block-cache precompilation
```sh
# Prewarm ARM64 block caches (optionally chaining Metal 4 PSO prewarm + archive verification)
tools/opsdb.sh aot-prewarm /path/to/Game/Game.exe
tools/opsdb.sh aot-prewarm /path/to/Game/Game.exe --aot-dir /custom/cache --max-funcs 500
tools/opsdb.sh aot-prewarm --manifest games/<id>/game.toml --game-dir /path/to/Game --with-pso-prewarm --verify

# Offline Metal 4 PSO manifest inspect, prewarm into MTL4Archive, portable bundle export, and verify
tools/opsdb.sh pso-prewarm --manifest games/<id>/game.toml --verify
tools/opsdb.sh pso-prewarm --pso-manifest /path/to/pso_manifest --inspect --verify-blobs
tools/opsdb.sh pso-prewarm --pso-manifest /path/to/pso_manifest --export-bundle out/apps/Game.app --verify

# Equivalent direct port-runner invocation
./out/port-runner --pe /path/to/Game/Game.exe --prewarm-aot
./out/port-runner --prewarm-shaders --pso-manifest /path/to/pso_manifest --verify-pso-cache --json

# Measure combined static per-module AOT mapping + runtime AOT hit rate and residuals
tools/opsdb.sh aot-coverage /path/to/Game/ --report-json report.json --frame-breakdown breakdown.json --aot-dir /custom/cache
tools/opsdb.sh aot-coverage /path/to/Game/ --report-json report.json --strict --json
# Add --strict-arm64 to also fail on linear-.pdata non-Arm64 lowering residuals
```
Default cache directory: `~/Library/Caches/port-factory/aot` (override with `PORT_AOT_DIR`; reads
legacy `~/Library/Caches/aw2-port/aot` as a fallback when no env override is set).

The runtime queries optional ARM crypto, CRC, unaligned atomic, RCpc2, and floating-point
features before using the associated instructions. Dynamic cache keys include the detected
feature set. Signed static descriptors carry these bits into the target process, which rejects
an incompatible image before registering its blocks. Guest CPUID reads topology on the
executing thread, including the configured `PORT_NUM_CPUS` count. Leaf 0xD reports an
832-byte x87/SSE/YMM image with YMM upper halves at byte 576. Its state mask is independent
of the SIMD instruction families exposed for application dispatch.

### Syncing & querying the Ops and Win32 databases
```sh
# Query the canonical Win32 catalog (win32-sync returns an honest error when archived crates/ is absent)
tools/opsdb.sh win32-stats --search VirtualAlloc

# Ops DB & ISA coverage ledger queries (db/isa_coverage.tsv exhaustive iced_x86 regen is frozen from legacy-rust)
tools/opsdb.sh ops-db --sync
tools/opsdb.sh stats
tools/opsdb.sh isa-coverage
tools/opsdb.sh isa-coverage --json
tools/opsdb.sh list --category SIMD_FP
tools/opsdb.sh explain vfmadd213ps

# Verify all catalogs and docs/STATUS.md catalog totals stay consistent
tools/opsdb.sh doctor --repo .
```

### Diagnostic & verification toolkit (any Windows game / DLL)
```sh
# 1. Static runtime-hazard audit (ldmxcsr/FPCR, x87, AVX narrowing, approx-FP, lock-RMW, WaitOnAddress, RWX)
tools/opsdb.sh runtime-audit /path/to/Game/

# 2. Offline 4-tier differential verifier (Generic vs FastOp vs JIT vs AOT + linked CFG + Rosetta 2 oracle)
tools/opsdb.sh verify-x86 /path/to/Game/ --oracle

# 2.5. Headless boot-triage (launch port-runner headless, classify first blocker & point to owning crate)
tools/opsdb.sh boot-triage --manifest games/<id>/game.toml --game-dir /path/to/Game --args -nolauncher --timeout 30

# 3. Frame-paced automated probe & screenshot/log-regex reproducer
tools/opsdb.sh live-probe --manifest games/<id>/game.toml --game-dir /path/to/Game --script repro.txt --repeat 5

# 4. Execution-mode knob matrix & O(log N) PORT_AOT_SKIP / PORT_JIT_SKIP bisection
tools/opsdb.sh bisect-runtime --cmd "python3 tools/debug/live_probe.py ..." --bisect-range "Game.exe:0x1000..0x2000000"

# 5. Live NaN-birth tracer + Rosetta 2 x86-64 hardware oracle replay (supports --mxcsr override)
tools/opsdb.sh nan-trace games/<id>/game.toml --game-dir /path/to/Game --dump-dir out/snaps --run-oracle
tools/opsdb.sh oracle out/snaps/ --mxcsr 0x9fc0
```
See [docs/DIAGNOSTICS.md](DIAGNOSTICS.md) for the full 5-stage debugging workflow and env-var reference.

### Scaffolding new ops and Win32 DLLs
*(Note: `scaffold-op` and `scaffold-dll` remain in the CLI surface but target archived
`crates/` paths, so they return an honest error when `crates/` is absent.)*

### Shaders & Steam `.app` packaging
```sh
# Inspect, convert, or precompile standalone DXIL / DXBC / SPIR-V / WGSL shaders
tools/opsdb.sh shader-formats
tools/opsdb.sh shader-inspect path/to/shader.spv
tools/opsdb.sh shader-convert path/to/shader.spv --msl-out out.metal --out out.metallib
tools/opsdb.sh precompile-shaders /path/to/Game/
```

### Interactive Launcher, Steam Management & `.app` Packaging
```sh
# Launch the interactive local web UI (download Steam games, convert to .app, verify, copy to SSD)
tools/opsdb.sh launcher                              # development-only loopback web UI
tools/opsdb.sh launcher-app                          # builds double-clickable out/apps/ASPF.app

# CLI workflow: install native ARM64 DepotDownloader, download/repair Win64 Steam depot, port to .app
tools/opsdb.sh steam-setup
tools/opsdb.sh steam-scan
tools/opsdb.sh steam-download 2357570 --qr --validate
tools/opsdb.sh steam-port 2357570 --qr --copy-to /Volumes/MySSD

# Convert an existing game directory and verify/export the .app bundle
tools/opsdb.sh steam-convert /path/to/Game --format app --copy-game --out out/apps/Game.app
tools/opsdb.sh bundle-verify out/apps/Game.app --full
tools/opsdb.sh bundles
tools/opsdb.sh bundle-verify out/apps/Overwatch.app
tools/opsdb.sh bundle-export out/apps/Overwatch.app /Volumes/MySSD

# Acquire owned Windows builds from Epic Games Store (via Heroic's `legendary`) or pluggable stores,
# producing `port-acquire-manifest.json` for downstream `.app` packaging (see docs/ACQUISITION.md):
tools/port-acquire search "Title" --store epic --json
tools/port-acquire download <app_id> --store epic --dest /path/to/Game --platform windows --json

# Package for iOS with optional storage optimization (lossless | high | compact)
tools/opsdb.sh ios-bundle /path/to/Game --out out/ios/Game.ipa --target device --release \
  --bundle-shader-cache --optimize-storage high

# Or run standalone storage optimization (universal + optional [storage].archive_repacker)
tools/opsdb.sh optimize-assets /path/to/Game --out /path/to/Game_Optimized \
  --manifest games/alan-wake-2/game.toml --profile compact --dry-run
```

### ASPF for macOS

ASPF is a native SwiftUI front end for Apple Silicon on macOS 27 or later.
The developer build uses SwiftPM, Xcode and the Runtime SDK builder below.

```sh
scripts/build_aspf_app.sh --build-runtime-sdk --out out/apps/ASPF.app
# Reuse a trusted, previously built SDK
scripts/build_aspf_app.sh --runtime-sdk out/Runtime --out out/apps/ASPF.app
# Iterate on the UI without embedding the SDK
scripts/build_aspf_app.sh --debug --skip-runtime --out out/dev/ASPF.app
swift test --package-path macos/ASPF
PORT_FACTORY_BIN="$PWD/out/Runtime/bin/port-factory" swift test --package-path macos/ASPF
```

`launcher-app` delegates to the first command from a checkout. The default signature is
ad hoc. `--sign IDENTITY` signs nested tools, refreshes the SDK inventory and
seals ASPF. See [release and update checks](RELEASE.md) for DMG notarization.
A trusted folder explicitly chosen in Settings takes priority over the bundled
Runtime, followed by `PORT_RUNTIME_SDK`. Developers can instead set `PORT_FACTORY_BIN`.
For the live Swift test use a CLI that belongs to a checkout or a verified SDK.

Use Settings to check prerequisites and sign in. The Steam Web API key is optional
and stored in Keychain. The Library can also inspect a standalone Windows folder.
Build an unsealed Mac app to record shaders, then select its capture for sealed
or iOS builds. The iOS device installer needs a signed device `.app`. An `.ipa`
can be verified or exported. The Devices view reports matching profile dates,
which can include expired profiles.

`PORT_GAMES_DIR` overrides the managed storefront parent. Bundles default to
`~/Games/PortFactory/Apps` in the SDK. Repeat `bundles --dir DIR --json`'s
`--dir` option to include other output folders. For `steam-convert`, `ios-bundle`
and `bundle-export`, `--json` returns a schema-v1 completion envelope with
diagnostics on stderr. Use `estimate-storage --json` for the Mac payload
and `ios-bundle --plan --json` for the device plan.

One job runs at a time. Pending requests and history live in
`~/Library/Application Support/PortFactory/jobs.json`. Interrupted work requires
an explicit retry. Logs live in `~/Library/Logs/PortFactory/jobs`. Authentication
is interactive and separate from job history. Clearing caches removes recorded
shaders and AOT caches from app containers. Keep captures needed for future builds.

### Runtime SDK

Build the developer distribution with **Blood `0.0.26`** (high-RAM Apple Silicon Mac, `>= 64 GiB`),
Python 3, Xcode, and its Metal toolchain. `scripts/build_runtime_sdk.sh` stages Blood's `3`
binaries (`bin/port-runner`, `bin/port-factory`, `bin/d3d12-replay`, `24` required entries total —
the `9` Rust-only shader-kit/launcher tools and `libport_loader.a` are retired to `legacy-rust`).
The iOS device staticlibs (`lib/ios/libport_ios_host_ios.a` and `lib/ios/libaspf_cryptokit.a`) are
included when the iPhoneOS SDK is installed. Use `--with-ios` to require them or `--without-ios`
to omit them.

```sh
scripts/build_runtime_sdk.sh --with-ios out/Runtime
out/Runtime/bin/port-factory sdk-verify out/Runtime --json
PORT_RUNTIME_SDK="$PWD/out/Runtime" (cd blood && blood --db /tmp/aspf-sdk-test test packages/port-factory -k runtime_sdk)
```

Keep the entire directory together, for example under
`ASPF.app/Contents/Resources/Runtime`. Run its `bin/port-factory` from any directory.
Use `--runtime-sdk DIR`, `--shader-kit DIR` or `PORT_RUNTIME_SDK` to select it explicitly.
Legacy flat shader kits still use `--shader-kit` and their own SHA256SUMS inventory.
Development commands can select a checkout with `--workspace DIR` or `PORT_WORKSPACE`.

`sdk-info --json` reports the active mode and verification result. SDK verification
checks the file inventory and ARM64 targets, plus the loader ABI and compiler
identity in the host runner and each archive. The recorded shader namespace is
the strict macOS 27 native namespace for the build toolchain. Mobile shader
recipes retain their target-specific namespaces. Authenticate the distribution
separately. Recreate the inventory after any signing change to an SDK binary.

`setup-check --json` reports prerequisites in `data.prerequisites`. Its USB flag
requires a paired, available wired device in Developer Mode. Signing and storage
are checked for each app. Device bundles can be verified offline with
`ios-verify Game.app --allow-adhoc`. An ad-hoc app cannot be installed on an iPhone.
`--ios-staticlib FILE` or `PORT_IOS_STATICLIB` can select an archive and `PORT_RUNNER`
selects the host runner. SDK overrides must match the recorded digests.

### macOS app requirements and runtime state

Both development and sealed apps target Apple Silicon, Metal 4 and macOS 27.0 or later.
The built-in converter (`PORT_SHADER_COMPILER=native`) uses Xcode’s Metal tools for
development apps and for offline macOS and iOS compilation. Apple MSC and DXILConv
are optional. Sealed apps omit the compilers. Vulkan still needs MoltenVK.

For reference tests, opt into `PORT_SHADER_COMPILER=msc` or `prefer-native` on macOS.
Use `port-factory install-msc FILE.pkg --json` with an Apple-signed package or set
`METAL_IRCONVERTER_DYLIB`. Reference conversion of legacy DXBC needs `libdxilconv.dylib`.
Only these policies permit `--bundle-msc` for local use. Do not redistribute Apple software.
The `msc_mode` check in `bundle-verify` distinguishes `native-no-msc`, `sealed-no-msc`,
`host-msc-opt-in` and `bundled-msc-local-only`.

Both `steam-port` and `steam-convert` accept `--manifest FILE`. Use game-relative paths for
`exe` and `working_dir`. The guest starts in the executable's directory when `working_dir`
is absent. The `[launch_env]` table supplies guest variables only. Use `--no-static-aot`
to select disk caching and JIT. Use `aot` or `aot-crate` for prototype Rust translation.
App builds launch `port-runner` with signed `Contents/Resources/launcher.json` (the legacy
`port-game-launcher` binary was retired to `legacy-rust`).

The packager filters redistributable installers and writes Steam metadata into the
staged payload. Rebuilding an existing development app requires a volume supporting
atomic directory exchange. Sealed builds require a new output. Runtime caches and
the virtual C drive live under
`~/Library/Application Support/PortFactory/Containers/<bundle-id>/`, or the temporary
directory without `HOME`. Existing `TRANSLATOR_HOME` and `AW2_DRIVE_C` overrides still apply.
The bundled caches are read-only seeds. A successful local verification does not
establish notarization, Steam IPC access or compatibility with a different GPU family.

### Prototype Static Rust AOT (small C-leaf DLLs only)
For large games, `x86-runtime`'s ARM64 block JIT + `.aot` machine-code cache is the primary engine.
For small self-contained C libraries (such as `zlib1.dll`), `port-factory` also includes an
experimental PE → Rust transpiler (`aot` / `aot-crate`). At runtime, `port-runner` only activates
compiled Rust AOT entries flagged `aw2_aot_entry_fully_lowered` so partially lowered functions fall
back safely to `x86-runtime`.

```sh
tools/opsdb.sh aot /path/to/zlib1.dll --out out/zlib1_aot.rs
tools/opsdb.sh aot-crate /path/to/zlib1.dll --out out/aot_zlib1
```

---

## 3. Standardized `~/Translator` Virtual Filesystem

All Windows user and system paths resolve under `~/Translator` by default (override with
`TRANSLATOR_HOME`, `AW2_DRIVE_C`, or `--drive-c <DIR>`). Add custom drive/folder mappings with
`--mount "D:\Mods=/path/on/mac"` or `PORT_MOUNTS`.

| Windows Path / Known Folder / Env Var | macOS Host Directory |
|---|---|
| `C:\users\<user>\Documents` (`FOLDERID_Documents`) | `~/Translator/Documents` |
| `C:\users\<user>\Desktop` (`FOLDERID_Desktop`) | `~/Translator/Desktop` |
| `C:\users\<user>\Downloads` (`FOLDERID_Downloads`) | `~/Translator/Downloads` |
| `C:\users\<user>\Saved Games` (`FOLDERID_SavedGames`) | `~/Translator/Saved Games` |
| `C:\users\<user>\Pictures` / `Music` / `Videos` | `~/Translator/{Pictures,Music,Videos}` |
| `C:\users\<user>\AppData\Roaming` (`%APPDATA%`) | `~/Translator/AppData/Roaming` |
| `C:\users\<user>\AppData\Local` (`%LOCALAPPDATA%`) | `~/Translator/AppData/Local` |
| `C:\users\<user>\AppData\LocalLow` | `~/Translator/AppData/LocalLow` |
| `C:\users\<user>\AppData\Local\Temp`, `C:\Windows\Temp` (`%TEMP%`) | `~/Translator/Temp` |
| `C:\ProgramData` (`%ProgramData%`) | `~/Translator/ProgramData` |
| `C:\Program Files`, `C:\Program Files (x86)` | `~/Translator/Program Files`, `~/Translator/Program Files (x86)` |
| `C:\users\Public` (`%PUBLIC%`) | `~/Translator/Public/{Documents,Desktop,Downloads,Pictures,Music,Videos}` |
| `C:\Windows` (`%SystemRoot%`) | `~/Translator/Windows/{System32,SysWOW64,Fonts,Temp}` |
| `C:\users\<user>` (`%USERPROFILE%`) | `~/Translator/Profile` |
| `C:\` (fallback root) | `~/Translator/drive_c` |
| `Z:\` | `/` |

Test path resolution anytime without launching a game:
```sh
tools/opsdb.sh vfs-resolve "%USERPROFILE%\Documents\My Games\save.dat" --mount "D:\Mods=/tmp"
```

## Readiness for one game

On Apple Silicon macOS, run the following against an installation or a single executable.
The scan reads PE metadata and decodes instructions without loading or executing the game.

```sh
tools/opsdb.sh readiness /path/to/game
tools/opsdb.sh readiness /path/to/game/Game.exe --json
```

Directory mode scans regular PE candidates recursively, including extensionless MZ files.
Single-file mode follows adjacent imported DLLs and the forwarders those imports use. Both preserve relative
paths and report unscannable images. Directory symlinks are skipped. Package lookup checks
the importer's directory and the package root with the default DLL overrides. Runtime
search-path changes, custom manifests, dynamic imports and unpacked code need a boot trace.

- **CPU.** The scanner walks file-backed executable sections, restarting at the entry point, exported RVAs,
  TLS callbacks and `.pdata` boundaries so leaf code outside function tables is included. Each decoded operand
  form goes through the runtime lowerer. A generic dispatch with no interpreter handler is
  listed as `unimplemented` (exit 86 if reached with fail-on-unimplemented enabled).
  `interpreter_only` identifies handled fallbacks. Guest traps and syscall boundaries have
  a separate informational row. MMX operands use their own interpreter dispatch. A guest
  that changes MXCSR can also select software floating-point paths at runtime.
  Shared EVEX/MVEX forms with narrower handlers are marked
  `unverified_form`. Each row gives the mnemonic, encoding form, static count and first RVA.
- **CPUID.** An unimplemented form lists `advertised_but_unimplemented` when all its mapped
  feature bits are set by the shared guest CPUID query on the scanning host.
  A binary can contain optional CPU
  dispatch paths or embedded data. Static hits measure neither reachability nor execution frequency.
- **Imports.** Every eager and delay-load IAT slot records its DLL, name or ordinal, binding
  and implementation kind. Builtins use the Win32 catalog and matching stub inventory sites.
  A `shipped` binding resolves to a guest export. Forwarders inherit the final target's kind.
  A catalog entry marked `real` describes source classification. Guest tests establish behavior.
- **Ranking.** Unimplemented instructions and missing imports come first, then failing,
  stubbed and partial exports, uncertain forms and interpreter costs. Site count breaks ties
  within a class. Use the listed image paths and RVAs to select a guest test or boot probe.

JSON uses the schema-v1 envelope. Its data contains `assessment`, `ranked_findings`,
`binaries` and `unscanned`. Exit 1 means the scan was incomplete, 5 means it found a potential
exit-86 instruction, and 3 means it found an unresolved import. Exit 0 can still include
degraded paths. See the assessment and findings before selecting a game for live verification.

---

## 4. Exhaustive x86-64 ISA Coverage Ledger (`isa-coverage`)

On Apple Silicon macOS, `tools/opsdb.sh isa-coverage [--json] [--sync]` enumerates every
`iced_x86::Code` variant in 64-bit mode, lists excluded encodings with explicit reasons
(`non_instruction`, `mode16_32_only`, `d3now`, `xop_tbm`, `knights_mvex`, `privileged_vmx_sgx`),
synthesizes representative `reg` and `mem` forms from `OpCodeInfo` (round-tripped through
`iced-x86`'s 64-bit encoder/decoder), and classifies every form through
`x86_runtime::emu::instruction_lowering`:

| Class | Meaning |
|---|---|
| `Arm64` | Lowered to `FastOp` and compiled to native ARM64/NEON in JIT & `.aot` |
| `FastInterpreter` | Lowered to `FastOp` but executed in the pre-decoded fast interpreter |
| `MmxDispatch` | Legacy MMX / MMX-aliased op routed through `emu/mmx.rs` |
| `GenericDispatch` | Generic `iced-x86` interpreter dispatch (or unimplemented) |
| `Boundary` | User-mode guest trap/syscall boundary (`int3`, `int1`, `int`, `ud0..2`, `syscall`, `sysenter`) |

The canonical ledger is checked in at [`db/isa_coverage.tsv`](../db/isa_coverage.tsv) and verified
for drift by `tools/opsdb.sh doctor`. Any `CpuidFeature` advertised by the guest CPUID profile that
still has non-`Arm64` (non-`Boundary`) forms is flagged under `advertised_but_unimplemented`, and
unit test `isa_coverage::tests::advertised_cpuid_features_have_no_unjustified_non_arm64_forms`
fails if any advertised extension regresses or falls outside the explicit, justified allow-list
(and fails if a completed extension is not removed from the allow-list).

```sh
tools/opsdb.sh isa-coverage          # human-readable summary by CpuidFeature and catalog family
tools/opsdb.sh isa-coverage --json   # versioned JSON envelope for dashboards/CI
```
*(Exhaustive `iced_x86` regeneration of `db/isa_coverage.tsv` is frozen from `legacy-rust`; Blood
`isa-coverage` validates schema, `ops_db`, and live `x86-jit` `942/942` mnemonics.)*

---

## 5. Guest CPUID Contract & ISA Extension Decision Table

`blood/packages/x86-cpu/` (and `x86-exec` / `factory-doctor`) enforces an **honest-CPUID contract**:

- Every set CPUID feature bit on leaves `1`, `7.0`, `7.1`, `0xD.1`, `0x8000_0001`, and
  `0x8000_0008` is explicitly mapped and audited against `x86_runtime::emu::instruction_lowering()`.
- `XCR0` (`xgetbv` with `ECX=0`, Leaf `0xD.0`, and `GetEnabledXStateFeatures()`) is strictly `0x7`
  (`x87 | SSE | AVX`, 832-byte XSAVE image with YMM upper halves at offset `576`).
- Host-accelerated extensions (`AES` + `VAES`, `PCLMULQDQ` + `VPCLMULQDQ`, `SSE4.2`, `SHA-NI`) are
  dynamically gated on the host's detected ARM64 feature bits (`HostFeatures`).
- Any extension that is not natively implemented in JIT/AOT stays **unadvertised** (CPUID bit = `0`).

### ISA Extension Decision Table

| Extension | CPUID Bit | Decision | Native JIT/AOT Lowering & Rationale |
|---|---|---|---|
| **GFNI** (`gf2p8mulb`, `gf2p8affineqb`, `gf2p8affineinvqb`, Legacy + VEX 128/256) | Leaf `7.0` ECX:8 | **Implemented & Advertised** | Baseline ARMv8.0 NEON (`cmlt`/`shl`/`and`/`eor` GF(2⁸) mod `0x11B` mul & `x^254` inversion; `tbl`+`cnt.16b` 8×8 bit-matrix affine transform). Preserves YMM[255:128] on Legacy SSE, zeroes on VEX.128. |
| **AVX-VNNI** (`vpdpbusd`, `vpdpbusds`, `vpdpwssd`, `vpdpwssds`, VEX 128/256) | Leaf `7.1` EAX:4 (`7.0` EAX=1) | **Implemented & Advertised** | Baseline ARMv8.0 NEON (`uxtl`/`sxtl`+`mul.8h`+`saddlp.4s`+`addp.4s`+`add`/`sqadd`; `vpdpwssds` widens `smull`/`smull2` via `saddlp.2d`+`sxtl.2d`+`sqxtn.4s` so `(-32768)²+(-32768)² = +2³¹` saturates accurately). |
| **VAES (256-bit)** (`vaesenc`, `vaesenclast`, `vaesdec`, `vaesdeclast`, VEX 256) | Leaf `7.0` ECX:9 (host `AES`) | **Implemented & Advertised** | Dual-lane 128-bit hardware `aese`/`aesmc`/`aesd`/`aesimc` + `eor`, gated on `HostFeatures::AES`. |
| **VPCLMULQDQ (256-bit)** (`vpclmulqdq`, VEX 256) | Leaf `7.0` ECX:10 (host `PMULL`) | **Implemented & Advertised** | Dual-lane 128-bit hardware `pmull.1q`, gated on `HostFeatures::PMULL`. |
| **SERIALIZE** (`serialize`) | Leaf `7.0` EDX:14 | **Implemented & Advertised** | Full instruction + memory serialization via `dsb ish; isb` with zero GPR/flag/vector side effects. |
| **RDRAND / RDSEED** (`r16`/`r32`/`r64`) | Leaf `1` ECX:30 (`RDRAND`), Leaf `7.0` EBX:18 (`RDSEED`) | **Implemented & Advertised** | Backed by Darwin `getentropy(2)` (kernel CSPRNG / hardware TRNG; Apple Silicon M-series lacks ARM `FEAT_RNG`/`RNDR`) via zero-relocation `JitScratch::entropy_fn` helper. Sets `CF=1` on success, `dst=0`/`CF=0` on failure, and always clears `OF=SF=ZF=PF=0`. |
| **BMI1 / BMI2 / LZCNT / POPCNT / ADX / MOVBE / SHA / AES / PCLMULQDQ / SSE3 / F16C / FMA** | Leaves `1`, `7.0`, `0x8000_0001` | **Implemented & Advertised** | Audited across all 64-bit operand sizes, reg/mem variants, and high-8 register forms (`crc32 r32, ah/ch/dh/bh` and `reservednop` closed in this slice). Zero non-`Arm64` forms remain. |
| **FSGSBASE** (`rdfsbase`, `rdgsbase`, `wrfsbase`, `wrgsbase`) | Leaf `7.0` EBX:0 | **Unimplemented & Unadvertised** | On Windows x64, `GS` points to the Win32 TEB (`JitScratch::teb`), and `Cpu` has no guest `FS` base field. Allowing arbitrary user-mode `wrgsbase` would corrupt TEB/TLS/SEH invariants across `win32-rt` thunks and JIT `%gs:` loads. |
| **WAITPKG** (`umonitor`, `umwait`, `tpause`) | Leaf `7.0` ECX:5 | **Unimplemented & Unadvertised** | Apple Silicon user mode has no equivalent to x86 address-monitored store wakeups or `IA32_UMWAIT_CONTROL` C-state deadline capping; emulating with `wfe`/`yield` would expose dishonest timing/wakeup behavior. |
| **PKU / OSPKE** (`rdpkru`, `wrpkru`) | Leaf `7.0` ECX:3,4 | **Unimplemented & Unadvertised** | Darwin/ARM64 does not expose x86-style per-page 4-bit user protection keys (PKRU) in hardware page tables; implementing dummy register read/write without MMU enforcement would be dishonest. |
| **AVX-IFMA** (`vpmadd52luq`/`huq`, VEX) | Leaf `7.1` EAX:23 | **Unimplemented & Unadvertised** | Post-2024 Sierra Forest / Arrow Lake extension with no shipping PC game demand; remains cleanly unadvertised. |
| **AVX-VNNI-INT8** (`vpdpb{u,s}{u,s}d[s]`, VEX) | Leaf `7.1` EDX:4 | **Unimplemented & Unadvertised** | Post-2024 Sierra Forest / Arrow Lake extension with no shipping PC game demand; remains cleanly unadvertised. |
| **AVX-NE-CONVERT** (`vcvtne*`/`vbcstne*`, VEX) | Leaf `7.1` EDX:5 | **Unimplemented & Unadvertised** | Post-2024 BF16/FP16 inference conversion extension with no shipping PC game demand; remains cleanly unadvertised. |
| **AVX-512 (all subsets)** (`AVX512F`/`DQ`/`BW`/`VL`/`CD`/`IFMA`/`VBMI*`/`VNNI`/`FP16`/`BF16`, etc.) | Leaf `7.0` EBX/ECX/EDX, `7.1` EAX, `XCR0[7:5]` | **Unimplemented & Unadvertised** | `XCR0` opmask (bit 5), `ZMM_Hi256` (bit 6), and `Hi16_ZMM` (bit 7) are all `0`. See rationale below. |

### Why AVX-512 Stays Unimplemented & Unadvertised (and Future Requirements)

Apple Silicon (M1–M4) provides 32× 128-bit NEON registers (`v0..v31`) and does **not** implement
ARM SVE/SVE2 (only SME for matrix tiles, which is non-general-purpose and switches streaming state).
Emulating 512-bit AVX-512 honestly requires:

1. **4× vector splitting and severe register pressure**: Each `zmm0..zmm31` register spans four
   128-bit NEON vectors (512 bits × 32 registers = 2,048 bytes of architectural state, vs. the
   current 512 bytes for `ymm0..ymm15`), exceeding the entire ARM64 FP/SIMD register file (`v0..v31`)
   by 4× and forcing spill/reload traffic into `Cpu` on nearly every instruction.
2. **Per-lane opmask (`k0..k7`) merging & zeroing**: Almost every EVEX instruction supports
   predicated merge-masking (`{k1}`) and zero-masking (`{k1}{z}`), embedded broadcast (`{1to16}`),
   and per-instruction static rounding/SAE (`{rn-sae}`..`{rz-sae}`), requiring dynamic mask
   expansion, FPCR override save/restore, and fault suppression on masked-off memory lanes.
3. **XSAVE / `CONTEXT` ABI expansion**: Advertising `XCR0[7:5] = 0b111` grows the guest XSAVE area
   from 832 bytes to **2,688 bytes** (opmask 64B + `ZMM_Hi256` 512B + `Hi16_ZMM` 1,024B), requiring
   full `xstate.rs`, SEH/VEH `CONTEXT_XSTATE`, and `RtlCaptureContext` / `GetEnabledXStateFeatures`
   updates across `x86-runtime` and `win32-rt`.
4. **EVEX decoder & JIT surface area**: Hundreds of EVEX-only opcodes (`vpermt2*`, `vcompress*`,
   `vexpand*`, `vconflict*`, `vternlog*`, `vscatter*`, `kadd*`/`kand*`/`kshift*`) plus strict
   zero-extension of `xmm`/`ymm` results into `zmm[511:128/256]`.

Because shipping PC games always provide AVX2/SSE4.2 dispatch paths when `CPUID` leaves AVX-512 and
`XCR0[7:5]` clear, keeping AVX-512 unadvertised avoids massive complexity and code-size bloat with
zero compatibility loss. A future AVX-512 track would start by extending `Cpu` + `xstate.rs` +
`win32-rt` XSTATE context frames to 2,688 bytes, adding EVEX decoding in `fast/decode.rs`, and
implementing `k0..k7` mask registers and 4-lane NEON splitting behind an explicit opt-in gate before
flipping `XCR0[7:5]` and CPUID bits.
