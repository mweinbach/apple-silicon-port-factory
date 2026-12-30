# Completed milestones

> Historical snapshot at `bab424e00`. Commands, paths and counts describe that revision. See the [current guide](../WHATS_NEXT.md) for active instructions.

- **Blood `0.0.26` cutover complete:** The `318`-package `blood/` workspace is the sole active
  runtime; the legacy Rust workspace, bespoke `aw2-game`/`aw2-data`, Rust-only tooling, and large
  Alan Wake 2 Git LFS tables are archived on the immutable `legacy-rust` branch
  (`archive/legacy-rust` tag).
- **Second offline game past menus (Marvel's Spider-Man 2):** Playable in live Brooklyn gameplay
  and active web-swinging on both universal `port-runner` and the packaged zero-`allow-jit`
  static-AOT `SpiderMan2.app` via `games/spider-man-2/game.toml`. Wave 30 fixed the `128x128` dark
  tiles and `FSR code = 3` / `0x80070057` failures (`dd6b8eb62`, `fc7cf0c2a`). Wave 34c
  (`c62946d9c`, `MTL_DEBUG_LAYER=1`) verified live Streamline UI `DLSS` + `dlss45_metal`:
  `UPSCALE METHOD -> DLSS` persisted after `ACCEPT` without reverting (`0x` `Failed to evaluate
  DLSS`, down from `203x`), `ConvertScreenToRenderRes: 1114x626 (min 640x360, max 1920x1080)`,
  `[dlss45] summary evals=3361`, `0/9` black tiles, and `0` `MTLDebug`/`AGX`/`BUSY`/
  `FSR, code = 3`/`0x80070057`. Wave 35 (`389ea1bd2`, `MTL_DEBUG_LAYER=1`,
  `PORT_DLSS=1 PORT_DLSS45=1`, `PORT_SHADER_PSO_OPT_V2=true`) verified `live-ctl moveto` hover on
  both startup screens (`SELECT PROFILE`, `CONTINUE GAME`) and the pause menu (`06b20da16`),
  in-session `DLSS` `APPLY->ACCEPT` persistence (`0x` `Failed to evaluate DLSS`, `0/9` black tiles
  across both runs, `18/18` gameplay frames, `[dlss45] summary evals=9369` cold / `3197` warm),
  and clean `QUIT TO MAIN MENU` on **both** `FSR` and `DLSS` (`0` `SIGABRT`, `0`
  `MTL4DebugCommandEncoder` assertion, `rc=0`; `b3b477165`). Wave 36 (`aa3119c38`,
  `MTL_DEBUG_LAYER=1`) persisted non-volatile `HKCU` keys to `<drive_c>/user.reg` (`1e2efaad2`,
  `5,777` B, `6` keys, `157` values; flushed `"UpscaleMethod"=dword:00000003 -> dword:00000002`),
  toggled `FSR 3.1.4 -> DLSS` via `live-ctl click` on the `DISPLAY` `<` arrow (zero keys), and
  booted Run 2 fresh restart **directly** into `DLAA` + `DLSS` (`1114x626`, before loading
  `prefs-autosave.save`), `0/9` black tiles, `0` `Failed to evaluate DLSS`/`MTLDebug`/`AGX`/
  `BUSY`/`FSR, code = 3`/`0x80070057`/`SIGABRT`, `[dlss45] summary evals=2278`.
- **Windows guest corpus:** `1,748/1,748` PASS on Blood `0.0.26` (`aa3119c38`, `--mode aot-only`:
  `57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`, `1,651/1,651` Wine with **`0`
  `BUSY` lines / `0` tests**; `rt_jit=0`; `52/57` `aot-strict` core; `0` stray `user.reg`).
- **Wave 36 DXR, OpenDLSS-NR, replay CLI & persistence (`2fc529e5f..aa3119c38`, `8` commits):**
  executed GPU-indirect `ExecuteIndirect(DispatchRays)` from `DEFAULT`-heap arg/count buffers via
  `pf_rt_prepare_indirect` + `dispatch_threads_indirect` (`feb3a9d34`; `d3d12-extras` `41/41`
  under both `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`, `d3d12-resources` `24/24`,
  `d3d12-cmdlist` `40/40`); added `d3d12-replay` `EXISTING_COLLECTION` `pExports` filter/rename
  and SBT local-root `.Descriptor`/`.DescriptorTable` relocation via `pf_replay_reloc_sbt`
  (`01e19b4f6`; `31/31`); added isolated `blood/packages/opendlss-nr-metal/` (`dd262af9a`,
  `a4fa67ef1`; `caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`, `50/50` production PSOs
  across all `5` tiers `ops`/`exact`/`int8`/`fast`/`mxint8` live on Metal 4, `20/20`, `36/36`
  bit-exact 31-block `verify_fixture`; live `PORT_NR=1` hook intentionally not wired); persisted
  `HKCU` `user.reg`, fixed `live-ctl click`, and removed dead `PORT_NATIVE_ADMISSION` from
  `games/spider-man-2/game.toml` (`1e2efaad2`; `KNOB_COUNT` stays `525`, `5 from game.toml`);
  wired `d3d12-replay` `DEFAULT`-heap indirect DXR replay and live `EXISTING_COLLECTION` `pExports`
  filter/rename (`5b875cc36`; `d3d12-extras` `42/42`, `win32-d3d12-com` `38/38`, `d3d12-replay`
  `32/32`); and implemented all `5/5` formerly deferred `d3d12-replay` CLI modes — `--dispatch` /
  `--measure-dispatch` (`982791ccd`; `36/36`) and `--nr-bench` / `--nr-parity` / `--nr-compare`
  (`aa3119c38`; `44/44`, `EXIT_DEFERRED` removed). Triaged all `926` `EXCEPTION_WINE_STUB` entries
  (`0` hits across `116` PEs / `21,572` imports of AW2/SM2/Overwatch; kept demand-driven). Hosted
  `xcode-27` CI run `52570988693` on `2fc529e5f` passed.
- **Wave 35 GPU, DXR, runtime & Wine `BUSY` closure (`4070beb64..c88eed003`, `12` commits):**
  deferred NGX SR/RR and XeSS scaler creation to first evaluate/execute with 4-format
  `resource_dxgi_format`, spatial fallback, and honest `E_INVALIDARG` (`d1a91adad`); implemented
  CPU-expanded `ExecuteIndirect(DispatchRays)` (`2abe27b80`, `092efebe2`); fixed Metal 4
  render-encoder intra-pass barrier TBDR stage validation by splitting passes on
  `STAGE_FRAGMENT`/`STAGE_TILE` writes across `d3d12-cmdlist`, `vulkan-pipeline`, and `vulkan-ext`
  (`b3b477165`, `092efebe2`); wired `PORT_SHADER_PSO_OPT_V2` (`opt_noop_disable`), fixed
  `live-ctl moveto`, and guarded `clang` LTO in `scripts/build_port_runner.sh` (`06b20da16`);
  wired offline `d3d12-replay` DXR + `trace-format` ops `115`/`116` emission (`53101f2d7`,
  `54b60f8ff`); leased all `25` distinct Wine `BUSY` VAs (`27` lines across `24` tests, `18`
  leaves, `9` shards; `9eef7f80e`, `368713d58`, `5fe8d9df6`, `389ea1bd2`); and propagated caller
  frames into `port-runner/ext_cold.blood` (fixing `wine:zero_nsc234`), leased the
  `win32-t3-mf-codecs-3` EVR presenter/mixer (clearing the final `3` secondary `BUSY` lines in
  `zero_mf182`), and switched `scripts/build_port_runner.sh` to `CLOCK_MONOTONIC` ns + a
  `clang`-only `mktemp -d` shim (`c88eed003`). Hosted `xcode-27` CI passed on `4070beb64` (run
  `52473430775`).
- **Waves 32–34 runtime, CI & diagnostic hardening (`325ca2457..c62946d9c`):** `115` concurrent
  slot lookups converted (`SLOT_NT` `41`/`16` kept + `3` companion races, `SLOT_K32` `7`/`3` kept,
  `SLOT_REG`/`SLOT_CRT`/`SLOT_UGA` `67` [`3`/`1`/`63`]); hosted `xcode-27` CI green (`e77b1864b`,
  run `52451997466`); `4` `d3d12-extras` tests passing under `MTL_SHADER_VALIDATION=1`
  (`b9acc9283`, `37/37` on & off); obsolete `create_raytracing_pipeline()` stub retired
  (`406b92fbb`); `PORT_VSYNC` wired (`PORT_VSYNC > AW2_VSYNC > game.toml > true`) and
  `PsoBuildStats.{lib_wait_ns,lib_compile_ns}` split (`c1913e970`, `49922d9d3`); AW2 elevated
  `lib=` root cause resolved (`49922d9d3`: cold `1,173,076 ms` [`lib_w=327,007`, `lib_c=788,785`]
  → warm `138 ms` [`lib_w=0`, `lib_c=119`], `arc=1,126/1,158` [`97.24%`], confirming cold
  `MTLCompilerService` XPC compile + `CompileLimiter` wait, not a Blood regression); and `146 GiB`
  reclaimed from legacy Cargo `target/` (`re/ghidra/` preserved).
