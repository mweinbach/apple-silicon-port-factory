---
name: audio-and-windowing
description: Develop or debug Win32 windowing, AppKit/UIKit main-thread messaging, DPI/Retina scaling, borderless fullscreen, raw mouse/keyboard/IME/TSF, XInput/DirectInput/GameInput/DualSense HID, WASAPI/ISpatialAudioClient/XAudio2 XAPO/FMOD/DirectSound/OpenAL/Bink Audio on CoreAudio, or the universal blood/packages/wwise-* 2022.1 runtime. Use when fixing UI deadlocks, window resize/focus/fullscreen bugs, input/gamepad/haptics issues, audio glitches/hotplug/capture, or Wwise/FMOD/XAudio2 bugs.
---

# Windowing, Input, Native Audio Engines & Universal Wwise

See [audio_and_input_matrix.md](./references/audio_and_input_matrix.md) for the complete source map
across all windowing, TSF/IME, gamepad/HID, WASAPI, XAudio2/XAPO, FMOD Core+Studio, DirectSound 8,
OpenAL 1.1, Bink Audio, and Wwise 2022.1 modules plus all debug environment knobs.

## 1. Windowing & Input (`blood/packages/win32-{window,user32-*,win32u-*,input,dinput,setupapi*,imm32-ext,msctf-ext}`)

### Non-Negotiable Threading & Deadlock Rules
1. **AppKit (macOS) / UIKit (iOS) owns the process main thread.** Guest code and `WndProc`
   **NEVER** run on the main thread; `WndProc` runs strictly on the creating Win32 thread inside
   `GetMessage`/`PeekMessage`/`SendMessage`/`DispatchMessage`.
2. **THE DEADLOCK RULE:** `window_create` is the **only** `dispatch_sync` onto the main queue.
   Every other UI mutation (destroy, frame/resize, style, fullscreen toggle, show/hide, title,
   cursor, warp) MUST be FIFO `dispatch_async` capturing plain values only. **Never hold a window
   lock on a Win32 thread while synchronously waiting on the main thread.**
3. **Never call guest code from AppKit/UIKit delegates.** Queue events onto the owning Win32
   thread's message queue (integrated with the kernel wait lock for `MsgWaitForMultipleObjects[Ex]`).
4. **Cross-platform & headless guards:** Keep AppKit/IOKit and UIKit counterparts separated in
   package-local `native/` shims (remember Blood `0.0.25` has no `Ffi.ios`; `scripts/build_ios_staticlibs.sh`
   strips macOS frameworks for `ios-arm64`). Keep `PORT_HEADLESS=1` working cleanly (synthetic
   1920×1080 display, zero `NSApplication` — required for CI and unit tests).

### Key Windowing, IME & Controller Invariants
- **Fullscreen & mixed-DPI:** `window_set_dxgi_fullscreen` (`win32-window`) saves/restores
  frame, `styleMask`, `level`, and `collectionBehavior` and guards `window_set_frame`/`style`
  against clobbering active borderless fullscreen. Mixed-DPI displays propagate `WM_DPICHANGED`.
- **Hooks, icons, clipboard & TSF/IME:** `SetWindowsHookEx*`, PE `LoadIcon` resources,
  `EnumDisplayMonitors`, `NSPasteboard` clipboard, HIToolbox `'uchr'`/`UCKeyTranslate`,
  `win32-imm32-ext`, and `win32-msctf-ext` (`CLSID_TF_ThreadMgr`) are implemented natively.
- **Raw mouse & controllers:** `AW2_RAW_MOUSE=auto|gc|nsevent` (`GCMouse` with >500 ms fallback to
  `NSEvent`). `GameController` + CoreHaptics drives `xinput1_4`, `dinput8`, and `gameinput`. Sony
  DS4/DualSense (`VID 054C`) exposed via `IOHIDManager` + `SetupDi*` are **hidden from XInput** to
  prevent duplicate controllers, and pair USB audio-haptics via `SPDRP_BASE_CONTAINERID` ↔
  `PKEY_Device_ContainerId`.

## 2. Native Audio Stack (`blood/packages/win32-audio`, `win32-xaudio2`, `win32-fmod-openal-ext`, `win32-dsound`, `win32-bink2`, `wwise-*`)

- **WASAPI → CoreAudio (`blood/packages/win32-audio`):** Shared-mode float32 render (48 kHz stereo
  default), read-only-probed silent `eCapture`/`eAll` + `IAudioCaptureClient` (**zero TCC mic
  prompt**), real `ISpatialAudioClient` (static beds + up to 128 3D objects), `IAudioSessionManager2`,
  `ActivateAudioInterfaceAsync`, Mach RT scheduling (`avrt`), and `IMMNotificationClient`
  hotplug (`AUDCLNT_E_DEVICE_INVALIDATED` on removal/format change; default switch does **not**
  invalidate running streams).
- **Native Windows Audio Middleware (all CoreAudio/Null-backed):**
  - `win32-xaudio2` — XAudio2.9 + X3DAudio + real dual-interface COM `IXAPO`/`IXAPOParameters`
    (`CreateAudioReverb`, `CreateAudioVolumeMeter`, `CreateFX` `FXEQ`/`FXMasteringLimiter`/
    `FXReverb`/`FXEcho`) + arbitrary guest COM `IXAPO` chains (always drop locks before calling
    back into guest code!).
  - `win32-fmod-openal-ext` — Pure-Blood `FSB5` (PCM/IMA-ADPCM/FADPCM) & RIFF `FEV ` `.bank`
    parser + live FMOD Core & Studio mixer, plus OpenAL 1.1 playback.
  - `win32-dsound` and `win32-bink2` (Bink Audio DCT/RDFT).
- **Universal Wwise 2022.1 (`blood/packages/wwise-{format,vorbis,dsp,engine}`):** Standalone
  `.bnk`/`.wem` v145 parser, Vorbis decoder, 21 DSP plugins, `CAkBus::IsMixingBus` pass-through
  folding, and partitioned overlap-add FFT convolver (`00 04 02 00` BFloat16 / `00 04 00 00`
  Float32 IRs). DC test-bank helpers: `tools/audio_dc_bank.py` & `tools/audio_dc_analyze.py`
  (legacy AW2-specific `tools/audio_harness.sh` / `audio_oracle.sh` are archived on `legacy-rust`).

## Verification Checklist

Run sequentially from `blood/` with an isolated `BLOOD_DB` (one `packages/<name>` per invocation;
keep `blood lint` in a separate `BLOOD_DB` and never reuse a DB across worktrees):

```sh
# Windowing, input, TSF, gamepads & HID (one package per call)
(cd blood && for p in win32-window win32-input win32-dinput win32-setupapi win32-imm32-ext win32-msctf-ext; do
  blood --db /tmp/aspf-audio-test test "packages/$p" || exit 1
done)

# WASAPI + native audio middleware + Wwise 2022.1
(cd blood && for p in win32-audio win32-xaudio2 win32-fmod-openal-ext win32-dsound win32-bink2 wwise-format wwise-vorbis wwise-dsp wwise-engine; do
  blood --db /tmp/aspf-audio-test test "packages/$p" || exit 1
done)

# Hygiene & runner / iOS staticlib builds (when touching cross-cutting code or native shims)
bash scripts/audit_repo_hygiene.sh
scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s
```
