# Open engineering tasks

Keep open work and exit criteria here. When closing an item, record the test, revision and remaining limits in the relevant subsystem notes. Link the result from [Status](STATUS.md) only if support changed.

[Priorities](WHATS_NEXT.md) · [Current evidence](STATUS.md) · [Completed work and original context](history/TODOS.md)

## Maintaining the workspace

- [ ] Audit the additional Win32 registry routes one DLL at a time. Record alias, private helper or public API evidence before exposing a new route to readiness. Run `./dev catalogs registry` with the full provider set.
- [ ] Add guest probes for reviewed provider limitations. A live pointer alone establishes registration. Keep `partial` and `failing` assessments until behavior is verified. See [export limitations](stub-backlog.md).

## CPU & Runtime (`blood/packages/x86-*`, `port-runner`)

- [ ] Make the OS guest suite pass in `aot-strict` mode. The same eight of 50 cases
      exit 87 on the pre-cleanup runner and the split runner. Recheck from the root
      with `python3 -B tools/blood_guest_corpus.py --runner out/port-runner --suite os --mode aot-strict`.
      Keep the existing passing cases green and inspect each failure before changing defaults.
- [ ] Check the intermittent `prewarm-aot and aot-only round-trip` test in
      `port-runner`. One full run missed the expected disk-load diagnostic.
      Require the cache-load, exit-code and hit-count assertions to hold across repeated runs.

