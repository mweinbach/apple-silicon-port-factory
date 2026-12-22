# Marvel’s Spider-Man 2 on macOS

The Epic profile supports **signed-out play** with PlayStation PC SDK
`3.50.00.11`. Keep the game's `PsPcSdkRuntimeInstaller.msi` next to
`Spider-Man2.exe`. Launch from the repository root with your own install.

```sh
cargo runner -- --manifest games/spider-man-2/game.toml \
  --game-dir "/path/to/Marvels Spider-Man 2" -- -nolauncher
```

The game needs a local profile name to find its saves. The manifest defaults
to `Default-Epic-User`, which matches the existing offline save directory
under `~/Translator/Documents/Marvel's Spider-Man 2/`. An explicit
`-epicuserid` launch argument takes precedence. This setting does not sign
you in to Epic or PlayStation. Keep your existing profile name if you use a
different save directory.

For a precompiled macOS app, build the bundle with the updated runner and
this profile. The shader index includes a digest of the packaged manifest.
Editing `game.toml` inside an existing app invalidates both that index and
the app signature.

## What the runner loads

The manifest opts in through `[middleware.pspc]` with `mode = "builtin"`.
The runner first checks the guest's existing
`C:\ProgramData\Sony Interactive Entertainment Inc\PSPC_SDK\S22` installation.
If that location is unused, it reads two files from the local installer
without running any installer actions. It caches them under
`AppData/Local/PortFactory/PlayStation/S22` in the Translator root and mounts
that directory for this process. The default root is `~/Translator`.

Both files must match the tested version and SHA-256 digests. The runner
rechecks them at load time. It repairs a damaged private cache from the
installer on launch and leaves explicit mounts and other installations alone.
If the SDK warning returns, check the runner log for
`PlayStation PC offline provider unavailable` and verify the original game
files and any existing SDK mount.

* Sony's `PsPcSdk.dll` supplies the original exports. The game still runs
  its signature check. The loader routes a small set of named and ordinal
  lookups to the [signed-out implementation](../../crates/win32-rt/src/middleware/pspc.rs).
  These cover session lifetime, callback registration and polling, local data
  preferences, user queries and sign-in dialog status.
* Sony's `libScePad.dll` runs through the guest runtime. Keyboard and XInput
  remain available. Check for `PlayStation PC SDK initialized in offline mode`
  and make sure the game never reports `libScePad.dll not detected`. The game
  can print `Using LibScePad` even when the driver is missing.
* No PlayStation account is created. The provider keeps the data preference
  in memory for the session and sends no SDK telemetry. The game's own
  data choices still apply. The provider does not block the game's networking.

## DLSS, Frame Generation and Ray Reconstruction

The manifest sets `PORT_GPU_VENDOR = "nvidia"` because the game gates
Streamline DLSS and DLSS Ray Reconstruction queries behind PCI vendor ID
`0x10DE` and checks for driver `566.36` or newer. The default runtime vendor
remains Apple (`0x106B`) unless a manifest or environment variable opts in.

With the game's own `nvngx_dlss.dll`, `nvngx_dlssg.dll` and `nvngx_dlssd.dll`
present in `--game-dir`, the builtin `sl.interposer.dll` bridge auto-discovers
and runs them on the PTX-to-MSL cubin host. To test newer or alternate
user-supplied DLLs without modifying `--game-dir`, point `PORT_DLSS_DLL` (or
`PORT_DLSS45_DLL`), `PORT_DLSSD_DLL` and `PORT_DLSSG_DLL` at the external DLL
files (verified with `310.1.0.0`, `310.7.0.0` SR and `310.9.16.0`; scoped
in-call NVAPI queries report driver `580.88` so `310.9.16.0` `nvngx_dlssd.dll`
passes its driver-version gate):

