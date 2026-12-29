---
name: implement-win32-api
description: Implement or fix a Windows OS, CRT, COM, graphics, audio, or middleware export in blood/packages/win32-* (kernel32, ntdll, ucrt, user32, d3d12, d3d11, dxgi, vulkan-1, wasapi, xinput, hid, secur32, crypt32, steam_api64, etc.). Use when port-runner reports "UNIMPLEMENTED dll!name", win32-audit flags missing imports, or a Windows API behaves incorrectly.
---

# Implement or Fix a Windows API (`blood/packages/win32-*`)

Follow `AGENTS.md` and `blood/README.md` hard rules: keep `blood/packages/` 100% game-agnostic,
never reference Metal / `port-metal4` / `objc2` inside `win32-*`, never use unaudited Blood
crypto/TLS packages in production paths, never fake success on unimplemented behavior, and assume
all guest pointers are unaligned.

For deep ABI rules (MSVC reversed overload vtables, `sret`, mixed int/float ABI, dual-interface
COM, and the catalog of already-implemented native middleware runtimes), read
[msvc_abi_and_com.md](./references/msvc_abi_and_com.md).

## Checklist

1. **Check existing coverage and reproduce the failure.**
   - Search existing exports and aliases first:
     ```sh
     tools/opsdb.sh win32-stats --search <ExportName>
     ```
   - Check [msvc_abi_and_com.md](./references/msvc_abi_and_com.md) before writing a new middleware
     runtime — Bink2, DirectStorage, DirectML, Media Foundation, D3DCompiler (`D3DReflect`),
     DirectWrite/Direct2D, TSF (`msctf`), ECMA-335 CLR/Mono, FMOD Core+Studio, XAudio2 + XAPO,
     DirectSound, OpenAL, NvCloth, NRI/NRD, XeSS/DLSS/FFX/AGS, WinHTTP/libcurl,
     Schannel/Crypt32/BCrypt/WinVerifyTrust, and GameInput already exist under `blood/packages/win32-*`.
   - Reproduce with `port-runner`, adding `-v` / `--trace` or `--no-run`. Audit a game install up
     front with `tools/opsdb.sh win32-audit /path/to/game/`.
   - *(Note: `tools/opsdb.sh scaffold-dll` targeted the archived Rust `crates/win32-rt/src/misc/`
     and returns an honest error when `crates/` is absent.)*

2. **Verify the exact Windows x64 ABI and contract.**
   - Verify against `third_party/directx-headers`, Microsoft docs, or the retail PE vtable /
     disassembly (never guess C++ vtable slot order — MSVC **reverses** overloaded virtual methods,
     and some WinMD/MF interfaces sort alphabetically!).
   - Exact Win64 types: `BOOL = i32`, `DWORD = u32`, `LONG = i32`, `WCHAR = u16`, `HANDLE = u64`.
     Always access guest memory through unaligned-safe helpers (`port-guest-mem` / `port-bytes`).
     In Blood `0.0.26`, `@repr(C, nopad)` asserts zero padding and does **not** pack.
   - **Mixed int/float ABI on ARM64:** In Win64 ABI, argument slot `k` (`0..3`) maps positionally to
     `(rcx/xmm0, rdx/xmm1, r8/xmm2, r9/xmm3)`; wire mixed int+float signatures via `port-wave-abi`
     / `win32-abi-core` / package-local `native/` trampolines so float args land in the right slot.
   - **Hidden `sret` returns:** Structs not of size 1/2/4/8 bytes pass hidden `sret` in `rdx`
     (member) or `rcx` (free) and **must return `sret` in `rax`**.
   - **Guest callbacks & lock safety:** Drop internal locks before re-entering guest code so
     re-entrant calls never deadlock.
   - **Licensing & handle tags:** If ported or adapted from Wine, include both
     `// SPDX-License-Identifier: LGPL-2.1-or-later` and an explicit upstream copyright/origin comment
     in the first 20 lines of the file (`scripts/audit_repo_hygiene.sh` `[10/10]`). Keep top-byte
     handle tags unique across `win32-*` (`[9/10]`).

3. **Implement real Apple-platform behavior (or an honest failing stub).**
   - Back OS APIs with real macOS/iOS primitives (`win32-window`, `win32-audio`, `d3d12-*` — never
     direct Metal or `objc2` in `win32-*`).
   - Keep `port-runner` and `port-ios-host` `.Process`-free for iOS sandbox safety.
   - Back crypto/hashing/TLS with Apple `CommonCrypto`, `arc4random_buf`, `blood/native/cryptokit/`,
     and `Security.framework` / `Network.framework`.
   - If a stub is unavoidable, report it honestly and return the documented failure code
     (`E_NOTIMPL`, `ERROR_CALL_NOT_IMPLEMENTED`, `FALSE`). Never stub shipping compression DLLs
     (`oo2core_*`, `zstd`, `lz4`) with fake `memcpy`s.

4. **Check sharding, tables & generator sync.**
   - `146` W2–W5 Win32 leaf packages feed the `19` Stage-3 `staticlib` domain shards
     (`win32-shard-*`) declared in `blood/data/win32_shards.json`.
   - Run all `5` generators and the repo hygiene audit:
     ```sh
     for g in tools/gen_*.py; do python3 "$g" --check; done
     bash scripts/audit_repo_hygiene.sh
     ```
   - *(Note: the legacy Rust `crates/win32-rt/build.rs` `#[cfg(test)]` scanner and
     `audit_win32_module.py` script are archived on `legacy-rust`. `win32-sync` also targeted
     `crates/win32-rt/src` and returns an honest error when `crates/` is absent; `db/win32_apis.tsv`
     is maintained directly as the canonical catalog and validated by `tools/opsdb.sh doctor`.)*

5. **Test and cross-check targets.**
   - Add unit tests covering normal, error, null, and unaligned paths.
   - Run from `blood/` with isolated `BLOOD_DB` dirs (one `packages/<name>` per `blood test`,
     and a separate `BLOOD_DB` for `blood lint`!):
     ```sh
     (cd blood && blood --db /tmp/aspf-test-db test packages/<win32-pkg>)
     (cd blood && blood --db /tmp/aspf-lint-db lint packages/<win32-pkg>/<file>.blood)
     tools/opsdb.sh doctor --repo .
     scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
     ```
   - For guest-facing behavior, also run relevant suites in `tests/guest-corpus/` via
     `python3 tools/blood_guest_corpus.py --runner ./out/port-runner`.

6. **Commit cleanly.**
   - Commit Blood code, tests, and any updated `blood/data/*.tsv` or `db/*.tsv` together:
     `win32: implement <dll>!<Name>` (or `d3d11:` / `d3d12:` / `vulkan:` / `audio:`).
