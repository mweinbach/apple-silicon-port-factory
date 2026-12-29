# iOS Reference Host (`ios/PortHost`)

Reference UIKit / `CAMetalLayer` wrapper that embeds the universal Blood Apple runtime stack
(`libport_ios_host_ios.a` and `libaspf_cryptokit.a`) into an iOS / iPadOS app bundle.

## Architecture

- **Main thread (`UIApplicationMain` / `UIScene`)**: owned by UIKit (`PortHostApp.swift`,
  `MetalSurfaceView.swift`, `TouchOverlayView.swift`, `KeyboardBridge.swift`, `PhoneHaptics.swift`).
  Attaches its fullscreen `CAMetalLayer` via `port_ios_attach_surface`, forwards resizes/rotations,
  multi-touch virtual XInput gamepad controls, direct touch-as-mouse input (including 2-finger
  right-click), native hardware & software keyboard detection/input, game-to-phone CoreHaptics
  rumble passthrough, and `CADisplayLink` ticks for `GameController.framework`.
- **Game-to-Phone Haptics Passthrough (`PhoneHaptics.swift`)**:
  - Routes Windows game rumble (`XInputSetState` left low-frequency + right high-frequency motors,
    including Wwise `AkXInputRumbleSink`) directly to the iPhone's built-in Taptic Engine via
    `CoreHaptics` (`CHHapticEngine` with `playsHapticsOnly = true` and a looping continuous
    `CHHapticAdvancedPatternPlayer` updated in real time with dynamic intensity & sharpness).
  - Automatically activates when playing with the touch overlay or a non-rumble MFi/Backbone
    controller, yields to a physical DualSense/Xbox controller's native `GCDeviceHaptics` motors
    when connected, stops cleanly on backgrounding/`XInputEnable(0)`, and exposes a live HUD mute
    toggle on iPhones with hardware Taptic Engine support.
- **Touch-Overlay Controls (`TouchOverlayView.swift`)**:
  - Full multi-touch translucent XInput overlay (dual analog sticks, 4-way D-pad, ABXY diamond,
    LB/LT/RB/RT shoulders & triggers, L3/R3, View/Menu) pushing live state directly into
    `win32-input`'s `xinput1_4` virtual slot 0 via `port_ios_gamepad_state`.
  - Compact top-center HUD pill (safe-area aware around Dynamic Island) with mode cycle
    (`Pad` → `Touch` → `Hide`), `⌨` native keyboard toggle, and live peripheral badge
    (`XINPUT`, `CTRL`, `HW KB`, `SOFT KB`, `MOUSE`).
  - Automatically fades out and releases virtual inputs whenever the native iOS software keyboard
    opens or a real physical `GCController` connects (while remaining one tap away to override).
- **Native Hardware & Software Keyboard Detection (`KeyboardBridge.swift`)**:
  - Detects physical keyboards via `GCKeyboard.coalesced` (`GCKeyboardDidConnect`/`Disconnect`),
    `UIPress` fallback (deduplicated so keys never double-fire), and iOS shortcut-bar frame height
    detection (`< 100 pt`), mapping 95+ USB HID usages to macOS/Win32 scan codes & VKs.
  - Summons the native iOS software keyboard via a `UIKeyInput` proxy (`Esc`, `Tab`, `Ctrl`, `Alt`,
    `Done` accessory toolbar), forwarding Unicode text via `port_ios_text_input` and reporting
    `port_ios_keyboard_state(hardware_connected, software_visible, software_height_px)`.