- [ ] Measure the optional paths on representative frame captures and a physical iOS device
      before considering changes to their defaults. *(At `8bffc67af`, `libport_ios_host_ios.a`
      [`142,290,904` B / `135.70 MiB`, `29` `T _port_ios_*`, `2` `T _port_static_aot_*`],
      `libaspf_cryptokit.a` [`209,792` B], and signed `ios-bundle` [`HelloProbe.app` `117M` /
      `HelloProbe` `122,480,080` B executable] pass `ios-verify` `9/9`, `codesign --verify --deep
      --strict`, `44/44` Apple-only incl. `CryptoKit`, `0` forbidden libraries, `0` `allow-jit`,
      and `0` `U _aspf_*` [`2` pre-existing `U _dlopen`/`_dlsym` from
      `libport_ios_host_ios.a:prelink.o`, `0` added in Wave 29]. Physical iPhone deploy was skipped
      at `8bffc67af` [locked]; at `1a57147a2`, `HelloProbe.app` installed via `port-factory
      ios-install` [`rc=0`, `7.62s`] & uninstalled via `xcrun devicectl` [`rc=0`] on physical
      iPhone [`iOS 27.4`], with launch blocked solely by the device lock screen
      [`FBSOpenApplicationErrorDomain 7`, `Locked`]. Re-checked at `1bbf145e2` [Blood `0.0.26`]:
      `libport_ios_host_ios.a` `116.74 MiB` [`46.96 GiB` RSS], `HelloProbe.app` `101M`, `0`
      `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, `port-factory ios-install` PASS
      [`9.04s`] on a paired physical iPhone [`iOS 27.4`]; launch still blocked by lock screen
      [`FBSOpenApplicationErrorDomain error 7 (Locked)`].)*

## Graphics & Shaders (`blood/packages/d3d12-*`, `win32-d3d*`, `dxil-*`, `native-*`, `shader-*`)

- [ ] Extend guest admission one complete host contract at a time. Check bindings,
      specialization, residency and actual readbacks against the [program interface](VULKAN_PROGRAMS.md).
      *(At `1a57147a2`, `c6ec1e78d` MoltenVK 1.4.0 `1x1` swapchain `drawableSize` guard intact;
      Blood passes `win32-vulkan` `37/37` ordinary + `1/1` sealed [`MTL_DEBUG_LAYER=1`], and at
      `14c35655a` the full **`40/40`** GPU corpus in `--mode aot-only` [`MTL_DEBUG_LAYER=1`,
      `127,657 ms` harness, `0` `MTLDebug`].)*

- [ ] Establish which pipeline and view led to the later inactive depth/stencil
      refusal. Keep the draw check in place and distinguish that result from
      a successful shader lookup. *(At `1a57147a2`, `validate_inactive_dsv` [`a4f7a29e6`,
      `blood/packages/d3d12-cmdlist/dsv_check.blood`] recorded **`0`** triggers across Spider-Man 2
      gameplay runs reaching Brooklyn & web-swinging [`1,228` `.Async` / `2,313` `.Sync` on
      `port-runner`, `2,091` on `SpiderMan2.app`], plus `220` frames at `e445c1938` and `63`
      cold-cache frames at `8bffc67af`; frame `10,821` has not yet been reached.)*

- [ ] Qualify execution on more real inputs. Track submission, readback, rendering and
      timing separately. Keep mismatches and unsupported inputs visible. *(Blood `14c35655a`: GPU
      corpus **`40/40`** in `--mode aot-only` [`MTL_DEBUG_LAYER=1`, `127,657 ms`], `cubin-metal`
      `15/15` [`CUBIN_REQUIRE_METAL=1`], `cubin-audit` `9` listed **`1,120/1,120`** / `13` distinct
      **`1,566/1,566`** [`--nax both`: `2,240/2,240` & `3,132/3,132`; live OW `112/112`]. At
      `8bffc67af`: tracked DXIL **`390/392`** `crates/dxil-metal/` and **`588/590`** repo-wide
      [locked by `native-dxil` `26/26`; `2` intentional negative controls: `split_sync.dxil` &
      `include_helpers.dxil`]; `--translate-only` scans [`0` invalid/failed, `strict == compat`]:
      SM2 **`3,241/3,242`** [`99.97%`, `100.0%` executable; sole `1` = `C5c` empty metadata-only
      `lib_6_6` stub; `dstoragecore.dll` `30/30` live Metal 4.0 `.metallib`], OW **`736/892`**
      [`156` AMD AGS, `100.0%` non-AGS], AW2 **`1,437/1,767`** [`330` AMD AGS].)*

- [ ] Qualify individual optimizations with controlled output checks and repeated frame runs on
      each target. Rebuild the selection when compiler inputs change. *(Note: the legacy Rust
      `tools/shader-promotion/` harness is archived on `legacy-rust`; last verified `131/131` at
      `1a57147a2`.)*

## Win32, Input & Audio (`blood/packages/win32-*`, `wwise-*`)

- [ ] **Replace verified Wine exception paths by API family.** 826 named and 100 anonymous
      entries (**`926`** total: `654` `stub` + `272` `syscall` routes, down from `965` after
      `871084704` replaced `39` Track-1 named stubs: `11` `bluetoothapis.dll` + `28`
      `slc.dll`/`sppc.dll` [`12` `slc`, `16` `sppc`]) still raise noncontinuable
      `EXCEPTION_WINE_STUB`. Use `wine_gaps --include-stubs` and the
      [implementation notes](stub-backlog.d/wine12.md). Require corroborated ABI, backing behavior
      and guest tests before redirecting an entry. *(At `8bffc67af` / `14c35655a`, all `926` stay
      aligned with `db/win32_apis.tsv`: `654` `stub` + `272` `syscall`, `PASS wine_stub_exceptions
      926`.)*

- [ ] **Extend guest and behavioral coverage for the routed DLL tables.** Exercise cross-process
      sharing, hardware-backed input/GPU, service-dependent calls, and Windows-parity edge cases
      on appropriate host configurations. Keep “export routed” and “exception-backed” separate
      from partial or observed behavior. *(Blood `14c35655a`, `--mode aot-only`: **`1,651 / 1,651`**
      raw Wine PASS [`100.00%`, `246,773 ms`, `+5/-0` vs. `8bffc67af`, `+0/-0` vs. `e445c1938`, `0`
      fail/skip/cerr/timeout]; **`1,748/1,748`** exiting core+GPU+Wine runs verified `rt_jit=0`
      [+ `94/94` standalone]; standalone `93` **`93/93` `rc=0, busy=0`**; `zero_profile498` passes
      with `1` expected `BUSY` on `CPrivateProfileCache_Save` `0xffff400075000040`. At `8bffc67af`,
      `1,646/1,651` raw Wine [`4` `win32-shard-data` slab-handle `GuestIo.probe` + `zero_mapi132`
      timeout] was fixed by `14c35655a`, while `zero_scn389` passed `20/20` solo + `20/20` `-j 6`
      and `zero_sync538` passed `10/10` + `50/50` neighbors; **`ord_distinct_va == 0u64`**. At
      `49922d9d3` [Wave 34, Blood `0.0.26`, `--mode aot-only`]: **`1,748/1,748`** raw PASS [`57/57`
      core, `40/40` GPU `MTL_DEBUG_LAYER=1`, `1,651/1,651` Wine, `rt_jit=0`, `0` `MTLDebug`;
      `52/57` `aot-strict` core], `nt_io_cancel` passed first try after `325ca2457`, and
      `zero_profile498` passed with `busy=0` [`57 ms` direct, `rt_jit=0`, `0` hits in Wine corpus
      `BUSY` log] after `32230def2` [`27` `BUSY` lines remained across `24` other passing Wine
      tests]. At `c88eed003` [Wave 35, verified on source commit `90149205b`, `--mode aot-only`]:
      **`1,748/1,748`** PASS [`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`,
      **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests** via per-PID stderr tee, down from
      `27`; `rt_jit=0`; `52/57` `aot-strict` core]. At `aa3119c38` [Wave 36, `--mode aot-only`]:
      **`1,748/1,748`** PASS [`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`,
      **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests**; `rt_jit=0`; `52/57` `aot-strict`
      core; `0` stray `user.reg`]; see Blood backlog below.)*

## Factory CLI & Packaging (`blood/packages/port-factory/`, `factory-*`)

- [ ] Verify owned canaries (Step 1), USB iPhone execution (Step 5), live storefronts,
      native builds without Apple MSC, GPU families and Developer ID notarization on a second Mac.
      *(At `8bffc67af`, signed `ios-bundle --require-static-aot --release` [`HelloProbe.app` `117M`
      / `HelloProbe` `122,480,080` B executable] passes `ios-verify` `9/9` + `codesign --verify
      --deep --strict` [`44/44` Apple-only incl. `CryptoKit`, `0` `allow-jit`, `0` `U _aspf_*`, `0`
      forbidden libraries]; deploy skipped as locked; prior `1a57147a2` `port-factory ios-install`
      [`rc=0`, `7.62s`] and `xcrun devicectl` uninstall [`rc=0`] succeeded on physical iPhone
      [`iOS 27.4`], while launch was blocked solely by the device lock screen
      [`FBSOpenApplicationErrorDomain 7`, `Locked`]; re-checked at `1bbf145e2` [Blood `0.0.26`]:
      `libport_ios_host_ios.a` `116.74 MiB` [`46.96 GiB` RSS], `HelloProbe.app` `101M`, `0`
      `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, `port-factory ios-install` PASS
      [`9.04s`] on a paired physical iPhone [`iOS 27.4`], launch still blocked by lock screen
      [`FBSOpenApplicationErrorDomain error 7 (Locked)`]; host has `1` `Apple Development` identity
      and `0` `Developer ID Application` identities.)*

