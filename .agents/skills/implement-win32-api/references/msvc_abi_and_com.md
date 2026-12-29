# MSVC x64 C++ ABI, COM Vtables & `win32-*` Middleware Reference

Battle-tested lessons learned from binary-verifying retail Windows x64 DLLs (NvCloth 1.1.6,
DirectStorage 1.2, DirectML, XAudio2/XAPO, FMOD Studio, D3DReflect, Bink2, XeSS, CLR/Mono).

## 1. MSVC x64 C++ ABI Pitfalls (Verify Against Retail Binary, Never Guess!)

1. **MSVC reverses overloaded virtual methods in vtable slot order.**
   - When a C++ class declares overloaded virtual methods (especially `const` vs non-`const`, e.g.,
     `getCurrentParticles()` and `getCurrentParticles() const`), MSVC places them in **reverse**
     declaration order in the vtable!
   - Always dump the retail PE vtable / disassembly before locking down slot indices.
2. **WinMD / Media Foundation alphabetical vtable ordering.**
   - Some WinRT/MF COM interfaces (`IMFDXGIDeviceManager`) sort methods alphabetically rather than
     in conceptual groups. Check official WinMD/Windows SDK headers.
3. **Hidden `sret` struct return convention.**
   - Any C++ return struct whose size is **not** 1, 2, 4, or 8 bytes (e.g., `PxVec3` = 12 B,
     `MappedRange` = 16 B, `DML_BINDING_PROPERTIES`) is returned via a hidden `sret` pointer:
     - Member method: `(this: rcx, sret: rdx, arg1: r8, arg2: r9, ...)` → **must return `sret` in `rax`**!
     - Free function: `(sret: rcx, arg1: rdx, ...)` → **must return `sret` in `rax`**!
4. **Mixed integer + floating-point Win64 arguments on ARM64 (`win64_bridge!`).**
   - In Win64 ABI, argument slot `k` (`0..3`) maps positionally to `(rcx/xmm0, rdx/xmm1, r8/xmm2, r9/xmm3)`.
   - Example: `void setSolverFrequency(this, float)` puts `this` in `rcx` (slot 0) and `float` in
     **`xmm1`** (slot 1 — NOT `xmm0`!).
   - On `aarch64`, `extern "C" fn(*mut T, f32)` expects `f32` in **`s0`**, NOT `s1`!
   - **Fix:** Route EVERY mixed int+float Win64 function through the explicit Win64↔AAPCS64
     marshaling in `port-wave-abi` / `win32-abi-core` / package-local `native/` trampolines (see
     `blood/README.md` §7), never relying on implicit AAPCS64 float-register assignment.
5. **MSVC virtual scalar deleting destructor.**
   - Slot 0 of a polymorphic C++ class is `virtual ~Class()`, whose MSVC x64 signature is
     `unsafe extern "win64" fn(this: *mut T, flags: u32) -> *mut T` (frees memory when `(flags & 1) != 0`).
6. **Dual-interface COM & invalid sentinel objects.**
   - Multi-interface COM objects (e.g., `IXAPO` + `IXAPOParameters`, `IMFMediaBuffer` + `IMF2DBuffer2` + `IMFDXGIBuffer`)
     must preserve canonical `IUnknown` pointer identity across `QueryInterface` and share an atomic refcount.
   - Shader reflection lookup methods (`ID3D12ShaderReflection::GetConstantBufferByName`) return
     non-null **invalid sentinel objects** whose `GetDesc` returns `E_FAIL` (callers dereference the
     returned pointer without null checks!).
7. **Always release internal locks before `call_guest8`.**
   - Guest callbacks (`WNDPROC`, `ID3DInclude::Open`, guest `IXAPO::Process`, Mono internal calls,
     P/Invoke, `qsort`, `EnumWindows`) can re-enter `win32-rt`. Always drop `Mutex`/`RwLock` guards
     before calling `crate::call_guest8(...)`.
8. **Mach `SuspendThread` self-suspension rule.**
   - Never call Mach `thread_suspend` on the current thread (permanent deadlock!). Park self-suspends
     on a `Condvar` until another thread calls `ResumeThread`, and use a lifecycle guard (`mark_exiting`)
     so exiting threads never leak Mach suspend counts.

