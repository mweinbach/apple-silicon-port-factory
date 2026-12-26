// SPDX-License-Identifier: MIT OR Apache-2.0
// Native Darwin sysctl/getifaddrs/getifmaddrs/libproc/ICMP/MIB/route/ARP/
// resolv and POSIX HTTP listener + raw stream C11 bridge for
// `WAVE_OP_NET_MIB_OP` (`0x1109`) on macOS and iOS.
#ifndef ASPF_RUNNER_NET_MIB_BRIDGE_H
#define ASPF_RUNNER_NET_MIB_BRIDGE_H

#include <stdint.h>

// Wire status codes (match `port_wave_abi.WAVE_HOST_*`).
#define ASPF_NET_MIB_OK 0
#define ASPF_NET_MIB_INVALID_ARG (-1)
#define ASPF_NET_MIB_BUFFER_TOO_SMALL (-2)
#define ASPF_NET_MIB_NOT_FOUND (-3)
#define ASPF_NET_MIB_ACCESS_DENIED (-4)
#define ASPF_NET_MIB_BUSY_REENTRANT (-5)
#define ASPF_NET_MIB_NOT_SUPPORTED (-6)
#define ASPF_NET_MIB_UNAVAILABLE (-38)

// Subop catalog handled natively in `net_mib_bridge.c`:
//   0      allowlisted sysctl(mib) (CTL_NET / CTL_HW)
//   1      enumerate_host_interfaces (getifaddrs)
//   2      read_anycast_v6 (getifaddrs + SIOCGIFAFLAG_IN6)
//   3      read_ipv4_routes (PF_ROUTE NET_RT_DUMP)
//   4      read_netio_neighbours (PF_ROUTE NET_RT_FLAGS RTF_LLINFO)
//   5      read_netio_routes (PF_ROUTE NET_RT_DUMP v4/v6)
//   6..=9  read_{icmp,ip,tcp,udp}_stats (sysctl CTL_NET)
//   10..=11 read_{tcp,udp}_endpoints (own-process libproc on macOS)
//   12     tcp_abort_loopback (shutdown matched loopback TCP socket, macOS)
//   13     tcp_observed_window (getsockopt TCP_CONNECTION_INFO, macOS)
//   14     endpoint_counts (v4/v6 counts, macOS)
//   15     validate_if_index (if_indextoname)
//   16     get_igmp_groups_non_loopback (getifmaddrs)
//   20..=22 icmp_{open,close,echo} (SOCK_DGRAM IPPROTO_ICMP/ICMPV6, loopback-only)
//   35     read_ipv4_default_ttl_sys (net.inet.ip.ttl)
//   41     resolv_v6 (res_ninit / /etc/resolv.conf IPv6 nameservers + search)
//   42     posix_user_info (geteuid + getpwuid_r)
//   60..=64 http_listener_{bind,unbind,accept} / http_tcp_{write,close}
//   70..=73 ws_stream_{read,write,abort,close} (raw POSIX TCP stream table)
//   99     cleanup_owner (close all C-owned fds tagged with `a7`)
//
// Dispatch one network MIB / ICMP / HTTP-listener bridge subop.
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status (e.g. Win32 error/errno).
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
);

#endif // ASPF_RUNNER_NET_MIB_BRIDGE_H
