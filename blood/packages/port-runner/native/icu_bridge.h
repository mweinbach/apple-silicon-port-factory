// SPDX-License-Identifier: MIT OR Apache-2.0
// Native ICU C bridge for `WAVE_OP_ICU_OP` (`0x1801`), backed by Apple's
// built-in `/usr/lib/libicucore.A.dylib` (macOS and iOS) with a bounded
// generational handle slab, symbol cache, and scoped guest-callback trampolines.
#ifndef ASPF_RUNNER_ICU_BRIDGE_H
#define ASPF_RUNNER_ICU_BRIDGE_H

#include <stdint.h>

// Guest callback trampoline invoked from `libicucore` callbacks on the same thread.
// `args_ptr` points to `nargs` packed `uint64_t` values (`0 <= nargs <= 8`).
typedef uint64_t (*aspf_icu_guest_cb_fn)(uint64_t ctx_h, uint64_t fn_va, uint32_t nargs, uint64_t args_ptr);

// Wire status codes (match `port_wave_abi.WAVE_HOST_*`).
#define ASPF_ICU_OK 0
#define ASPF_ICU_INVALID_ARG (-1)
#define ASPF_ICU_BUFFER_TOO_SMALL (-2)
#define ASPF_ICU_NOT_FOUND (-3)
#define ASPF_ICU_NOT_SUPPORTED (-6)
#define ASPF_ICU_UNAVAILABLE (-38)

// Push a thread-local guest callback trampoline, returning an opaque depth token.
// Must be paired with `aspf_runner_icu_pop_guest_cb`.
uint64_t aspf_runner_icu_push_guest_cb(aspf_icu_guest_cb_fn fn, uint64_t ctx_h);
void aspf_runner_icu_pop_guest_cb(uint64_t token);

// Dispatch one `WAVE_OP_ICU_OP` (`0x1801`) subop.
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = ntstatus (ICU UErrorCode, low 32 bits).
int32_t aspf_runner_icu_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
);

#endif // ASPF_RUNNER_ICU_BRIDGE_H