- **Background runtime thread (`port_ios_start_background`)**: boots the Windows PE loader,
  `win32-*` (UIKit host surface, `RemoteIO` + `AVAudioSession`, `GameController` + `CoreHaptics`,
  `~/Library/Application Support/Translator` sandboxed `C:\`), `d3d12-*` (Metal 4 + MetalFX),
  `shader-hub` / `shader-cache` (cache-only backend), and `x86-*`.
- **Flat iOS `.app` bundle layout**:
  - `<App>.app/game.toml` — declarative game manifest
  - `<App>.app/Game/` — Windows game binaries & assets
  - `<App>.app/ShaderCache/ir4.0.1-.../` — Tier-1 Metal shaders precompiled on macOS via `tools/opsdb.sh precompile-shaders`
  - `<App>.app/AotCache/` — optional `.aot` cache (used only if `MAP_JIT` is granted; see Milestone #2 below)

## Building `libport_ios_host_ios.a` and `libaspf_cryptokit.a`

*(The legacy Rust `libport_loader.a` staticlib is archived on `legacy-rust`. Because `blood 0.0.26`
lacks `Ffi.ios` and rejects `frameworks`/`libs` in `staticlib` `Link` blocks, use
`scripts/build_ios_staticlibs.sh`, which stages an APFS-CoW shadow workspace and emits
`ios_link_flags.txt`. Peak RSS is `46.80 GiB` (measured on `blood 0.0.26`, `116.72 MiB` archive), so build on a high-RAM Apple Silicon Mac.)*

```sh
# iOS device (ARM64) — outputs out/ios-staticlibs/libport_ios_host_ios.a + libaspf_cryptokit.a
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s
```

Static library output (default `--out-dir out/ios-staticlibs`):
- Device: `out/ios-staticlibs/libport_ios_host_ios.a`, `out/ios-staticlibs/libaspf_cryptokit.a`,
  and `out/ios-staticlibs/ios_link_flags.txt` (in the Runtime SDK these are staged under `lib/ios/`)
- Optional simulator flags: pass `--target ios-arm64-sim` if supported by the current script/SDK
  (omit `-framework MetalFX` on Simulator)

Link against these system libraries & frameworks in Xcode:
- Frameworks: `Metal`, `QuartzCore`, `UIKit`, `Foundation`, `CoreFoundation`,
  `AudioToolbox`, `AVFAudio`, `GameController`, `CoreHaptics`, `Security`
  (`MetalFX` is weak-linked on device and omitted on Simulator)
- Libraries: `libz` (`-lz`)

Configure Xcode build settings:
- Objective-C Bridging Header: `ios/PortHost/PortHost-Bridging-Header.h`
- Optional large-memory entitlements for provisioned devices only: `ios/PortHost/PortHost.entitlements`
- Library Search Paths: `out/ios-staticlibs` (or `lib/ios` in a staged Runtime SDK)
- Set `ENABLE_DEBUG_DYLIB = NO` to link the runtime into the main executable.
- For a manual ARM64 link, pass `@ios_link_flags.txt` and add each line below to **Other Linker Flags**.
  The iOS bundler and its generated XcodeGen project supply these automatically.

```text
-lport_ios_host_ios
-laspf_cryptokit
-lz
-Wl,-rename_section,__PFIMAGES,__pfimages,__TEXT_EXEC,__pfimages,-segprot,__TEXT_EXEC,rw,rw,-rename_section,__TEXT,__const,__PFRO,__const,-segprot,__PFRO,r,r
```

Use Apple ld for the final link. The [shared linker options](../../blood/packages/port-builtin-pe/apple_link.blood)
place a 16 MiB zero-fill reservation below the data exported by builtin DLLs.
This lets each PE export table point directly at its provider's storage using
an unsigned 32-bit offset. The reservation is writable and non-executable.
Immutable objects move to the read-only `__PFRO` segment. A host that omits
these options can fail to load a DLL whose objects fall outside that range.

## Static ARM64 AOT Objects (Milestone #2 — Zero `MAP_JIT`)

The default `ios-bundle` build compiles mapped Windows modules on macOS into ARM64
Mach-O relocatable objects (`.aot.o`), links them into PortHost and signs the finished app.
The runtime interprets missing blocks. Use `--no-static-aot` for an interpreter-only build.
For a manual Xcode build, generate the objects first.

```sh
# 1. Precompile all mapped PEs directly to iOS ARM64 Mach-O `.aot.o` objects
./out/port-runner --pe /path/to/Game.exe --emit-static-o out/ios-aot --static-platform ios

# Or via port-factory (also accepts an existing `.aot` file directly)
tools/opsdb.sh aot-static-obj /path/to/Game.exe --out out/ios-aot --platform ios
```

Each emitted `<module>.aot.o` contains:
- A small initialization thunk in `(__TEXT,__text)` and position-independent
  ARM64 blocks and shared stubs in `(__TEXT,__saot_code)`
- A sorted RVA-to-code entry table in `(__TEXT,__const)`, which the final link places
  in `(__PFRO,__const)`, and a `StaticAotModuleDesc` in `(__DATA,__const)`
- An automatic `__DATA,__mod_init_func` initializer calling `port_static_aot_register_desc` before `main()`

Link the `.aot.o` files directly into the iOS executable (or archive them into `libgame_aot.a`
and pass `-Wl,-force_load,$(SRCROOT)/libgame_aot.a` in Xcode *Other Linker Flags*). When the PE
loader maps each PE image at runtime, it prefers the module's compiled base address and binds
its signed `__TEXT` code automatically with zero `MAP_JIT` pages.

## Build, verify and install

The default output is a Release `.app` for iOS 26.0 or later. Use `--debug` for development
or specify an `.ipa` output for export. Building an archive verifies the staged app before
zipping it. Only standalone verification of an archive extracts the payload.

```sh
tools/opsdb.sh ios-devices --json
tools/opsdb.sh ios-identities --json
tools/opsdb.sh ios-bundle /path/to/Game --team "$TEAM_ID" --device "$UDID" \
  --out out/ios/Game.app --install --launch
tools/opsdb.sh ios-verify out/ios/Game.app
tools/opsdb.sh ios-install out/ios/Game.app --device "$UDID" --launch --json
```

Select the full Xcode installation and sign in under Xcode Accounts. Unlock the paired phone
and enable Developer Mode. Use either the CoreDevice identifier or UDID. The JSON envelope
contains `data.devices` or `data.identities`. Transport and state use CoreDevice values,
including `wired`, `localNetwork` and `unavailable`. Unknown free space is null. Team IDs are
inferred from installed provisioning profiles whose developer certificates match the identity.

* `--team` uses the checked-in PortHost Xcode project to stage the prelinked executable
  and resources and let Xcode manage provisioning and signing. It enables provisioning
  updates and device registration. Omit `--device` for a generic iOS build.
* For manual signing pass `--sign "$IDENTITY"` and `--provisioning-profile "$PROFILE"`.
  Use the full certificate name or SHA-1 from `ios-identities`. The profile must authorize
  the certificate, app ID, requested capabilities and selected device.
* Personal Teams should use the default minimal entitlements. They cannot provision the
  extended memory capabilities. Use `--memory-entitlements` only with a team and profile
  authorized for both increased memory and extended virtual addressing.
* `--target sim` is ad-hoc signed and omits device-only entitlements. For offline device
  checks only, pass `--allow-adhoc` to both `ios-bundle` and `ios-verify`. This still
  requires a valid code signature. Ad-hoc device apps cannot be installed.
* `--xcode-project` additionally exports a separate XcodeGen spec, persistent AOT objects
  and references to the final app. For an IPA it keeps a sibling resources app. The normal
  build and install commands have no XcodeGen dependency.

PortHost shows startup progress until first presentation, and displays boot errors with a
copyable path to `Documents/Logs/port-runner.log`. Saves use the container's Translator
directory. Mutable caches live in `Library/Caches`. The bundled shader cache is read-only.
Scene deactivation gates Metal commits and presentation. Background entry waits up to
500 ms for pending Metal 4 feedback and logs a timeout. Test suspension, route changes,
interruptions and resumption on the target device before relying on them.

## Current Execution Status (Milestones #1–#3)

- **Milestone #1 (Complete)**: Every universal Blood runtime package (`pe-image`, `wwise-*`,
  `dxil-*` / `native-*` / `shader-*`, `d3d12-*`, `win32-*`, `x86-*`, `port-runner`,
  `port-ios-host`) cross-compiles to `ios-arm64` via `scripts/build_ios_staticlibs.sh` with zero
  `MAP_JIT` crashes, cache-only precompiled shaders, UIKit surface/touch/pasteboard, RemoteIO
  audio, and GameController+CoreHaptics support. *(Note: `port-ios-host` stays strictly
  `.Process`-free; see `blood/README.md` for `blood 0.0.26` staticlib caveats such as `--lto off`
  and `llvm-objcopy --globalize-symbol` for static AOT registration symbols.)*
- **Milestone #2 (Complete)**: Offline `.aot` -> ARM64 Mach-O `.o` static compiler
  (`port-runner --emit-static-o`, `tools/opsdb.sh aot-static-obj`, alias `aot-to-o`) plus
  zero-`MAP_JIT` static-AOT execution (`PORT_EXEC_MODE=static-aot` / locked-down iOS) running
  natively out of Apple-signed `__TEXT`.
- **Milestone #3 (Complete)**: One-command iOS `.app` / `.ipa` packager, verifier, and XcodeGen
  emitter (`tools/opsdb.sh ios-bundle` / `ios-verify`) bundling static `.aot.o` modules, flat
  `game.toml` + `Game/` + portable Tier-1 `ShaderCache/`, and code signing.
