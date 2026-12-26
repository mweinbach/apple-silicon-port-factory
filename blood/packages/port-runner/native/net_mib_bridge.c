// SPDX-License-Identifier: MIT OR Apache-2.0
// Stub native network MIB bridge (`W25-0` contract; filled by `W25-1D`).
// Returns honest `ASPF_NET_MIB_UNAVAILABLE` (`-38`, matching
// `port_wave_abi.WAVE_HOST_UNAVAILABLE`) for every subop.
#include "net_mib_bridge.h"

#include <stddef.h>

int32_t aspf_runner_net_mib_dispatch(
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
) {
    (void)subop;
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)a4;
    (void)a5;
    (void)a6;
    (void)a7;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (rep_u64 != NULL) {
        for (int i = 0; i < 6; i++) {
            rep_u64[i] = 0u;
        }
    }
    return ASPF_NET_MIB_UNAVAILABLE;
}
