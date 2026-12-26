// SPDX-License-Identifier: MIT OR Apache-2.0
// Native CoreText / CoreGraphics / CoreFoundation C11 bridge for
// `WAVE_OP_CORETEXT_FONT_OP` (`0x0D09`) and `WAVE_OP_GDIPLUS_DWRITE_OP`
// (`0x1606`) on macOS and iOS. Uses bounded generational handle slabs with
// refcounted payloads so the slab mutex is never held across CoreText,
// CoreGraphics, or file I/O calls.
#ifndef ASPF_RUNNER_CORETEXT_BRIDGE_H
#define ASPF_RUNNER_CORETEXT_BRIDGE_H

#include <stdint.h>

// Wire status codes (match `port_wave_abi.WAVE_HOST_*`).
#define ASPF_CT_OK 0
#define ASPF_CT_INVALID_ARG (-1)
#define ASPF_CT_BUFFER_TOO_SMALL (-2)
#define ASPF_CT_NOT_FOUND (-3)
#define ASPF_CT_NOT_SUPPORTED (-6)
#define ASPF_CT_UNAVAILABLE (-38)

// Dispatch one CoreText/CoreGraphics/ICC/ICU/GDI+ bridge subop.
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status (e.g. GpStatus).
int32_t aspf_runner_ct_dispatch(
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

#endif // ASPF_RUNNER_CORETEXT_BRIDGE_H
