// SPDX-License-Identifier: MIT OR Apache-2.0
// Native macOS-only `dlopen` OpenCL.framework bridge for `WAVE_OP_OPENCL_OP`
// (`0x1607`). On iOS (`TARGET_OS_IPHONE`), returns `ASPF_OPENCL_UNAVAILABLE`
// so the built-in CPU OpenCL 1.2 runtime executes cleanly.
#ifndef ASPF_RUNNER_OPENCL_BRIDGE_H
#define ASPF_RUNNER_OPENCL_BRIDGE_H

#include <stdint.h>

// Wire status codes (match `port_wave_abi.WAVE_HOST_*`).
#define ASPF_OPENCL_OK 0
#define ASPF_OPENCL_INVALID_ARG (-1)
#define ASPF_OPENCL_BUFFER_TOO_SMALL (-2)
#define ASPF_OPENCL_NOT_FOUND (-3)
#define ASPF_OPENCL_ACCESS_DENIED (-4)
#define ASPF_OPENCL_BUSY_REENTRANT (-5)
#define ASPF_OPENCL_NOT_SUPPORTED (-6)
#define ASPF_OPENCL_UNAVAILABLE (-38)

// Dispatch one OpenCL bridge subop.
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status (e.g. cl_int).
int32_t aspf_runner_opencl_dispatch(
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

#endif // ASPF_RUNNER_OPENCL_BRIDGE_H