## 2. Fast-Path Dispatch & Builtin Tables (`blood/packages/port-dll-tables`, `port-runner`)

JIT and static-AOT dispatch bypass full host-transfer spills for inline `APFT` fast thunks and
pure-integer / pure-float-math leaf builtins registered via `port-dll-tables` and
`port-builtin-pe`. Keep pure-integer leaves free of guest callbacks or unwinding, and preserve
explicit float-slot alignment for pure-float math entries.

Verify tables & generators with:
```sh
for g in tools/gen_*.py; do python3 "$g" --check; done
```

## 3. Native Middleware Builtins (`blood/packages/win32-*`)

Before writing a new shim or assuming a DLL is a stub, check the native packages already built
under `blood/packages/`:

| Domain | Blood Packages | Real Capability |
|---|---|---|
| **GPU Upscalers & Vendor** | `win32-gpu-vendor`, `cubin-metal`, `dlss45-metal` | MetalFX Temporal/Spatial/bilinear upscale (D3D12 & D3D11), PTX-to-MSL `cubin-metal` / `dlss45-metal`, real Apple Silicon `AGSGPUInfo` |
| **GPU Compute / Streaming / Shaders** | `win32-gpu-vendor`, `win32-d3dcompiler`, `win32-d3dx*` | GDeflate v1 + D3D12 CopyQueue uploads, CPU-backed D3D12 DirectML ops, `D3DReflect`/`D3DPreprocess`, NRI/NRD, shaders (`tests/fixtures/win32-rt/nrd_shaders/`) |
| **Video, 2D & Text** | `win32-bink2`, `bink2-codec`, `bink2-vt`, `win32-mf*`, `win32-d2d*`, `win32-msctf-ext`, `win32-icu-*` | Bink2 + Bink Audio + `KB2v` VideoToolbox HEVC, Media Foundation, DirectWrite + Direct2D, TSF (`CLSID_TF_ThreadMgr`), ICU |
| **Audio** | `win32-audio`, `win32-xaudio2`, `win32-fmod-openal-ext`, `win32-dsound`, `win32-winmm*` | WASAPI render/capture/`ISpatialAudioClient`, XAudio2.9 + X3DAudio + live XAPO chains, FMOD Core + Studio `.bank`/`FSB5` live CoreAudio mixer, DirectSound 8, OpenAL 1.1 |
| **Physics & Cloth** | `win32-t3-gaming-*` / `win32-system-misc` | Native NvCloth solver (`PhysX3*` runs retail PE via ARM64 JIT) |
| **.NET / Mono CLR** | `win32-mscoree-*`, `win32-mscorwks-*`, `win32-t3-dotnet-aux` | Host/ECMA-335 CLR/CIL interpreter fallback |
| **Networking & Crypto** | `win32-ws2`, `win32-net`, `win32-bcrypt*`, `win32-crypt32*`, `win32-crypt-extra`, `win32-wintrust-ext`, `win32-winhttp-ext`, `win32-wininet-ext` | POSIX Winsock2, Apple `CryptoKit` (`blood/native/cryptokit/`), `CommonCrypto`, `Security.framework`, and `Network.framework` (never unaudited `std.crypto`/`pkg/tls`!) |
| **Input & Platform** | `win32-input`, `win32-dinput`, `win32-setupapi*`, `win32-steam`, `win32-eos`, `win32-pspc` | `GameController` + CoreHaptics, DirectInput 8, live `GameInput`, DualSense `IOHIDManager` + USB container pairing, Steam / EOS / PSPC SDK shims |

## 4. Blood `0.0.26` Hygiene
- Run `blood --db <isolated> lint` (separate DB from `blood test`) with `0` warnings on touched files.
- Keep `blood/packages/win32-*/` free of Metal/`port-metal4`/`objc2`, unique in top-byte handle
  tags, and annotated with `LGPL-2.1-or-later` headers when ported from Wine (`scripts/audit_repo_hygiene.sh`).
