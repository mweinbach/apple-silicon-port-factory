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
