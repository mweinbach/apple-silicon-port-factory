// SPDX-License-Identifier: MIT OR Apache-2.0
// Native macOS-only opt-in `dlopen` bridge for `WAVE_OP_STEAM_EOS_OP`
// (`0x1604`) subops `110..=112` (CoreCLR `hostfxr_main`,
// `hostfxr_main_startupinfo`, and Unity Mono `mono_unity_set_vprintf_func`).
//
// Strictly opt-in via host-controlled environment variables:
//   - `PORT_HOSTFXR_PATH` (fallback `AW2_HOSTFXR_PATH`)
//   - `PORT_MONO_PATH` (fallback `AW2_MONO_PATH`)
// Never probes system, package-manager, home, or framework directories.
// Rejects unset, empty, relative, embedded-NUL, and non-regular (`S_ISREG`
// after `realpath`) paths. Never links `libhostfxr` or `libmono` directly, and
// never calls private Apple SPI. On iOS (`TARGET_OS_IPHONE`) and non-Apple
// targets, compiles with zero `<dlfcn.h>` references and returns
// `ASPF_DOTNET_UNAVAILABLE` (`-38`).
//
// ABI safety: `mono_unity_set_vprintf_func` NEVER forwards raw Win64 guest
// function pointers to native ARM64 Mono. `a0 == 0` passes `NULL` (and when
// Mono is not already loaded, returns `ASPF_DOTNET_OK` with `rep_u64[0] = 0`
// without triggering `dlopen`). `a0 != 0` passes a safe AAPCS64 `vsnprintf`
// trampoline writing clamped output to `stderr`.
//
// Subop wire contract:
//   - `110` (`ASPF_DOTNET_SUBOP_HOSTFXR_MAIN`):
//       `in_buf` = `u32_le argc || lp32(arg_0) || ... || lp32(arg_{argc-1})`
//       (`argc <= 1024`, `in_len <= 1 MiB`, no embedded NULs, no trailing bytes).
//       Returns `ASPF_DOTNET_OK` with `rep_u64[0] = (uint32_t)rc_i32`, or
//       `ASPF_DOTNET_UNAVAILABLE` (`-38`) if unconfigured/unavailable.
//   - `111` (`ASPF_DOTNET_SUBOP_HOSTFXR_MAIN_STARTUPINFO`):
//       `in_buf` = subop `110` payload followed by
//       `opt_lp32(host_path) || opt_lp32(dotnet_root) || opt_lp32(app_path)`
//       where length `0xFFFFFFFF` encodes `NULL` (`.None`).
//       Returns `ASPF_DOTNET_OK` with `rep_u64[0] = (uint32_t)rc_i32`, or
//       `ASPF_DOTNET_UNAVAILABLE` (`-38`) if unconfigured/unavailable.
//   - `112` (`ASPF_DOTNET_SUBOP_MONO_SET_VPRINTF`):
//       `a0 == 0` clears (`NULL`); `a0 != 0` (canonical `1`) installs the safe
//       AAPCS64 `vsnprintf` trampoline (never dereferences `a0`). `in_len` must
//       be `0`. `rep_u64[0]` is `1` if forwarded to a loaded native Mono dylib,
//       else `0`.
#ifndef ASPF_RUNNER_DOTNET_OPT_BRIDGE_H
#define ASPF_RUNNER_DOTNET_OPT_BRIDGE_H

#include <stdint.h>

// Wire status codes matching `port_wave_abi.WAVE_HOST_*`.
#define ASPF_DOTNET_OK 0
#define ASPF_DOTNET_INVALID_ARG (-1)
#define ASPF_DOTNET_BUFFER_TOO_SMALL (-2)
#define ASPF_DOTNET_NOT_FOUND (-3)
#define ASPF_DOTNET_ACCESS_DENIED (-4)
#define ASPF_DOTNET_NOT_SUPPORTED (-6)
#define ASPF_DOTNET_UNAVAILABLE (-38)

// `WAVE_OP_STEAM_EOS_OP` (`0x1604`) subop codes.
#define ASPF_DOTNET_SUBOP_HOSTFXR_MAIN 110u
#define ASPF_DOTNET_SUBOP_HOSTFXR_MAIN_STARTUPINFO 111u
#define ASPF_DOTNET_SUBOP_MONO_SET_VPRINTF 112u

// Wire bounds and optional-string sentinel.
#define ASPF_DOTNET_MAX_ARGC 1024u
#define ASPF_DOTNET_MAX_PAYLOAD (1024u * 1024u)
#define ASPF_DOTNET_OPT_NONE_LEN 0xFFFFFFFFu

// Dispatch one opt-in dotnet bridge subop (`110..=112`).
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status.
int32_t aspf_runner_dotnet_dispatch(
    uint32_t subop,
    uint64_t a0,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
);

#endif // ASPF_RUNNER_DOTNET_OPT_BRIDGE_H