## Alan Wake 2 Target (`games/alan-wake-2/`)

- [ ] Complete a clean native ARM64 playthrough of Return 0 and Chapter 1 (verifying MetalFX,
      audio, gamepad/mouse input, and `~/Translator` save/load).

## Workspace and release follow-ups

- [ ] Execute signed `HelloProbe.app` on a paired physical iPhone (`iOS 27.4`): blocked solely by
      the device lock screen (`FBSOpenApplicationErrorDomain error 7 (Locked)`). Re-checked at
      `1bbf145e2` (Blood `0.0.26`): `libport_ios_host_ios.a` `116.74 MiB` (`46.96 GiB` RSS),
      `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, and
      `port-factory ios-install` PASS (`9.04s`) — unlock device to execute. *(At `389ea1bd2`,
      read-only `devicectl` showed `0` connected/unlocked physical iOS devices, so the iOS build
      and launch were skipped.)*

- [ ] Verify Overwatch with a live running Steam client: requires a running macOS Steam client for
      `SteamAPI_Init(2357570)`; at `14c35655a` Blood exits `ExitProcess(1)` matching Rust parity
      (`32.56s`, `6,221,821,442` steps, `45,319/45,319` exc, `subpage_av=457`; `8bffc67af` `-v`
      confirmed `WinVerifyTrust("steam_api64.dll") -> hr=0x0` and honest Steam-not-running
      `MessageBoxW`).

- [ ] Track/resolve remaining upstream `blood 0.0.26` compiler limits (`anomalyco/blood` source not
      in workspace; `Ffi.ios` remains absent in `0.0.26`, build RSS & `test --list` measured on
      `0.0.26` at `9f83b6527`, other caveats kept from `0.0.25` unless noted): multi-package
      `blood test` cohort `memo.a` bloat (run one `packages/<name>` per execution), mixed-profile
      `BLOOD_DB` stall (never mix `--release` and `--release --opt s --lto off` in one DB),
      empty-DB or post-`blood lint` / post-workspace-check `blood test` catalog refusal (prime a
      separate test DB via single-package `blood check packages/<pkg>`), `Ffi.ios` missing /
      `--emit staticlib` rejects `-l`/`-framework` link flags (removing the APFS-CoW manifest-strip
      workaround and macOS `libaot_*.dylib` workaround), `ios-arm64 --lto thin`
      `AArch64ISD::PMULL` crash on `std.hash.crc32_from` (observed on `0.0.25`), native
      `_port_static_aot_*` export (removing the `llvm-objcopy` post-step), `4` non-`k2-objects`
      store blobs `>= 128 MiB` (observed on `0.0.25`: max `k2-cache/build/memo.pack`
      **`2.56 GiB`** at `8bffc67af`; on `0.0.26` at `9f83b6527`, all `380` clean-build
      `k2-objects/` remain `< 128 MiB`, max **`106.20 MiB`** / `111,355,697` B, `21.80 MiB`
      headroom, `scan-table.v22.release` [was `109.97 MiB` `scan-table.v20.release` at
      `14c35655a`]), and remaining `port-runner` RSS (on `0.0.26` at `9f83b6527`: release
      **`46.76 GiB`** [`-8.4%` vs. `51.06 GiB` on `0.0.25`], `libport_ios_host_ios.a`
      **`46.80 GiB`** [`-21.3%` vs. `59.43 GiB`], `blood check` **`13.47 GiB`** [`-25.9%` vs.
      `18.19 GiB`]; on `0.0.25`, single-test `-k --release` `20.22–48.54 GiB` at `1a57147a2`,
      5-test `subpage` **`75.06 GiB`** at `8bffc67af`). *(Workspace-wide `blood test --list` hang
      is **FIXED** in `0.0.26`: now plan-only (`4,401` tests at `aa3119c38`; finishing in `1.64s` /
      `4,300` tests / `537 MiB` RSS on `9f83b6527`). The `0.0.23` `RunnerBaseLayers` `685` `dispatch` cap is **FIXED** in `0.0.25`; kept
      narrowed at `545` non-test lines.)*

- [ ] Track remaining upstream/external/hardware shader declines (`8bffc67af` / `14c35655a`):
      tracked DXIL is **`390 / 392`** `tests/fixtures/dxil-metal/` (formerly `crates/dxil-metal/`;
      standalone `380/392`, stage-aware routed `390/392`) and **`588 / 590`** repo-wide (`1a57147a2`, locked by `native-dxil` `26/26` at
      `8bffc67af`; all `588` live Metal 4.0 compiled, `0` invalid), leaving only **`2`**
      intentional `.dxil` negative controls (`split_sync.dxil`, `include_helpers.dxil` —
      intentionally rejected, not bugs). Game PE32+ `--translate-only` scans (`8bffc67af`, `0`
      invalid/failed, `strict == compat`): SM2 **`3,241 / 3,242`** (`99.97%`, `100.0%` executable,
      `+75` via `W29-S1..S5`: `1,732/1,733` `dxil-sm6`, `1,279/1,279` `dxbc-sm45`, `230/230`
      `spirv`; sole `1` = `C5c` empty metadata-only `lib_6_6` stub `"empty DXIL library (0
      functions, no RDAT function table)"`; `dstoragecore.dll` `30/30` live Metal 4.0 `.metallib`),
      OW **`736 / 892`** (`82.51%`, `+4`, `156` AMD AGS `0x7fff0ade`, `100.0%` non-AGS), and AW2
      **`1,437 / 1,767`** (`330` AMD AGS UAV shaders: `174` upscaler + `156` framegen). Note live
      DXR 1.0/1.1 `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is wired
      via `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
      `CheckFeatureSupport`; `shader-hub` precompile remains offline translation/compile only;
      `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap arg/count buffers via
      `pf_rt_prepare_indirect` + `dispatch_threads_indirect` [keeping CPU-expanded path for
      CPU-accessible buffers], live & replay both honor `EXISTING_COLLECTION` non-empty `pExports`
      filter/rename, and offline `d3d12-replay` DXR replays ops `115`/`116`, `DEFAULT`-heap
      indirect args/counts, and SBT local-root `.Descriptor`/`.DescriptorTable` relocation, with
      legacy ops `18`/`19`, `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`, and
      `dxil-bind/ray.blood:231,234,237` kept honestly `.Unsupported`). In
      `cubin-metal` (`v22`, `cbb7d5474` + `b6d2d3825`), the `3` legacy OW
      `3.7.10.0/sl/nvngx_dlssg.dll` `sured.p.{max,min}.2d.b64.zero` kernels are **closed in Wave 29
      (`1,120/1,120` & `1,566/1,566`; `--nax both`: `2,240/2,240` & `3,132/3,132`)**.

- [ ] Implement remaining honestly deferred runtime/tool items only where needed: raw SASS-only
      ELF `cubin` (`0` on disk across all `13` distinct DLLs), optional live `PORT_NR=1`
      post-upscale hook in `d3d12-extras`/`port-runner` (isolated `opendlss-nr-metal` is ported in
      `dd262af9a`/`a4fa67ef1` and linked by `d3d12-replay`; live hook intentionally unwired since
      no shipping game distributes OpenDLSS-NR weights), `--root-msc`/`--linear-msc` and guarded
      `PFCDSP` replay in `d3d12-replay` (all `5/5` specialist flags `--dispatch`,
      `--measure-dispatch`, `--nr-bench`, `--nr-parity`, `--nr-compare` are live in
      `982791ccd`/`aa3119c38`), GPU-indirect `ExecuteIndirect(DispatchRays)` caps
      (`max_command_count <= 4096`, `va_ranges <= 65_536`, non-DXIL-linked state object ->
      `E_NOTIMPL`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow; `DEFAULT`-heap GPU execution
      landed in `feb3a9d34`), `dxil-bind/ray.blood:231,234,237` (shader-referenced local-root
      `TypedBuffer`/`AccelerationStructure`/textures/samplers), and remaining offline `d3d12-replay`
      DXR edge cases (legacy header-only ops `18`/`19`, `DEFAULT` arg + local-root
      `.Descriptor`/`.DescriptorTable`, optional shader-ID remap for non-ASPF traces, and
      cross-adapter undersized scratch substitution; live DXR 1.0/1.1 is wired behind `PORT_DXR=1`,
      and offline DXR replay covers ops `115`/`116`, AS builds, `EXISTING_COLLECTION` `pExports`
      filter/rename, SBT local-root `.Descriptor`/`.DescriptorTable` relocation, and direct/indirect
      `DispatchRays` incl. `DEFAULT`-heap args/counts in `53101f2d7`/`54b60f8ff`/`01e19b4f6`/
      `5b875cc36`). *(All **`15/15`** deferred `(B)` 19-shard bridge methods are now
      **closed** — `12/15` in Wave 28 + the final `3/15` in Wave 29 [`b79f3b864`, `8eb833c66`,
      `161ad5515`: `initiate_system_shutdown`, `wlan_enum_interfaces`, `winusb_open_device`],
      raising `s25_calibrate.py` from `10,954` to **`10,957 / 10,991` (`99.69%`)** [`0` deferred,
      `34` verified non-gap artifacts -> `10,991/10,991` real methods, `10/19` shards strict
      `100.0%`]. `needs_guest_io` is likewise **closed** across all sharded leaves in Wave 29:
      **`9/146 -> 146/146` (`100.0%`)** [`e6a3134ee`, `192e89893`, `a984c7ddd`, `8bffc67af`].
      Upstream `blood 0.0.26` limits, the `2` intentional `.dxil` negative controls, and physical
      iPhone launch are tracked above.)*

- [ ] Open Wave 28 follow-ups (`e445c1938`, `26` commits ahead of `3a64e2db2`): (1) ~~Spider-Man 2
      soft-edged dark rectangular foreground blocks in Brooklyn gameplay + `8× [NxUpscaler] Failed
      to evalulate FSR, code = 3` / `0x80070057` (`CmdList#9` at `spider-man2.exe+0x2ccf4e1`) on
      menu→gameplay transition~~ **closed in Wave 30** (`dd6b8eb62` wired
      `PORT_CS_IMPLICIT_UAV_BARRIER` [default OFF, env > `game.toml` > `false`]; `fc7cf0c2a` keyed
      MetalFX scalers on full descriptors, cached/clamped fallback spatial scalers without
      poisoning guest command lists, and preserved `cmdlist_close` `last_error_msg`; `0/18` black
      tiles, `0/0 px` static hover flicker, `0` FSR `code = 3`, `0` `0x80070057`, `0` `MTLDebug`
      under `MTL_DEBUG_LAYER=1`); ~~`live-ctl` `moveto` hover quirk on `2` startup screens~~
      **closed in Wave 35** (`06b20da16`; confirmation modals still need keyboard `left`+`space`);
      ~~`PORT_VSYNC`~~ **wired in Wave 34** (`49922d9d3`); ~~`PORT_SHADER_PSO_OPT_V2` graphics-PSO
      `opt_noop_disable`~~ **wired in Wave 35** (`06b20da16`; MSC reflection retired);
      ~~`PORT_NATIVE_ADMISSION`~~ **removed from `games/spider-man-2/game.toml` in Wave 36**
      (`1e2efaad2`, marked `[legacy no-op]` in `knobs_data.blood`; `5 from game.toml`); (2)
      ~~Spider-Man 2 `PORT_DLSS=1 PORT_DLSS45=1` live DLSS frame evaluation~~ **closed in Wave
      34c** (`c1913e970`, `c62946d9c`; live Streamline UI `DLSS` -> `dlss45_metal` persisted after
      `ACCEPT`, `0x` `Failed to evaluate DLSS`, `[dlss45] summary evals=3361`, `0/9` black tiles,
      `0` `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`; `DLSSG` frame generation was kept
      `OFF`, and `nvidia.blood`/`xess.blood` `0u32`-format follow-ups are closed in Wave 35
      `d1a91adad`); (3)
      ~~`zero_profile498` single expected `BUSY` on `CPrivateProfileCache_Save` `0xffff400075000040`
      (`win32-winstorage-d` `#127`)~~ **closed in Wave 34** (`32230def2`; passes with `busy=0`,
      `57 ms` direct, `rt_jit=0`, `0` hits in Wine corpus `BUSY` log; the remaining `27` `BUSY`
      lines across `24` other passing Wine tests are **closed in Wave 35** [`9eef7f80e`..`c88eed003`,
      `0` lines / `0` tests]); (4) `2`
      pre-existing inter-procedural wrapper-hidden `0x1704` SCCs
      (`0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51`); (5) ~~`3` legacy OW
      `3.7.10.0/sl/nvngx_dlssg.dll` `sured.p.{max,min}.2d.b64.zero` kernels (`fb[50,95,97]`)~~
      **closed in Wave 29** (`cbb7d5474` + `b6d2d3825`: `1,120/1,120` & `1,566/1,566`); (6)
      ~~`AW2_GAME_DIR` not yet wired into `RunnerEnv` `legacy_game_dir` in
      `blood/packages/port-runner/env_log.blood`~~ **closed in Wave 30** (`18a153dad`); and (7)
      ~~AW2 `univ_cold30`/`univ_warm45` elevated `lib` compile time at `1a57147a2`
      (`366.5s`/`833.9s` vs. `aw2_cold30`/`aw2_warm45` `204 ms`/`169 ms`)~~ **resolved in Wave 34**
      (`c1913e970`, `49922d9d3`; confirmed cold `MTLCompilerService` XPC compile + `CompileLimiter`
      wait, not a Blood regression — see below).

