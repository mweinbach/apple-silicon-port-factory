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
    ASPF_WS2_SO_KEEPALIVE         = 1,
    ASPF_WS2_SO_REUSEADDR         = 2,
    ASPF_WS2_SO_RCVBUF            = 3,
    ASPF_WS2_SO_SNDBUF            = 4,
    ASPF_WS2_SO_BROADCAST         = 5,
    ASPF_WS2_SO_ERROR             = 6,
    ASPF_WS2_SO_TYPE              = 7,
    ASPF_WS2_IP_PKTINFO           = 8,
    ASPF_WS2_IP_TTL               = 9,
    ASPF_WS2_IPV6_V6ONLY          = 10,
    ASPF_WS2_IPV6_PKTINFO         = 11,
    ASPF_WS2_TCP_NODELAY          = 12,
    ASPF_WS2_TCP_KEEPALIVE        = 13,
    ASPF_WS2_TCP_KEEPINTVL        = 14,
    ASPF_WS2_SO_DEBUG             = 15,
    ASPF_WS2_SO_ACCEPTCONN        = 16,
    ASPF_WS2_SO_DONTROUTE         = 17,
    ASPF_WS2_SO_LINGER            = 18,
    ASPF_WS2_SO_OOBINLINE         = 19,
    ASPF_WS2_SO_DONTLINGER        = 20,
    ASPF_WS2_SO_SNDTIMEO          = 21,
    ASPF_WS2_SO_RCVTIMEO          = 22,
    ASPF_WS2_IP_TOS               = 23,
    ASPF_WS2_IP_MULTICAST_IF      = 24,
    ASPF_WS2_IP_MULTICAST_TTL     = 25,
    ASPF_WS2_IP_MULTICAST_LOOP    = 26,
    ASPF_WS2_IP_ADD_MEMBERSHIP    = 27,
    ASPF_WS2_IP_DROP_MEMBERSHIP   = 28,
    ASPF_WS2_IP_DONTFRAGMENT      = 29,
    ASPF_WS2_IPV6_UNICAST_HOPS    = 30,
    ASPF_WS2_IPV6_MULTICAST_IF    = 31,
    ASPF_WS2_IPV6_MULTICAST_HOPS  = 32,
    ASPF_WS2_IPV6_MULTICAST_LOOP  = 33,
    ASPF_WS2_IPV6_ADD_MEMBERSHIP  = 34,
    ASPF_WS2_IPV6_DROP_MEMBERSHIP = 35,
    ASPF_WS2_TCP_KEEPCNT          = 36,
    ASPF_WS2_TCP_IDEAL_SEND_BACKLOG = 37
};

/* Canonical message flags (input and output). */
enum {
    ASPF_WS2_FLAG_CTRUNC    = 1u << 0,
    ASPF_WS2_FLAG_TRUNC     = 1u << 1,
    ASPF_WS2_FLAG_OOB       = 1u << 2,
    ASPF_WS2_FLAG_PEEK      = 1u << 3,
    ASPF_WS2_FLAG_DONTROUTE = 1u << 4,
    ASPF_WS2_FLAG_WAITALL   = 1u << 5
};

/* Canonical shutdown modes. */
enum {
    ASPF_WS2_SD_RECEIVE = 0,
    ASPF_WS2_SD_SEND    = 1,
    ASPF_WS2_SD_BOTH    = 2
};

/* Canonical ioctl query identifiers (aspf_ws2_ioctl_u32). */
enum {
    ASPF_WS2_IOCTL_FIONREAD   = 1,
    ASPF_WS2_IOCTL_SIOCATMARK = 2
};

/* Per-socket UDP boolean ioctl option identifiers (aspf_ws2_{set,get}_udp_bool_opt). */
enum {
    ASPF_WS2_UDP_OPT_CONNRESET = 1,
    ASPF_WS2_UDP_OPT_NETRESET  = 2
};

/* Canonical poll event bits (aspf_ws2_poll). */
enum {
    ASPF_WS2_POLL_IN     = 1u << 0,
    ASPF_WS2_POLL_PRI    = 1u << 1,
    ASPF_WS2_POLL_OUT    = 1u << 2,
    ASPF_WS2_POLL_ERR    = 1u << 3,
    ASPF_WS2_POLL_HUP    = 1u << 4,
    ASPF_WS2_POLL_NVAL   = 1u << 5,
    ASPF_WS2_POLL_RDNORM = 1u << 6,
    ASPF_WS2_POLL_RDBAND = 1u << 7,
    ASPF_WS2_POLL_WRNORM = 1u << 8,
    ASPF_WS2_POLL_WRBAND = 1u << 9
};

