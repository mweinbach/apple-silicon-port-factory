// SPDX-License-Identifier: MIT OR Apache-2.0
// Strictly opt-in, macOS-only IOKit WinUSB Tier-1 bridge for
// `WAVE_OP_SETUPAPI_DEV_OP` (`0x1503` subops `40..=43, 49`).
//
// On macOS, enabled ONLY when host `PORT_WINUSB` is set to `"1"`, `"true"`,
// `"yes"`, or `"on"` (case-insensitive). When unset or false, every dispatch
// subop returns `ASPF_WINUSB_UNAVAILABLE` (`-38`) immediately with zero IOKit
// calls. Opens devices non-exclusively and never seizes kernel-claimed USB
// interfaces.
//
// On iOS (`TARGET_OS_IPHONE`) and non-Apple hosts, compiles to fail-closed
// stubs returning `ASPF_WINUSB_UNAVAILABLE` (`-38`) with zero IOKit,
// CoreFoundation, or ExternalAccessory references.
#ifndef ASPF_RUNNER_WINUSB_IOKIT_H
#define ASPF_RUNNER_WINUSB_IOKIT_H

#include <stdint.h>

// Wire status codes matching `port_wave_abi.WAVE_HOST_*`.
#define ASPF_WINUSB_OK 0
#define ASPF_WINUSB_INVALID_ARG (-1)
#define ASPF_WINUSB_TOO_SMALL (-2)
#define ASPF_WINUSB_NOT_FOUND (-3)
#define ASPF_WINUSB_ACCESS_DENIED (-4)
#define ASPF_WINUSB_BUSY_REENTRANT (-5)
#define ASPF_WINUSB_NOT_SUPPORTED (-6)
#define ASPF_WINUSB_UNAVAILABLE (-38)

// Subop numbers on `WAVE_OP_SETUPAPI_DEV_OP` (`0x1503`).
#define ASPF_WINUSB_SUBOP_ENUM 40u
#define ASPF_WINUSB_SUBOP_OPEN_PATH 41u
#define ASPF_WINUSB_SUBOP_CLOSE 42u
#define ASPF_WINUSB_SUBOP_INIT_WINUSB 43u
#define ASPF_WINUSB_SUBOP_CLEANUP_OWNER 49u

// Maximum number of concurrent generational USB handle slab slots.
#define ASPF_WINUSB_MAX_HANDLES 64u

// Maximum accepted UTF-8 byte length of a device path in subop `41`.
#define ASPF_WINUSB_MAX_PATH_BYTES 1024u

// Dispatch one WinUSB bridge subop (`40..=43, 49`).
// `owner_scope` is the owning runner's shard-table direct handle (used to
// isolate open device slots per runner instance; never taken from guest args).
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len (or required bytes on `TOO_SMALL`),
//   [5]    = Win32 error code (0 on success; e.g. 2, 5, 6, 8, 31, 50, 87, 1167).
//
// Binary output formats (all multi-byte integers little-endian):
//   - Subop 40 (`USB_ENUM`):
//       u32 count || count * (
//         u16 vid, u16 pid, u16 rev, u32 location_id,
//         u8 dev_class, u8 dev_subclass, u8 dev_proto, u8 reserved,
//         u16 path_len, u8 path[path_len]
//       )
//       `rep_u64[0] = count`, `rep_u64[4] = total_bytes`.
//   - Subop 41 (`USB_OPEN_PATH`):
//       `in_buf` = UTF-8 `\\?\usb#vid_XXXX&pid_YYYY[&mi_ZZ][#<loc_hex>[#{guid}]]`
//       (case-insensitive; `\\.\usb#` also accepted).
//       `rep_u64[0] = gen_id` (non-zero 32-bit generational handle) on success.
//   - Subop 42 (`USB_CLOSE`):
//       `a0 = gen_id`. `rep_u64[0] = 1` if released, `0` (`rep_u64[5] = 6`) if invalid.
//   - Subop 43 (`USB_INIT_WINUSB`):
//       `a0 = gen_id`.
//       u8 device_speed (1=low, 2=full, 3=high/super+),
//       u8 alt_count,
//       alt_count * (
//         u8 iface_desc[9],
//         u8 pipe_count,
//         pipe_count * (u32 pipe_type, u8 pipe_id, u16 max_packet_size, u8 interval)
//       ),
//       u16 desc_count,
//       desc_count * (u8 desc_type, u8 desc_index, u16 desc_len, u8 bytes[desc_len])
//       `rep_u64[0] = alt_count`, `rep_u64[4] = total_bytes`.
//   - Subop 49 (`USB_CLEANUP_OWNER`):
//       Releases all slots matching non-zero `owner_scope`. `rep_u64[0] = freed`.
int32_t aspf_runner_winusb_dispatch(
    uint64_t owner_scope,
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

// Release all handle slab slots tagged with non-zero `owner_scope` on runner
// teardown. Performs zero IOKit calls when no slots are active for `owner_scope`.
void aspf_runner_winusb_clear_scope(uint64_t owner_scope);

#endif // ASPF_RUNNER_WINUSB_IOKIT_H