- [ ] Open / minor Wave 29 follow-ups (`14c35655a`, `31` commits ahead of `a19b82050`):
  - `4` WinUSB Tier-2 transfer APIs (`ReadPipe`, `WritePipe`, `ControlTransfer`,
    `GetOverlappedResult` remain `ERROR_NOT_SUPPORTED`; Tier-1 covers `18/22`) + optional `SetupDi`
    USB device sync.
  - `host_bridge*.blood` (`6,085` raw calls across `245` files) and `59` non-sharded `win32-*`
    packages (orthogonal to the completed `146/146` sharded-leaf `needs_guest_io` migration).
  - `token_default_privileges()` LUID `19` (`SeShutdownPrivilege`) disabled seed if ever needed by
    a guest calling `ExitWindowsEx` (currently only LUID `23` `SeChangeNotifyPrivilege` is seeded,
    so default-token `AdjustTokenPrivileges(SeShutdownPrivilege)` returns `ERROR_NOT_ALL_ASSIGNED`
    unless LUID `19` is already present).
  - ~~`d3d12-pipeline/gs_tess_fetch.blood` dead `priv` copies (`GS_PAYLOAD_MSL`, `GS_OBJECT_MSL`,
    `gs_varying_user`, `gs_mask_lanes`, `gs_scalar_vec_type`, `gs_is_contiguous_lanes`) left
    untouched by `527ef2bc2`.~~ **Closed in Wave 34** (`b9acc9283`).
  - ~~`4` pre-existing `d3d12-extras` tests failing under `MTL_SHADER_VALIDATION=1` due to
    `indirect_icb.blood:811` (`inheritBuffers = true` required on `MTLIndirectCommandBuffer`;
    `cubin_rt` passes `5/5`).~~ **Closed in Wave 34** (`b9acc9283`; `4` tests updated,
    `indirect_icb.blood` runtime guards kept, `37/37` both on & off).
  - `2` pre-existing inline `test` blocks in `win32-shard-shell/host_bridge_w25_b.blood:1244,1341`.
  - Optional `-Wunused-const-variable` LUT deduplication in `dxil-emit/ray.blood:271` (`38`
    warnings compiling SM2 `C5b` `16` exports, `0` errors).

