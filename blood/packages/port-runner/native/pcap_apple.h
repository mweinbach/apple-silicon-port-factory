// SPDX-License-Identifier: MIT OR Apache-2.0
// Native C11 bridge for:
//   1. Cross-platform (macOS + iOS) generic middleware observer callback
//      dispatch (`physx`/`cohtml` hooks on `WAVE_OP_STEAM_EOS_OP` 100..=104).
//   2. macOS-only Apple `libpcap` (`/usr/lib/libpcap.A.tbd`, `<pcap/pcap.h>`)
//      BPF compiler and live packet capture (`WAVE_OP_NET_MIB_OP` 100..=108).
//      On iOS (`TARGET_OS_IPHONE`) and non-Apple targets, returns honest
//      `ASPF_PCAP_UNAVAILABLE` (`-38`) without referencing `libpcap`.
#ifndef ASPF_RUNNER_PCAP_APPLE_H
#define ASPF_RUNNER_PCAP_APPLE_H

#include <stdint.h>

// Wire status codes matching `port_wave_abi.WAVE_HOST_*`.
#define ASPF_PCAP_OK 0
#define ASPF_PCAP_INVALID_ARG (-1)
#define ASPF_PCAP_BUFFER_TOO_SMALL (-2)
#define ASPF_PCAP_NOT_FOUND (-3)
#define ASPF_PCAP_ACCESS_DENIED (-4)
#define ASPF_PCAP_NOT_SUPPORTED (-6)
#define ASPF_PCAP_UNAVAILABLE (-38)

// Generic middleware observer callback signature (macOS + iOS).
// `event_kind`:
//   0 = physx_on_completion_task(a0=task_va, a1=run_fn_va) -> return != 0 to consume
//   1 = cohtml_on_first_advance(a0=view_id)
//   2 = cohtml_on_advance(a0=view_id, a1=advance_count)
//   3 = cohtml_on_register_event(a0=view_id, a1=handler_va, name_ptr/name_len)
//   4 = cohtml_on_trigger_event(a0=view_id, a1=advance_count, name_ptr/name_len, flags&1=has_name)
typedef int32_t (*aspf_runner_mw_obs_fn)(
    uint64_t ctx,
    uint32_t event_kind,
    uint64_t a0,
    uint64_t a1,
    uint64_t name_ptr,
    uint32_t name_len,
    uint32_t flags
);

// Register a generic middleware observer for `scope` (`0` = all runners).
// Returns a non-zero token usable with `aspf_runner_mw_obs_unregister`, or `0` on failure.
uint64_t aspf_runner_mw_obs_register(uint64_t scope, aspf_runner_mw_obs_fn fn, uint64_t ctx);

// Unregister an observer previously returned by `aspf_runner_mw_obs_register`.
// Returns `1` if removed, `0` if not found.
uint32_t aspf_runner_mw_obs_unregister(uint64_t token);

// Remove all observers registered for non-zero `scope` (called on runner teardown).
void aspf_runner_mw_obs_clear_scope(uint64_t scope);

// Return the number of active observers matching `scope` (including global scope `0`).
uint32_t aspf_runner_mw_obs_count(uint64_t scope);

// Dispatch one middleware observer event to all matching observers.
// Returns `1` if any observer returned non-zero (consumed), else `0`.
int32_t aspf_runner_mw_obs_dispatch(
    uint64_t scope,
    uint32_t event_kind,
    uint64_t a0,
    uint64_t a1,
    const uint8_t *name,
    uint32_t name_len,
    uint32_t flags
);

// Dispatch one `libpcap` bridge subop (`0..=8`).
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status.
int32_t aspf_runner_pcap_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
);

#endif // ASPF_RUNNER_PCAP_APPLE_H