/* Canonical getaddrinfo flags. */
enum {
    ASPF_WS2_AI_PASSIVE     = 1u << 0,
    ASPF_WS2_AI_CANONNAME   = 1u << 1,
    ASPF_WS2_AI_NUMERICHOST = 1u << 2,
    ASPF_WS2_AI_NUMERICSERV = 1u << 3,
    ASPF_WS2_AI_ALL         = 1u << 4,
    ASPF_WS2_AI_ADDRCONFIG  = 1u << 5,
    ASPF_WS2_AI_V4MAPPED    = 1u << 6
};

/* Canonical getnameinfo flags. */
enum {
    ASPF_WS2_NI_NOFQDN      = 1u << 0,
    ASPF_WS2_NI_NUMERICHOST = 1u << 1,
    ASPF_WS2_NI_NAMEREQD    = 1u << 2,
    ASPF_WS2_NI_NUMERICSERV = 1u << 3,
    ASPF_WS2_NI_DGRAM       = 1u << 4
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

/* Core BSD socket operations on generational handles. */
int32_t aspf_ws2_listen(uint64_t sock, int32_t backlog, int32_t *out_errno);
uint64_t aspf_ws2_accept(
    uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t blocking, int32_t *out_errno
);
int32_t aspf_ws2_connect(
    uint64_t sock, const uint8_t *addr, uint32_t addr_len, int32_t blocking, int32_t *out_errno
);
int32_t aspf_ws2_getpeername(
    uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno
);
int32_t aspf_ws2_shutdown(uint64_t sock, int32_t how, int32_t *out_errno);
int32_t aspf_ws2_set_nonblocking(uint64_t sock, int32_t nonblocking, int32_t *out_errno);
int32_t aspf_ws2_is_nonblocking(uint64_t sock);
int32_t aspf_ws2_ioctl_u32(uint64_t sock, int32_t cmd, uint32_t *out_val, int32_t *out_errno);

/* Stores/reads a per-socket UDP boolean option (ASPF_WS2_UDP_OPT_*, default 1).
 * Returns 0 on success or -1 on invalid socket/option (*out_errno set). */
int32_t aspf_ws2_set_udp_bool_opt(uint64_t sock, int32_t opt, int32_t enabled, int32_t *out_errno);
int32_t aspf_ws2_get_udp_bool_opt(uint64_t sock, int32_t opt, int32_t *out_enabled, int32_t *out_errno);

/* Enumerates local UP interface addresses matching `af` (`ASPF_WS2_AF_INET` or
 * `ASPF_WS2_AF_INET6`) via `getifaddrs`, formatted as:
 *   [u32 count] followed by `count` records of [u32 sa_len][darwin sockaddr].
 * Non-loopback addresses precede loopback; duplicates are removed.
 * Returns 0 on success, -2 if `out_buf` is NULL/too small (*out_len = required),
 * or -1 on failure (*out_errno set). */
int32_t aspf_ws2_get_local_addresses(
    int32_t af, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len, int32_t *out_errno
);

/* Probes the local routing interface for `dst_addr` (Darwin sockaddr) using a
 * temporary UDP socket (`connect` + `getsockname`; zero packets transmitted).
 * Clears the returned port to 0. Returns 0 on success or -1 on error (*out_errno set). */
int32_t aspf_ws2_route_query(
    const uint8_t *dst_addr, uint32_t dst_len,
    uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno
);
uint64_t aspf_ws2_dup(uint64_t sock, int32_t *out_errno);
uint32_t aspf_ws2_current_pid(void);

/* Polls up to 4096 sockets (plus each socket's close wakeup pipe).
 * Returns ready count >= 0, or -1 on error (*out_errno set). */
int32_t aspf_ws2_poll(
    const uint64_t *socks, const uint32_t *events, uint32_t *out_revents,
    uint32_t count, int32_t timeout_ms, int32_t *out_errno
);

/* Clears/reads cached connecting flag (returns 1 if socket was connecting and sets *out_err_wsa). */
int32_t aspf_ws2_socket_flags(uint64_t sock, int32_t *out_listening, int32_t *out_connecting);
void aspf_ws2_clear_connecting(uint64_t sock);

/* Strictly RW (non-executable) anonymous pages for guest-visible scratch/addrinfo memory. */
uint64_t aspf_ws2_vm_alloc_rw(uint64_t min_len, uint64_t *out_len);
void aspf_ws2_vm_free_rw(uint64_t addr, uint64_t len);

/* Address formatting/parsing and host/netdb lookups. */
int32_t aspf_ws2_inet_pton(int32_t af, const uint8_t *src, uint32_t src_len, uint8_t *dst);
int32_t aspf_ws2_inet_ntop(
    int32_t af, const uint8_t *src, uint8_t *dst, uint32_t dst_cap, uint32_t *out_len
);
int32_t aspf_ws2_gethostname(uint8_t *dst, uint32_t dst_cap, uint32_t *out_len, int32_t *out_errno);

/* Returns 0 on success, -2 if out_buf is too small (*out_len = required),
 * or a positive WSA* error code on failure. */
int32_t aspf_ws2_getaddrinfo(
    const uint8_t *node, uint32_t node_len, int32_t has_node,
    const uint8_t *serv, uint32_t serv_len, int32_t has_serv,
    uint32_t flags, int32_t af, int32_t socktype, int32_t proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
);

/* Returns 0 on success or a positive WSA* error code on failure. */
int32_t aspf_ws2_getnameinfo(
    const uint8_t *addr, uint32_t addr_len,
    uint8_t *host_buf, uint32_t host_cap, uint32_t *out_host_len, int32_t want_host,
    uint8_t *serv_buf, uint32_t serv_cap, uint32_t *out_serv_len, int32_t want_serv,
    uint32_t flags
);

/* Serializes protoent/servent into caller buffer; returns 0 on success, -1 on not found/error. */
int32_t aspf_ws2_getprotobyname(
    const uint8_t *name, uint32_t name_len, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
);
int32_t aspf_ws2_getprotobynumber(
    int32_t number, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
);
int32_t aspf_ws2_getservbyname(
    const uint8_t *name, uint32_t name_len,
    const uint8_t *proto, uint32_t proto_len, int32_t has_proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
);
int32_t aspf_ws2_getservbyport(
    int32_t port_be,
    const uint8_t *proto, uint32_t proto_len, int32_t has_proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
);

/* Sleeps for ms milliseconds (used only for polling in multi-event wait). */
void aspf_ws2_sleep_ms(uint32_t ms);

/* Winsock2 WSAEventSelect event bits shared with the Apple kqueue reactor. */
enum {
    ASPF_WS2_FD_READ    = 0x0001u,
    ASPF_WS2_FD_WRITE   = 0x0002u,
    ASPF_WS2_FD_OOB     = 0x0004u,
    ASPF_WS2_FD_ACCEPT  = 0x0008u,
    ASPF_WS2_FD_CONNECT = 0x0010u,
    ASPF_WS2_FD_CLOSE   = 0x0020u
};

/* TransmitFile post-transfer socket disposition flags. */
enum {
    ASPF_WS2_TF_DISCONNECT   = 0x0001u,
    ASPF_WS2_TF_REUSE_SOCKET = 0x0002u
};

/* Returns 1 iff sock has been successfully bound or accepted, 0 otherwise. */
int32_t aspf_ws2_is_bound(uint64_t sock);

/* Moves accepted_sock's native fd onto s_accept via dup2, marks s_accept bound
 * and connected, inherits listener non-blocking mode, and consumes accepted_sock. */
int32_t aspf_ws2_adopt_accepted(
    uint64_t s_listen, uint64_t s_accept, uint64_t accepted_sock, int32_t *out_errno
);

/* Applies TF_DISCONNECT / TF_REUSE_SOCKET to sock while keeping its handle. */
int32_t aspf_ws2_apply_transmit_flags(uint64_t sock, uint32_t flags, int32_t *out_errno);

/* Pure-C async AcceptEx worker (polls listen socket, adopts accepted fd into
 * s_accept, stages local sockaddr in ctrl and peer sockaddr in name, and
 * optionally receives up to recv_cap initial payload bytes into data). */
uint64_t aspf_ws2_async_accept_start(
    uint64_t s_listen, uint64_t s_accept, uint32_t recv_cap,
    uint64_t signal_slot_va, int32_t *out_errno
);

/* Pure-C async ConnectEx / TransmitFile worker (optionally waits for pending
 * connect completion via POLLOUT + SO_ERROR, sends data[0..data_len], records
 * sent_so_far + sent in out_data_len, and applies optional tf_flags). */
uint64_t aspf_ws2_async_connect_send_start(
    uint64_t sock, int32_t already_connected,
    const uint8_t *data, uint32_t data_len, uint32_t sent_so_far,
    uint32_t tf_flags, uint64_t signal_slot_va, int32_t *out_errno
);

/* Apple kqueue background reactor for WSAEventSelect (EVFILT_USER wake). */
uint64_t aspf_ws2_reactor_create(int32_t *out_errno);
int32_t aspf_ws2_reactor_set(
    uint64_t reactor, uint64_t sock, uint32_t fd_mask,
    uint64_t signal_slot_va, int32_t *out_errno
);
int32_t aspf_ws2_reactor_remove(uint64_t reactor, uint64_t sock);
void aspf_ws2_reactor_refresh(uint64_t reactor, uint64_t sock);
void aspf_ws2_reactor_destroy(uint64_t reactor);
uint32_t aspf_ws2_reactor_active_count(void);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WS2_POSIX_H */