- [ ] **Open Wave 36 follow-ups (`aa3119c38`):**
  - GPU-indirect `DispatchRays` caps (`max_command_count <= 4096`, `va_ranges <= 65_536`,
    non-DXIL-linked state object -> `E_NOTIMPL`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool
    overflow) and `dxil-bind/ray.blood:231,234,237` (shader-referenced local-root
    `TypedBuffer`/`AccelerationStructure`/textures/samplers).
  - Offline `d3d12-replay` DXR legacy header-only trace ops `18`/`19` and `DEFAULT` arg +
    local-root `.Descriptor`/`.DescriptorTable` (honestly `.Unsupported`; plus optional shader-ID
    remap for non-ASPF traces and cross-adapter undersized scratch substitution).
  - Spider-Man 2 `APPLY CHANGES` modal ignoring `live-ctl moveto`/`click` (`diff=0.00` across `3`
    attempts / `5` clicks; keyboard `left`+`space` works).
  - `d3d12-replay` `--root-msc`/`--linear-msc` and guarded `PFCDSP` replay; optional live
    `PORT_NR=1` post-upscale hook (not wired); demand-driven `926` `EXCEPTION_WINE_STUB` entries.
  - External / upstream blockers: unlocked physical iOS device launch
    (`FBSOpenApplicationErrorDomain error 7 (Locked)`), no local shipping D3D11/Vulkan Windows
    `.exe`, live Steam client for Overwatch, `0` self-hosted GitHub Actions runners (`gpu-e2e.yml`
    / `release.yml`), Developer ID signing/notarization, human audio auditioning, and upstream
    `Ffi.ios` in Blood.
