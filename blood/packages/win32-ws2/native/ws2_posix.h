#ifndef ASPF_WS2_POSIX_H
#define ASPF_WS2_POSIX_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Canonical address families, socket types, and protocols. */
enum {
    ASPF_WS2_AF_INET    = 1,
    ASPF_WS2_AF_INET6   = 2,
    ASPF_WS2_SOCK_STREAM = 1,
    ASPF_WS2_SOCK_DGRAM  = 2,
    ASPF_WS2_PROTO_DEFAULT = 0,
    ASPF_WS2_PROTO_TCP     = 6,
    ASPF_WS2_PROTO_UDP     = 17
};

/* Canonical getsockopt / setsockopt levels and option identifiers. */
enum {
    ASPF_WS2_LVL_SOCKET = 1,
    ASPF_WS2_LVL_IP     = 2,
    ASPF_WS2_LVL_IPV6   = 3,
    ASPF_WS2_LVL_TCP    = 4
};

enum {
    ASPF_WS2_SO_KEEPALIVE  = 1,
    ASPF_WS2_SO_REUSEADDR  = 2,
    ASPF_WS2_SO_RCVBUF     = 3,
    ASPF_WS2_SO_SNDBUF     = 4,
    ASPF_WS2_SO_BROADCAST  = 5,
    ASPF_WS2_SO_ERROR      = 6,
    ASPF_WS2_SO_TYPE       = 7,
    ASPF_WS2_IP_PKTINFO    = 8,
    ASPF_WS2_IP_TTL        = 9,
    ASPF_WS2_IPV6_V6ONLY   = 10,
    ASPF_WS2_IPV6_PKTINFO  = 11,
    ASPF_WS2_TCP_NODELAY   = 12,
    ASPF_WS2_TCP_KEEPALIVE = 13,
    ASPF_WS2_TCP_KEEPINTVL = 14
};

/* Canonical message flags (input and output). */
enum {
    ASPF_WS2_FLAG_CTRUNC    = 1u << 0,
    ASPF_WS2_FLAG_TRUNC     = 1u << 1,
    ASPF_WS2_FLAG_OOB       = 1u << 2,
    ASPF_WS2_FLAG_PEEK      = 1u << 3,
    ASPF_WS2_FLAG_DONTROUTE = 1u << 4
};

/* Flat control-message record kinds: [u32 kind][u32 len][payload...]. */
enum {
    ASPF_WS2_CMSG_IP_PKTINFO   = 1u, /* 8 B: ipi_addr[4], ipi_ifindex (u32 LE) */
    ASPF_WS2_CMSG_IPV6_PKTINFO = 2u  /* 20 B: ipi6_addr[16], ipi6_ifindex (u32 LE) */
};

/* Maximum bytes staged for one datagram or control block. */
enum {
    ASPF_WS2_MAX_DATA_CAP = 262144u,
    ASPF_WS2_MAX_CTRL_CAP = 1024u,
    ASPF_WS2_MAX_NAME_CAP = 28u
};

/* Returns a non-zero generational socket handle, or 0 on error (*out_errno set). */
uint64_t aspf_ws2_socket(int32_t af, int32_t type, int32_t proto, int32_t *out_errno);

/* Wakes any pending poll on sock, invalidates the handle, and returns 0 or -1. */
int32_t aspf_ws2_close(uint64_t sock, int32_t *out_errno);

int32_t aspf_ws2_bind(uint64_t sock, const uint8_t *addr, uint32_t addr_len, int32_t *out_errno);
int32_t aspf_ws2_getsockname(uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno);

int32_t aspf_ws2_getsockopt(
    uint64_t sock, int32_t level, int32_t opt,
    uint8_t *out_val, uint32_t *inout_len, int32_t *out_errno
);
int32_t aspf_ws2_setsockopt(
    uint64_t sock, int32_t level, int32_t opt,
    const uint8_t *val, uint32_t val_len, int32_t *out_errno
);

/* Configures SO_KEEPALIVE + TCP_KEEPALIVE/TCP_KEEPINTVL (rounded up to >= 1 s),
 * rolling back prior values on partial setsockopt failure. */
int32_t aspf_ws2_set_keepalive(
    uint64_t sock, uint32_t onoff, uint32_t time_ms, uint32_t interval_ms, int32_t *out_errno
);

int32_t aspf_ws2_sendmsg(
    uint64_t sock,
    const uint8_t *addr, uint32_t addr_len,
    const uint8_t *data, uint32_t data_len,
    const uint8_t *ctrl, uint32_t ctrl_len,
    uint32_t flags, int32_t blocking,
    uint32_t *out_sent, int32_t *out_errno
);

int32_t aspf_ws2_recvmsg(
    uint64_t sock,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t flags, int32_t want_ctrl, int32_t blocking,
    uint32_t *out_flags, int32_t *out_errno
);

/* Starts a pure-C worker thread polling sock into C-owned staging buffers.
 * Never enters Blood. If signal_slot_va is non-zero it must be 4-byte aligned
 * (otherwise fails with EINVAL); its EVENT_SIGNALED_BIT and EVENT_AUTO_PULSE_BIT
 * are cleared before spawning and EVENT_SIGNALED_BIT is atomically set (clearing
 * EVENT_AUTO_PULSE_BIT) on completion while preserving upper WAITERS/PULSE_GEN bits.
 * Returns a non-zero generational async-op handle, or 0 on error. */
uint64_t aspf_ws2_async_recvmsg_start(
    uint64_t sock, uint32_t flags, uint32_t data_cap, uint32_t name_cap,
    int32_t want_ctrl, uint64_t signal_slot_va, int32_t *out_errno
);

/* Waits up to timeout_ms (0 = poll, < 0 = infinite) for an async op.
 * Returns 1 if complete (copying staged results), 0 if pending/timed out, -1 if invalid. */
int32_t aspf_ws2_async_wait(
    uint64_t op_handle, int32_t timeout_ms,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t *out_flags, int32_t *out_errno
);

/* Cancels (if pending), joins the worker thread, and frees the op handle.
 * When suppress_signal != 0, skips storing to signal_slot_va if not yet done.
 * Returns 1 if freed, 0 if invalid/already freed. */
int32_t aspf_ws2_async_cancel_and_free(uint64_t op_handle, int32_t suppress_signal);

/* Translates a captured host POSIX errno into a Winsock2 WSA* error code. */
uint32_t aspf_ws2_errno_to_wsa(int32_t err);

/* Returns 1 iff err is EAGAIN/EWOULDBLOCK, 0 otherwise. */
int32_t aspf_ws2_errno_is_wouldblock(int32_t err);

/* Returns 1 iff err is ECANCELED, 0 otherwise. */
int32_t aspf_ws2_errno_is_canceled(int32_t err);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WS2_POSIX_H */