* **Super Resolution (CNN, Transformer, DRS, DLSS 4.5)** — Runs through
  `nvngx_dlss.dll` (`1280x720 -> 1920x1080` at Quality). Both
  `slDLSSGetOptimalSettings` and feature creation query the DLL's
  `DLSSOptimalSettingsCallback` (for `1080p` Quality and Balanced, the shipped
  DLL reports a `960x540` dynamic-resolution minimum). Native Metal DLSS 4.5
  (`rrlite` presets M/L) stays inactive with the shipped `310.1.0.0` DLLs and
  requires a user-supplied `310.7+` `nvngx_dlss.dll` plus `PORT_DLSS45=1`
  (optional `PORT_DLSS45_PRESET=M|L`), since the game requests presets E/F or J
  rather than `0`/`12`/`13`. Pass `PORT_DLSS45=0` to keep a `310.7+` DLL on the
  PTX-to-MSL cubin host instead. Note that on `PORT_DLSS45=1` and `PORT_DLSSD=0`,
  a handful of intro-to-menu transition frames bind a dummy `4x4` motion-vector
  texture and briefly fall back to spatial scaling before the 3D menu begins.
* **Frame Generation (2x–4x MFG)** — Runs through `nvngx_dlssg.dll` with either
  DLSS SR, DLSS 4.5 or FSR (`310.9.16.0` reports up to `max_frames_to_generate=5`;
  the game's 2x and 4x modes were verified). Because `game.toml` sets
  `PORT_VSYNC = false` for uncapped presentation, pass `PORT_VSYNC=1` when you
  want CoreAnimation `presentAfterMinimumDuration` pacing on windowed runs.
* **Ray Reconstruction and fallbacks** — Both CNN (`preset=2`) and Swin
  Transformer (`preset=5`) Ray Reconstruction run cleanly through
  `310.1.0.0` and `310.9.16.0` `nvngx_dlssd.dll` (tested with both default
  `PORT_CUBIN_NAX=auto` and `PORT_CUBIN_NAX=0` on `310.1.0.0` CNN; the game
  requests Swin `preset=5` rather than `310.9.16.0`'s RR2 path, though all `94`
  PTX entries in `310.9.16.0` `nvngx_dlssd.dll` including Zstd-compressed RR2
  kernels translate and compile to Metal 4). Pass `PORT_DLSS=0` or
  `PORT_DLSSD=0` to fall back to MetalFX temporal or temporal-denoised scaling.
  Setting `PORT_DLSSG=0` also disables Streamline Reflex/PCL reporting, so the
  game disables DLSS Frame Generation rather than falling back to MetalFX frame
  interpolation.
* **Current ray-tracing limits** — With `PORT_SHADER_COMPILER=msc`, DXR rejects
  legacy mtime-keyed cache directories when the same converter reports a
  UUID-keyed fingerprint; point `PORT_SHADER_CACHE` at a fresh directory
  (keeping `PORT_SHADER_CACHE_FALLBACK` on the existing cache) when testing RT.
  Cold `AddToStateObject` calls still re-link the growing DXR pipeline (~20–40s
  each until cached in `.mtl4a`), and RT menu runs can occasionally show darker
  shadows/reflections depending on DXR state (reproduced identically with
  MetalFX `PORT_DLSSD=0`). Turning Ray Reconstruction off while RT is enabled
  currently crashes when the menu loads because the builtin NRI shim does not
  yet expose the interfaces requested by guest `NRD.dll`.

## Limits and verification

PSN sign-in, account linking, the PlayStation overlay, trophies and online
event submission are unavailable. Windowed sign-in requests can show a local
offline notice. Headless requests return an unavailable error. The original
Universal Data System reports `0x8055b701` without the Windows services.
For diagnostics, `PORT_BUILTIN_OVERRIDES=pspcsdk.dll=guest` disables the
provider and its automatic mount. The full Windows service stack still needs
RPC support and can fail during startup.

On the tested Epic install, the game accepted the SDK signature and resolved
220 SDK exports and 18 controller exports. The controller library initialized.
The game registered, polled and unregistered its state callback.

With outbound networking blocked, a copy of an existing save loaded into
Manhattan. Both keyboard and simulated XInput controls worked for web swinging.
The packaged app wrote a new manual save and loaded it on a second launch.
The headless sign-in path returned `0x8a80010e` and allowed a return to the
menu. Quit Game exited cleanly with the Windows Gaming Input factories kept
alive for their static events. A fresh profile still showed the game's Game
Data prompt.

Physical DualSense input, adaptive triggers, haptics, the windowed sign-in
notice and a full playthrough remain unverified.
