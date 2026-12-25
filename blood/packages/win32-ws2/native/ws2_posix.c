#ifdef __APPLE__
#define __APPLE_USE_RFC_3542 1
#define _DARWIN_C_SOURCE 1
#endif

#include "ws2_internal.h"

#include <errno.h>
#include <stddef.h>
#include <stdint.h>

#ifndef ENOTSUP
#define ENOTSUP 45
#endif

static void ws2_set_err(int32_t *out_errno, int32_t err) {
    if (out_errno != NULL) {
        *out_errno = err;
    }
}

void aspf_ws2_int_set_err(int32_t *out_errno, int32_t err) {
    ws2_set_err(out_errno, err);
}

uint32_t aspf_ws2_errno_to_wsa(int32_t err) {
    switch (err) {
        case 0: return 0u;
#ifdef EINTR
        case EINTR: return 10004u;
#endif
#ifdef EBADF
        case EBADF: return 10009u;
#endif
#ifdef EACCES
        case EACCES: return 10013u;
#endif
#ifdef EFAULT
        case EFAULT: return 10014u;
#endif
#ifdef EINVAL
        case EINVAL: return 10022u;
#endif
#ifdef EMFILE
        case EMFILE: return 10024u;
#endif
#ifdef ENFILE
        case ENFILE: return 10024u;
#endif
#ifdef EAGAIN
        case EAGAIN: return 10035u;
#endif
#if defined(EWOULDBLOCK) && (!defined(EAGAIN) || EWOULDBLOCK != EAGAIN)
        case EWOULDBLOCK: return 10035u;
#endif
#ifdef EINPROGRESS
        case EINPROGRESS: return 10036u;
#endif
#ifdef EALREADY
        case EALREADY: return 10037u;
#endif
#ifdef ENOTSOCK
        case ENOTSOCK: return 10038u;
#endif
#ifdef EDESTADDRREQ
        case EDESTADDRREQ: return 10039u;
#endif
#ifdef EMSGSIZE
        case EMSGSIZE: return 10040u;
#endif
#ifdef EPROTOTYPE
        case EPROTOTYPE: return 10041u;
#endif
#ifdef ENOPROTOOPT
        case ENOPROTOOPT: return 10042u;
#endif
#ifdef EPROTONOSUPPORT
        case EPROTONOSUPPORT: return 10043u;
#endif
#ifdef ESOCKTNOSUPPORT
        case ESOCKTNOSUPPORT: return 10044u;
#endif
#ifdef EOPNOTSUPP
        case EOPNOTSUPP: return 10045u;
#endif
#if !defined(EOPNOTSUPP) || ENOTSUP != EOPNOTSUPP
        case ENOTSUP: return 10045u;
#endif
#ifdef EPFNOSUPPORT
        case EPFNOSUPPORT: return 10046u;
#endif
#ifdef EAFNOSUPPORT
        case EAFNOSUPPORT: return 10047u;
#endif
#ifdef EADDRINUSE
        case EADDRINUSE: return 10048u;
#endif
#ifdef EADDRNOTAVAIL
        case EADDRNOTAVAIL: return 10049u;
#endif
#ifdef ENETDOWN
        case ENETDOWN: return 10050u;
#endif
#ifdef ENETUNREACH
        case ENETUNREACH: return 10051u;
#endif
#ifdef ECONNABORTED
        case ECONNABORTED: return 10053u;
#endif
#ifdef ECONNRESET
        case ECONNRESET: return 10054u;
#endif
#ifdef EPIPE
        case EPIPE: return 10054u;
#endif
#ifdef ENOBUFS
        case ENOBUFS: return 10055u;
#endif
#ifdef ENOMEM
        case ENOMEM: return 8u;
#endif
#ifdef EISCONN
        case EISCONN: return 10056u;
#endif
#ifdef ENOTCONN
        case ENOTCONN: return 10057u;
#endif
#ifdef ESHUTDOWN
        case ESHUTDOWN: return 10058u;
#endif
#ifdef ETIMEDOUT
        case ETIMEDOUT: return 10060u;
#endif
#ifdef ECONNREFUSED
        case ECONNREFUSED: return 10061u;
#endif
#ifdef EHOSTDOWN
        case EHOSTDOWN: return 10064u;
#endif
#ifdef EHOSTUNREACH
        case EHOSTUNREACH: return 10065u;
#endif
#ifdef ECANCELED
        case ECANCELED: return 995u;
#endif
        default: return 10022u;
    }
}

int32_t aspf_ws2_errno_is_wouldblock(int32_t err) {
#ifdef EAGAIN
    if (err == EAGAIN) {
        return 1;
    }
#endif
#ifdef EWOULDBLOCK
    if (err == EWOULDBLOCK) {
        return 1;
    }
#endif
    return 0;
}

int32_t aspf_ws2_errno_is_canceled(int32_t err) {
#ifdef ECANCELED
    if (err == ECANCELED) {
        return 1;
    }
#endif
    return 0;
}

#ifdef __APPLE__

#include <arpa/inet.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <limits.h>
#include <net/if.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define WS2_FREE_END ASPF_WS2_FREE_END
#define WS2_MAX_SLOTS ASPF_WS2_MAX_SLOTS
#define WS2_MAX_GEN   ASPF_WS2_MAX_GEN
#define WS2_TAG_OP    ASPF_WS2_TAG_OP

/* Bit layout of win32-rt-base/sync.blood's 4-byte `Event` state word:
 * bit 0 = EVENT_SIGNALED_BIT (0x0000_0001), bit 1 = EVENT_AUTO_PULSE_BIT (0x0000_0002),
 * bits 2..15 = EVENT_WAITERS_MASK, bits 16..31 = EVENT_PULSE_GEN_MASK. */
#define WS2_EVENT_BIT_SIGNALED   0x00000001u
#define WS2_EVENT_BIT_AUTO_PULSE 0x00000002u

/* Matches `Event.set()` in win32-rt-base/sync.blood: atomically sets
 * `EVENT_SIGNALED_BIT` and clears any pending `EVENT_AUTO_PULSE_BIT` while
 * preserving `EVENT_WAITERS_MASK` and `EVENT_PULSE_GEN_MASK`. */
static void ws2_event_signal_slot(_Atomic uint32_t *slot) {
    uint32_t cur = atomic_load_explicit(slot, memory_order_acquire);
    for (;;) {
        uint32_t next = (cur & ~WS2_EVENT_BIT_AUTO_PULSE) | WS2_EVENT_BIT_SIGNALED;
        if (atomic_compare_exchange_weak_explicit(
                slot, &cur, next, memory_order_acq_rel, memory_order_acquire)) {
            return;
        }
    }
}

/* Matches `Event.reset()` in win32-rt-base/sync.blood: clears bits 0..1 while
 * preserving `EVENT_WAITERS_MASK` and `EVENT_PULSE_GEN_MASK`. */
static void ws2_event_reset_slot(_Atomic uint32_t *slot) {
    (void)atomic_fetch_and_explicit(
        slot, ~(WS2_EVENT_BIT_SIGNALED | WS2_EVENT_BIT_AUTO_PULSE), memory_order_acq_rel);
}

void aspf_ws2_int_event_signal_slot(_Atomic uint32_t *slot) {
    ws2_event_signal_slot(slot);
}

void aspf_ws2_int_event_reset_slot(_Atomic uint32_t *slot) {
    ws2_event_reset_slot(slot);
}

/*
 * Generational handle tables encode `tag | (gen << 32) | ((idx + 1) << 2)` with
 * `gen in [1, WS2_MAX_GEN]`. Neither 0 nor UINT64_MAX (INVALID_SOCKET) can ever
 * be emitted, socket and async-op namespaces are disjoint via `tag`, and slots
 * reaching WS2_MAX_GEN are retired rather than recycled.
 *
 * Lock ordering: `g_tbl_mu` protects only slot arrays and `refs` counters and
 * is never held while locking `sock->mu`, `op->mu`, blocking, or calling I/O.
 */
static pthread_mutex_t g_tbl_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_netdb_mu = PTHREAD_MUTEX_INITIALIZER;
static ws2_tbl_t g_sock_tbl = { NULL, 0u, WS2_FREE_END, 0ULL };
static ws2_tbl_t g_op_tbl   = { NULL, 0u, WS2_FREE_END, WS2_TAG_OP };

static uint64_t ws2_tbl_insert_locked(ws2_tbl_t *tbl, void *ptr) {
    if (tbl->free_head == WS2_FREE_END) {
        if (tbl->cap >= WS2_MAX_SLOTS) {
            return 0u;
        }
        size_t next_cap = (tbl->cap == 0u) ? 16u : tbl->cap * 2u;
        if (next_cap > WS2_MAX_SLOTS) {
            next_cap = WS2_MAX_SLOTS;
        }
        if (next_cap > SIZE_MAX / sizeof(ws2_slot_t)) {
            return 0u;
        }
        ws2_slot_t *grown = (ws2_slot_t *)realloc(tbl->slots, next_cap * sizeof(ws2_slot_t));
        if (grown == NULL) {
            return 0u;
        }
        for (size_t k = tbl->cap; k < next_cap; ++k) {
            grown[k].ptr = NULL;
            grown[k].gen = 1u;
            grown[k].next_free = (k + 1u < next_cap) ? (uint32_t)(k + 1u) : WS2_FREE_END;
        }
        tbl->slots = grown;
        tbl->free_head = (uint32_t)tbl->cap;
        tbl->cap = next_cap;
    }
    uint32_t slot_idx = tbl->free_head;
    tbl->free_head = tbl->slots[slot_idx].next_free;
    tbl->slots[slot_idx].next_free = WS2_FREE_END;
    tbl->slots[slot_idx].ptr = ptr;
    uint32_t slot_gen = tbl->slots[slot_idx].gen;
    return tbl->tag | ((uint64_t)slot_gen << 32) | ((uint64_t)(slot_idx + 1u) << 2);
}

static ws2_slot_t *ws2_tbl_find_locked(ws2_tbl_t *tbl, uint64_t handle, uint32_t *out_idx) {
    if ((handle & WS2_TAG_OP) != tbl->tag) {
        return NULL;
    }
    uint32_t slot_gen = (uint32_t)((handle >> 32) & 0x7FFFFFFFu);
    uint32_t low = (uint32_t)(handle & 0xFFFFFFFFu);
    if (slot_gen == 0u || slot_gen > WS2_MAX_GEN || low == 0u || (low & 3u) != 0u) {
        return NULL;
    }
    uint32_t slot_idx = (low >> 2) - 1u;
    if ((size_t)slot_idx >= tbl->cap) {
        return NULL;
    }
    ws2_slot_t *slot = &tbl->slots[slot_idx];
    if (slot->gen != slot_gen || slot->ptr == NULL) {
        return NULL;
    }
    *out_idx = slot_idx;
    return slot;
}

static void *ws2_tbl_detach(ws2_tbl_t *tbl, uint64_t handle) {
    pthread_mutex_lock(&g_tbl_mu);
    uint32_t slot_idx = 0u;
    ws2_slot_t *slot = ws2_tbl_find_locked(tbl, handle, &slot_idx);
    void *ptr = NULL;
    if (slot != NULL) {
        ptr = slot->ptr;
        slot->ptr = NULL;
        if (slot->gen < WS2_MAX_GEN) {
            slot->gen += 1u;
            slot->next_free = tbl->free_head;
            tbl->free_head = slot_idx;
        } else {
            slot->gen = WS2_MAX_GEN + 1u; /* permanently retired */
        }
    }
    pthread_mutex_unlock(&g_tbl_mu);
    return ptr;
}

static ws2_sock_t *ws2_sock_acquire(uint64_t handle) {
    pthread_mutex_lock(&g_tbl_mu);
    uint32_t slot_idx = 0u;
    ws2_slot_t *slot = ws2_tbl_find_locked(&g_sock_tbl, handle, &slot_idx);
    ws2_sock_t *sock = NULL;
    if (slot != NULL) {
        ws2_sock_t *cand = (ws2_sock_t *)slot->ptr;
        if (cand->refs < UINT32_MAX) {
            cand->refs += 1u;
            sock = cand;
        }
    }
    pthread_mutex_unlock(&g_tbl_mu);
    return sock;
}

static void ws2_sock_unref(ws2_sock_t *sock) {
    if (sock == NULL) {
        return;
    }
    pthread_mutex_lock(&g_tbl_mu);
    uint32_t rem = --sock->refs;
    pthread_mutex_unlock(&g_tbl_mu);
    if (rem == 0u) {
        if (sock->fd >= 0) {
            (void)close(sock->fd);
        }
        if (sock->wake_r >= 0) {
            (void)close(sock->wake_r);
        }
        if (sock->wake_w >= 0) {
            (void)close(sock->wake_w);
        }
        (void)pthread_mutex_destroy(&sock->mu);
        free(sock);
    }
}

static int ws2_sock_is_closed(ws2_sock_t *sock) {
    pthread_mutex_lock(&sock->mu);
    int closed = (int)sock->closed;
    pthread_mutex_unlock(&sock->mu);
    return closed;
}

static ws2_op_t *ws2_op_acquire(uint64_t handle) {
    pthread_mutex_lock(&g_tbl_mu);
    uint32_t slot_idx = 0u;
    ws2_slot_t *slot = ws2_tbl_find_locked(&g_op_tbl, handle, &slot_idx);
    ws2_op_t *op = NULL;
    if (slot != NULL) {
        ws2_op_t *cand = (ws2_op_t *)slot->ptr;
        if (cand->refs < UINT32_MAX) {
            cand->refs += 1u;
            op = cand;
        }
    }
    pthread_mutex_unlock(&g_tbl_mu);
    return op;
}

static void ws2_op_unref(ws2_op_t *op) {
    if (op == NULL) {
        return;
    }
    pthread_mutex_lock(&g_tbl_mu);
    uint32_t rem = --op->refs;
    pthread_mutex_unlock(&g_tbl_mu);
    if (rem == 0u) {
        ws2_sock_unref(op->sock);
        ws2_sock_unref(op->secondary_sock);
        if (op->wake_r >= 0) {
            (void)close(op->wake_r);
        }
        if (op->wake_w >= 0) {
            (void)close(op->wake_w);
        }
        free(op->data);
        (void)pthread_cond_destroy(&op->cv);
        (void)pthread_mutex_destroy(&op->mu);
        free(op);
    }
}

static int ws2_fd_setup(int fd) {
    int fd_flags = fcntl(fd, F_GETFD, 0);
    if (fd_flags < 0 || fcntl(fd, F_SETFD, fd_flags | FD_CLOEXEC) < 0) {
        return -1;
    }
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0 || fcntl(fd, F_SETFL, fl | O_NONBLOCK) < 0) {
        return -1;
    }
    return 0;
}

static int ws2_make_pipe(int *out_r, int *out_w) {
    int pfd[2] = { -1, -1 };
    if (pipe(pfd) != 0) {
        return -1;
    }
    if (ws2_fd_setup(pfd[0]) != 0 || ws2_fd_setup(pfd[1]) != 0) {
        int saved = errno;
        (void)close(pfd[0]);
        (void)close(pfd[1]);
        errno = saved;
        return -1;
    }
    *out_r = pfd[0];
    *out_w = pfd[1];
    return 0;
}

static void ws2_wake_fd(int wfd) {
    if (wfd < 0) {
        return;
    }
    const uint8_t byte = 1u;
    ssize_t wr = 0;
    do {
        wr = write(wfd, &byte, 1u);
    } while (wr < 0 && errno == EINTR);
}

ws2_sock_t *aspf_ws2_int_sock_acquire(uint64_t handle) { return ws2_sock_acquire(handle); }
ws2_sock_t *aspf_ws2_int_sock_detach(uint64_t handle) { return (ws2_sock_t *)ws2_tbl_detach(&g_sock_tbl, handle); }
void aspf_ws2_int_sock_unref(ws2_sock_t *sock) { ws2_sock_unref(sock); }
int aspf_ws2_int_sock_is_closed(ws2_sock_t *sock) { return ws2_sock_is_closed(sock); }
void aspf_ws2_int_op_unref(ws2_op_t *op) { ws2_op_unref(op); }
int aspf_ws2_int_fd_setup(int fd) { return ws2_fd_setup(fd); }
int aspf_ws2_int_make_pipe(int *out_r, int *out_w) { return ws2_make_pipe(out_r, out_w); }
void aspf_ws2_int_wake_fd(int wfd) { ws2_wake_fd(wfd); }

ws2_op_t *aspf_ws2_int_op_alloc(void) {
    ws2_op_t *op = (ws2_op_t *)calloc(1u, sizeof(*op));
    if (op == NULL) {
        return NULL;
    }
    op->wake_r = -1;
    op->wake_w = -1;
    op->refs = 1u;
    if (pthread_mutex_init(&op->mu, NULL) != 0) {
        free(op);
        return NULL;
    }
    if (pthread_cond_init(&op->cv, NULL) != 0) {
        (void)pthread_mutex_destroy(&op->mu);
        free(op);
        return NULL;
    }
    return op;
}

uint64_t aspf_ws2_int_op_insert(ws2_op_t *op) {
    pthread_mutex_lock(&g_tbl_mu);
    uint64_t h = ws2_tbl_insert_locked(&g_op_tbl, op);
    pthread_mutex_unlock(&g_tbl_mu);
    return h;
}

static int ws2_read_sockaddr(const uint8_t *src, uint32_t src_len, struct sockaddr_storage *out_ss, socklen_t *out_len) {
    if (src == NULL || src_len < 2u || src_len > sizeof(*out_ss)) {
        return EINVAL;
    }
    memset(out_ss, 0, sizeof(*out_ss));
    uint8_t fam = src[1];
    if (fam == AF_INET) {
        if (src_len < sizeof(struct sockaddr_in)) {
            return EINVAL;
        }
        memcpy(out_ss, src, sizeof(struct sockaddr_in));
        out_ss->ss_len = (uint8_t)sizeof(struct sockaddr_in);
        *out_len = (socklen_t)sizeof(struct sockaddr_in);
        return 0;
    }
    if (fam == AF_INET6) {
        if (src_len < sizeof(struct sockaddr_in6)) {
            return EINVAL;
        }
        memcpy(out_ss, src, sizeof(struct sockaddr_in6));
        out_ss->ss_len = (uint8_t)sizeof(struct sockaddr_in6);
        *out_len = (socklen_t)sizeof(struct sockaddr_in6);
        return 0;
    }
    return EAFNOSUPPORT;
}

static int ws2_translate_opt(int32_t level, int32_t opt, int is_set, int *out_lvl, int *out_opt) {
    if (level == ASPF_WS2_LVL_SOCKET) {
        *out_lvl = SOL_SOCKET;
        switch (opt) {
            case ASPF_WS2_SO_DEBUG:      *out_opt = SO_DEBUG; return 1;
            case ASPF_WS2_SO_ACCEPTCONN: if (is_set) { return 0; } *out_opt = SO_ACCEPTCONN; return 1;
            case ASPF_WS2_SO_KEEPALIVE:  *out_opt = SO_KEEPALIVE; return 1;
            case ASPF_WS2_SO_REUSEADDR:  *out_opt = SO_REUSEADDR; return 1;
            case ASPF_WS2_SO_DONTROUTE:  *out_opt = SO_DONTROUTE; return 1;
            case ASPF_WS2_SO_RCVBUF:     *out_opt = SO_RCVBUF; return 1;
            case ASPF_WS2_SO_SNDBUF:     *out_opt = SO_SNDBUF; return 1;
            case ASPF_WS2_SO_BROADCAST:  *out_opt = SO_BROADCAST; return 1;
            case ASPF_WS2_SO_OOBINLINE:  *out_opt = SO_OOBINLINE; return 1;
            case ASPF_WS2_SO_ERROR:      if (is_set) { return 0; } *out_opt = SO_ERROR; return 1;
            case ASPF_WS2_SO_TYPE:       if (is_set) { return 0; } *out_opt = SO_TYPE; return 1;
            default: return 0;
        }
    }
    if (level == ASPF_WS2_LVL_IP) {
        *out_lvl = IPPROTO_IP;
        if (opt == ASPF_WS2_IP_TOS)             { *out_opt = IP_TOS; return 1; }
        if (opt == ASPF_WS2_IP_PKTINFO)         { *out_opt = IP_PKTINFO; return 1; }
        if (opt == ASPF_WS2_IP_TTL)             { *out_opt = IP_TTL; return 1; }
        if (opt == ASPF_WS2_IP_MULTICAST_IF)    { *out_opt = IP_MULTICAST_IF; return 1; }
        if (opt == ASPF_WS2_IP_ADD_MEMBERSHIP)  { if (!is_set) { return 0; } *out_opt = IP_ADD_MEMBERSHIP; return 1; }
        if (opt == ASPF_WS2_IP_DROP_MEMBERSHIP) { if (!is_set) { return 0; } *out_opt = IP_DROP_MEMBERSHIP; return 1; }
#ifdef IP_DONTFRAG
        if (opt == ASPF_WS2_IP_DONTFRAGMENT)    { *out_opt = IP_DONTFRAG; return 1; }
#endif
        return 0;
    }
    if (level == ASPF_WS2_LVL_IPV6) {
        *out_lvl = IPPROTO_IPV6;
        if (opt == ASPF_WS2_IPV6_UNICAST_HOPS)    { *out_opt = IPV6_UNICAST_HOPS; return 1; }
        if (opt == ASPF_WS2_IPV6_MULTICAST_IF)    { *out_opt = IPV6_MULTICAST_IF; return 1; }
        if (opt == ASPF_WS2_IPV6_MULTICAST_HOPS)  { *out_opt = IPV6_MULTICAST_HOPS; return 1; }
        if (opt == ASPF_WS2_IPV6_MULTICAST_LOOP)  { *out_opt = IPV6_MULTICAST_LOOP; return 1; }
        if (opt == ASPF_WS2_IPV6_ADD_MEMBERSHIP)  { if (!is_set) { return 0; } *out_opt = IPV6_JOIN_GROUP; return 1; }
        if (opt == ASPF_WS2_IPV6_DROP_MEMBERSHIP) { if (!is_set) { return 0; } *out_opt = IPV6_LEAVE_GROUP; return 1; }
        if (opt == ASPF_WS2_IPV6_V6ONLY)          { *out_opt = IPV6_V6ONLY; return 1; }
        if (opt == ASPF_WS2_IPV6_PKTINFO)         { *out_opt = IPV6_RECVPKTINFO; return 1; }
        return 0;
    }
    if (level == ASPF_WS2_LVL_TCP) {
        *out_lvl = IPPROTO_TCP;
        if (opt == ASPF_WS2_TCP_NODELAY)   { *out_opt = TCP_NODELAY; return 1; }
        if (opt == ASPF_WS2_TCP_KEEPALIVE) { *out_opt = TCP_KEEPALIVE; return 1; }
#ifdef TCP_KEEPCNT
        if (opt == ASPF_WS2_TCP_KEEPCNT)   { *out_opt = TCP_KEEPCNT; return 1; }
#endif
        if (opt == ASPF_WS2_TCP_KEEPINTVL) { *out_opt = TCP_KEEPINTVL; return 1; }
    }
    return 0;
}

static int ws2_in_flags(uint32_t flags) {
    int out = 0;
    if ((flags & ASPF_WS2_FLAG_OOB) != 0u)       { out |= MSG_OOB; }
    if ((flags & ASPF_WS2_FLAG_PEEK) != 0u)      { out |= MSG_PEEK; }
    if ((flags & ASPF_WS2_FLAG_DONTROUTE) != 0u) { out |= MSG_DONTROUTE; }
    return out;
}

static int ws2_build_cmsg(const uint8_t *ctrl, uint32_t ctrl_len, uint8_t **out_buf, socklen_t *out_len) {
    *out_buf = NULL;
    *out_len = 0;
    if (ctrl_len == 0u) {
        return 0;
    }
    if (ctrl == NULL) {
        return EFAULT;
    }
    size_t needed = 0u;
    uint32_t pos = 0u;
    while (pos < ctrl_len) {
        if (ctrl_len - pos < 8u) {
            return EINVAL;
        }
        uint32_t kind = 0u;
        uint32_t rlen = 0u;
        memcpy(&kind, ctrl + pos, 4u);
        memcpy(&rlen, ctrl + pos + 4u, 4u);
        if (ctrl_len - pos - 8u < rlen) {
            return EINVAL;
        }
        size_t add = 0u;
        if (kind == ASPF_WS2_CMSG_IP_PKTINFO && rlen == 8u) {
            add = (size_t)CMSG_SPACE(sizeof(struct in_pktinfo));
        } else if (kind == ASPF_WS2_CMSG_IPV6_PKTINFO && rlen == 20u) {
            add = (size_t)CMSG_SPACE(sizeof(struct in6_pktinfo));
        } else {
            return EINVAL;
        }
        if (needed > ASPF_WS2_MAX_CTRL_CAP - add) {
            return EINVAL;
        }
        needed += add;
        pos += 8u + rlen;
    }
    uint8_t *cbuf = (uint8_t *)calloc(1u, needed);
    if (cbuf == NULL) {
        return ENOMEM;
    }
    struct msghdr mh;
    memset(&mh, 0, sizeof(mh));
    mh.msg_control = cbuf;
    mh.msg_controllen = (socklen_t)needed;
    struct cmsghdr *cm = CMSG_FIRSTHDR(&mh);
    pos = 0u;
    while (pos < ctrl_len && cm != NULL) {
        uint32_t kind = 0u;
        uint32_t rlen = 0u;
        memcpy(&kind, ctrl + pos, 4u);
        memcpy(&rlen, ctrl + pos + 4u, 4u);
        const uint8_t *pay = ctrl + pos + 8u;
        if (kind == ASPF_WS2_CMSG_IP_PKTINFO) {
            struct in_pktinfo pi;
            memset(&pi, 0, sizeof(pi));
            memcpy(&pi.ipi_spec_dst, pay, 4u);
            memcpy(&pi.ipi_addr, pay, 4u);
            memcpy(&pi.ipi_ifindex, pay + 4u, 4u);
            cm->cmsg_level = IPPROTO_IP;
            cm->cmsg_type = IP_PKTINFO;
            cm->cmsg_len = CMSG_LEN(sizeof(pi));
            memcpy(CMSG_DATA(cm), &pi, sizeof(pi));
        } else {
            struct in6_pktinfo pi6;
            memset(&pi6, 0, sizeof(pi6));
            memcpy(&pi6.ipi6_addr, pay, 16u);
            memcpy(&pi6.ipi6_ifindex, pay + 16u, 4u);
            cm->cmsg_level = IPPROTO_IPV6;
            cm->cmsg_type = IPV6_PKTINFO;
            cm->cmsg_len = CMSG_LEN(sizeof(pi6));
            memcpy(CMSG_DATA(cm), &pi6, sizeof(pi6));
        }
        pos += 8u + rlen;
        cm = CMSG_NXTHDR(&mh, cm);
    }
    *out_buf = cbuf;
    *out_len = (socklen_t)needed;
    return 0;
}

static void ws2_emit_cmsg(
    const struct msghdr *mh, const uint8_t *raw_ctrl,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len, uint32_t *out_flags
) {
    uint32_t written = 0u;
    const uint8_t *raw_end = raw_ctrl + (size_t)mh->msg_controllen;
    for (struct cmsghdr *cm = CMSG_FIRSTHDR(mh); cm != NULL; cm = CMSG_NXTHDR(mh, cm)) {
        const uint8_t *base = (const uint8_t *)cm;
        if (base < raw_ctrl || base > raw_end
            || (size_t)cm->cmsg_len < sizeof(struct cmsghdr)
            || (size_t)(raw_end - base) < (size_t)cm->cmsg_len) {
            *out_flags |= ASPF_WS2_FLAG_CTRUNC;
            break;
        }
        uint32_t kind = 0u;
        uint32_t rlen = 0u;
        uint8_t rec[20];
        if (cm->cmsg_level == IPPROTO_IP && cm->cmsg_type == IP_PKTINFO
            && (size_t)cm->cmsg_len >= (size_t)CMSG_LEN(sizeof(struct in_pktinfo))) {
            struct in_pktinfo pi;
            memcpy(&pi, CMSG_DATA(cm), sizeof(pi));
            kind = ASPF_WS2_CMSG_IP_PKTINFO;
            rlen = 8u;
            memcpy(rec, &pi.ipi_addr, 4u);
            uint32_t ifidx = (uint32_t)pi.ipi_ifindex;
            memcpy(rec + 4u, &ifidx, 4u);
        } else if (cm->cmsg_level == IPPROTO_IPV6 && cm->cmsg_type == IPV6_PKTINFO
            && (size_t)cm->cmsg_len >= (size_t)CMSG_LEN(sizeof(struct in6_pktinfo))) {
            struct in6_pktinfo pi6;
            memcpy(&pi6, CMSG_DATA(cm), sizeof(pi6));
            kind = ASPF_WS2_CMSG_IPV6_PKTINFO;
            rlen = 20u;
            memcpy(rec, &pi6.ipi6_addr, 16u);
            uint32_t ifidx = (uint32_t)pi6.ipi6_ifindex;
            memcpy(rec + 16u, &ifidx, 4u);
        } else {
            continue;
        }
        if (ctrl_cap < written || ctrl_cap - written < 8u + rlen) {
            *out_flags |= ASPF_WS2_FLAG_CTRUNC;
            break;
        }
        if (out_ctrl != NULL) {
            memcpy(out_ctrl + written, &kind, 4u);
            memcpy(out_ctrl + written + 4u, &rlen, 4u);
            memcpy(out_ctrl + written + 8u, rec, rlen);
        }
        written += 8u + rlen;
    }
    *out_ctrl_len = written;
}

static int32_t ws2_recv_once(
    ws2_sock_t *sock,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t req_flags, int32_t want_ctrl, uint32_t *out_flags, int32_t *out_errno
) {
    if (data_cap > 0u && out_data == NULL) {
        *out_errno = EFAULT;
        return -1;
    }
    uint8_t dummy = 0u;
    struct iovec iov;
    iov.iov_base = (data_cap > 0u) ? (void *)out_data : (void *)&dummy;
    iov.iov_len = (size_t)data_cap;

    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    uint8_t raw_ctrl[ASPF_WS2_MAX_CTRL_CAP];
    if (want_ctrl != 0) {
        memset(raw_ctrl, 0, sizeof(raw_ctrl));
    }

    struct msghdr mh;
    memset(&mh, 0, sizeof(mh));
    if (name_cap > 0u) {
        mh.msg_name = &ss;
        mh.msg_namelen = (socklen_t)sizeof(ss);
    }
    mh.msg_iov = &iov;
    mh.msg_iovlen = 1;
    if (want_ctrl != 0) {
        mh.msg_control = raw_ctrl;
        mh.msg_controllen = (socklen_t)sizeof(raw_ctrl);
    }

    ssize_t got = recvmsg(sock->fd, &mh, ws2_in_flags(req_flags));
    if (got < 0) {
        *out_errno = (int32_t)errno;
        return -1;
    }

    *out_data_len = (uint32_t)got;
    uint32_t ncopy = 0u;
    if (name_cap > 0u && mh.msg_namelen > 0) {
        uint32_t actual = (uint32_t)mh.msg_namelen;
        if (actual > sizeof(ss)) {
            actual = (uint32_t)sizeof(ss);
        }
        ncopy = (actual < name_cap) ? actual : name_cap;
        if (ncopy > 0u && out_name != NULL) {
            memcpy(out_name, &ss, ncopy);
        }
    }
    *out_name_len = ncopy;

    uint32_t fl = 0u;
    if ((mh.msg_flags & MSG_CTRUNC) != 0)    { fl |= ASPF_WS2_FLAG_CTRUNC; }
    if ((mh.msg_flags & MSG_TRUNC) != 0)     { fl |= ASPF_WS2_FLAG_TRUNC; }
    if ((mh.msg_flags & MSG_OOB) != 0)       { fl |= ASPF_WS2_FLAG_OOB; }
    if ((mh.msg_flags & MSG_PEEK) != 0)      { fl |= ASPF_WS2_FLAG_PEEK; }
    if ((mh.msg_flags & MSG_DONTROUTE) != 0) { fl |= ASPF_WS2_FLAG_DONTROUTE; }
    *out_ctrl_len = 0u;
    if (want_ctrl != 0 && mh.msg_controllen > 0) {
        ws2_emit_cmsg(&mh, raw_ctrl, out_ctrl, ctrl_cap, out_ctrl_len, &fl);
    }
    *out_flags = fl;
    *out_errno = 0;
    return 0;
}

static uint64_t ws2_sock_register_fd(
    int fd, int host_af, int host_type, int host_proto, uint8_t nonblocking, int32_t *out_errno
) {
    int one = 1;
    if (ws2_fd_setup(fd) != 0 || setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one)) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        (void)close(fd);
        return 0u;
    }
    ws2_sock_t *sock = (ws2_sock_t *)calloc(1u, sizeof(*sock));
    if (sock == NULL) {
        (void)close(fd);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    sock->fd = fd;
    sock->wake_r = -1;
    sock->wake_w = -1;
    sock->af = host_af;
    sock->socktype = host_type;
    sock->proto = host_proto;
    sock->nonblocking = nonblocking;
    sock->udp_connreset = 1u;
    sock->udp_netreset = 1u;
    sock->refs = 1u;
    if (pthread_mutex_init(&sock->mu, NULL) != 0) {
        (void)close(fd);
        free(sock);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    if (ws2_make_pipe(&sock->wake_r, &sock->wake_w) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        ws2_sock_unref(sock);
        return 0u;
    }
    pthread_mutex_lock(&g_tbl_mu);
    uint64_t handle = ws2_tbl_insert_locked(&g_sock_tbl, sock);
    pthread_mutex_unlock(&g_tbl_mu);
    if (handle == 0u) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    return handle;
}

static uint64_t ws2_now_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0u;
    }
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)(ts.tv_nsec / 1000000L);
}

/* Returns 1 if sock->fd became ready, 0 on timeout (ETIMEDOUT), -1 on close/error. */
static int ws2_poll_wait(ws2_sock_t *sock, short events, int32_t timeout_ms, int32_t *out_errno) {
    uint64_t deadline = (timeout_ms > 0) ? (ws2_now_ms() + (uint64_t)timeout_ms) : 0u;
    for (;;) {
        if (ws2_sock_is_closed(sock)) {
            *out_errno = ECANCELED;
            return -1;
        }
        int rem = -1;
        if (timeout_ms == 0) {
            rem = 0;
        } else if (timeout_ms > 0) {
            uint64_t now = ws2_now_ms();
            if (now >= deadline) {
                *out_errno = ETIMEDOUT;
                return 0;
            }
            uint64_t diff = deadline - now;
            rem = (diff > (uint64_t)INT_MAX) ? INT_MAX : (int)diff;
        }
        struct pollfd pfds[2];
        pfds[0].fd = sock->fd;     pfds[0].events = events; pfds[0].revents = 0;
        pfds[1].fd = sock->wake_r; pfds[1].events = POLLIN; pfds[1].revents = 0;
        int pr = poll(pfds, 2u, rem);
        if (pr < 0) {
            if (errno == EINTR) {
                continue;
            }
            *out_errno = (int32_t)errno;
            return -1;
        }
        if (pr == 0) {
            *out_errno = ETIMEDOUT;
            return 0;
        }
        if (pfds[1].revents != 0) {
            *out_errno = ECANCELED;
            return -1;
        }
        return 1;
    }
}

uint64_t aspf_ws2_socket(int32_t af, int32_t type, int32_t proto, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    int host_af = 0;
    if (af == ASPF_WS2_AF_INET) {
        host_af = AF_INET;
    } else if (af == ASPF_WS2_AF_INET6) {
        host_af = AF_INET6;
    } else {
        ws2_set_err(out_errno, EAFNOSUPPORT);
        return 0u;
    }
    int host_type = 0;
    if (type == ASPF_WS2_SOCK_STREAM) {
        host_type = SOCK_STREAM;
    } else if (type == ASPF_WS2_SOCK_DGRAM) {
        host_type = SOCK_DGRAM;
    } else {
        ws2_set_err(out_errno, ESOCKTNOSUPPORT);
        return 0u;
    }
    int host_proto = 0;
    if (proto == ASPF_WS2_PROTO_DEFAULT) {
        host_proto = 0;
    } else if (proto == ASPF_WS2_PROTO_TCP) {
        host_proto = IPPROTO_TCP;
    } else if (proto == ASPF_WS2_PROTO_UDP) {
        host_proto = IPPROTO_UDP;
    } else {
        ws2_set_err(out_errno, EPROTONOSUPPORT);
        return 0u;
    }

    int fd = socket(host_af, host_type, host_proto);
    if (fd < 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        return 0u;
    }
    return ws2_sock_register_fd(fd, host_af, host_type, host_proto, 0u, out_errno);
}

int32_t aspf_ws2_close(uint64_t sock_handle, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = (ws2_sock_t *)ws2_tbl_detach(&g_sock_tbl, sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    pthread_mutex_lock(&sock->mu);
    sock->closed = 1u;
    int wfd = sock->wake_w;
    pthread_mutex_unlock(&sock->mu);
    ws2_wake_fd(wfd);
    ws2_sock_unref(sock);
    return 0;
}

int32_t aspf_ws2_bind(uint64_t sock_handle, const uint8_t *addr, uint32_t addr_len, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    struct sockaddr_storage ss;
    socklen_t sl = 0;
    int rc_err = ws2_read_sockaddr(addr, addr_len, &ss, &sl);
    int32_t ret = -1;
    if (rc_err != 0) {
        ws2_set_err(out_errno, rc_err);
    } else if (bind(sock->fd, (const struct sockaddr *)&ss, sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        pthread_mutex_lock(&sock->mu);
        sock->bound = 1u;
        pthread_mutex_unlock(&sock->mu);
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_getsockname(uint64_t sock_handle, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    if (inout_len == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    socklen_t sl = (socklen_t)sizeof(ss);
    int32_t ret = -1;
    if (getsockname(sock->fd, (struct sockaddr *)&ss, &sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        uint32_t cap = *inout_len;
        uint32_t actual = (uint32_t)sl;
        uint32_t copy_n = (actual < cap) ? actual : cap;
        if (copy_n > 0u && out_addr != NULL) {
            memcpy(out_addr, &ss, copy_n);
        }
        *inout_len = actual;
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_getsockopt(
    uint64_t sock_handle, int32_t level, int32_t opt,
    uint8_t *out_val, uint32_t *inout_len, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (inout_len == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    uint32_t cap = *inout_len;
    int is_special = (level == ASPF_WS2_LVL_SOCKET
            && (opt == ASPF_WS2_SO_LINGER || opt == ASPF_WS2_SO_DONTLINGER
                || opt == ASPF_WS2_SO_SNDTIMEO || opt == ASPF_WS2_SO_RCVTIMEO))
        || (level == ASPF_WS2_LVL_IP
            && (opt == ASPF_WS2_IP_MULTICAST_TTL || opt == ASPF_WS2_IP_MULTICAST_LOOP))
        || (level == ASPF_WS2_LVL_TCP && opt == ASPF_WS2_TCP_IDEAL_SEND_BACKLOG);
    int hlvl = 0;
    int hopt = 0;
    if (!is_special && !ws2_translate_opt(level, opt, 0, &hlvl, &hopt)) {
        ws2_set_err(out_errno, ENOPROTOOPT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int32_t ret = -1;
    if (is_special) {
        if (cap < 4u || out_val == NULL) {
            ws2_set_err(out_errno, EFAULT);
        } else if (level == ASPF_WS2_LVL_SOCKET && opt == ASPF_WS2_SO_LINGER) {
            struct linger lg;
            memset(&lg, 0, sizeof(lg));
            socklen_t sl = (socklen_t)sizeof(lg);
            if (getsockopt(sock->fd, SOL_SOCKET, SO_LINGER, &lg, &sl) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
                uint16_t onoff = (lg.l_onoff != 0) ? 1u : 0u;
                uint16_t secs = (lg.l_linger > 0 && lg.l_linger <= 65535) ? (uint16_t)lg.l_linger : 0u;
                memcpy(out_val, &onoff, 2u);
                memcpy(out_val + 2u, &secs, 2u);
                *inout_len = 4u;
                ret = 0;
            }
        } else if (level == ASPF_WS2_LVL_SOCKET && opt == ASPF_WS2_SO_DONTLINGER) {
            struct linger lg;
            memset(&lg, 0, sizeof(lg));
            socklen_t sl = (socklen_t)sizeof(lg);
            if (getsockopt(sock->fd, SOL_SOCKET, SO_LINGER, &lg, &sl) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
                uint32_t v = (lg.l_onoff == 0) ? 1u : 0u;
                memcpy(out_val, &v, 4u);
                *inout_len = 4u;
                ret = 0;
            }
        } else if (level == ASPF_WS2_LVL_SOCKET
            && (opt == ASPF_WS2_SO_SNDTIMEO || opt == ASPF_WS2_SO_RCVTIMEO)) {
            pthread_mutex_lock(&sock->mu);
            uint32_t ms = (uint32_t)((opt == ASPF_WS2_SO_SNDTIMEO) ? sock->snd_timeout_ms : sock->rcv_timeout_ms);
            pthread_mutex_unlock(&sock->mu);
            memcpy(out_val, &ms, 4u);
            *inout_len = 4u;
            ret = 0;
        } else if (level == ASPF_WS2_LVL_TCP && opt == ASPF_WS2_TCP_IDEAL_SEND_BACKLOG) {
            struct sockaddr_storage peer;
            memset(&peer, 0, sizeof(peer));
            socklen_t plen = (socklen_t)sizeof(peer);
            if (getpeername(sock->fd, (struct sockaddr *)&peer, &plen) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
#ifdef TCP_CONNECTION_INFO
                struct tcp_connection_info tci;
                memset(&tci, 0, sizeof(tci));
                socklen_t tlen = (socklen_t)sizeof(tci);
                if (getsockopt(sock->fd, IPPROTO_TCP, TCP_CONNECTION_INFO, &tci, &tlen) != 0) {
                    ws2_set_err(out_errno, (int32_t)errno);
                } else if ((size_t)tlen < offsetof(struct tcp_connection_info, tcpi_snd_wnd) + sizeof(uint32_t)) {
                    ws2_set_err(out_errno, ENOTSUP);
                } else {
                    uint32_t win = (tci.tcpi_snd_cwnd < tci.tcpi_snd_wnd) ? tci.tcpi_snd_cwnd : tci.tcpi_snd_wnd;
                    if (win > 16777216u) { win = 16777216u; }
                    memcpy(out_val, &win, 4u);
                    *inout_len = 4u;
                    ret = 0;
                }
#else
                ws2_set_err(out_errno, ENOTSUP);
#endif
            }
        } else {
            unsigned char uc = 0u;
            socklen_t sl = (socklen_t)sizeof(uc);
            int mopt = (opt == ASPF_WS2_IP_MULTICAST_TTL) ? IP_MULTICAST_TTL : IP_MULTICAST_LOOP;
            if (getsockopt(sock->fd, IPPROTO_IP, mopt, &uc, &sl) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
                uint32_t v = (uint32_t)uc;
                memcpy(out_val, &v, 4u);
                *inout_len = 4u;
                ret = 0;
            }
        }
        ws2_sock_unref(sock);
        return ret;
    }
    int64_t aligned_buf[8];
    memset(aligned_buf, 0, sizeof(aligned_buf));
    socklen_t sl = (cap > sizeof(aligned_buf)) ? (socklen_t)sizeof(aligned_buf) : (socklen_t)cap;
    if (getsockopt(sock->fd, hlvl, hopt, aligned_buf, &sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        if (opt == ASPF_WS2_SO_ERROR && sl == (socklen_t)sizeof(int)) {
            int so_err = 0;
            memcpy(&so_err, aligned_buf, sizeof(so_err));
            uint32_t wsa_err = aspf_ws2_errno_to_wsa((int32_t)so_err);
            memcpy(aligned_buf, &wsa_err, sizeof(wsa_err));
            pthread_mutex_lock(&sock->mu);
            if (sock->connecting != 0u && so_err == 0) {
                sock->connected = 1u;
            }
            sock->connecting = 0u;
            pthread_mutex_unlock(&sock->mu);
        }
        uint32_t copy_n = ((uint32_t)sl < cap) ? (uint32_t)sl : cap;
        if (copy_n > 0u && out_val != NULL) {
            memcpy(out_val, aligned_buf, copy_n);
        }
        *inout_len = (uint32_t)sl;
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_setsockopt(
    uint64_t sock_handle, int32_t level, int32_t opt,
    const uint8_t *val, uint32_t val_len, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    int is_special = (level == ASPF_WS2_LVL_SOCKET
            && (opt == ASPF_WS2_SO_LINGER || opt == ASPF_WS2_SO_DONTLINGER
                || opt == ASPF_WS2_SO_SNDTIMEO || opt == ASPF_WS2_SO_RCVTIMEO))
        || (level == ASPF_WS2_LVL_IP
            && (opt == ASPF_WS2_IP_MULTICAST_TTL || opt == ASPF_WS2_IP_MULTICAST_LOOP));
    int hlvl = 0;
    int hopt = 0;
    if (!is_special && !ws2_translate_opt(level, opt, 1, &hlvl, &hopt)) {
        ws2_set_err(out_errno, ENOPROTOOPT);
        return -1;
    }
    if (val_len > 0u && val == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    if (is_special) {
        int32_t sret = -1;
        if (val_len < 4u) {
            ws2_set_err(out_errno, EFAULT);
        } else if (level == ASPF_WS2_LVL_SOCKET && opt == ASPF_WS2_SO_LINGER) {
            uint16_t onoff = 0u, secs = 0u;
            memcpy(&onoff, val, 2u);
            memcpy(&secs, val + 2u, 2u);
            struct linger lg;
            lg.l_onoff = (onoff != 0u) ? 1 : 0;
            lg.l_linger = (int)secs;
            if (setsockopt(sock->fd, SOL_SOCKET, SO_LINGER, &lg, sizeof(lg)) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
                sret = 0;
            }
        } else if (level == ASPF_WS2_LVL_SOCKET && opt == ASPF_WS2_SO_DONTLINGER) {
            uint32_t v = 0u;
            memcpy(&v, val, 4u);
            struct linger lg;
            lg.l_onoff = (v == 0u) ? 1 : 0;
            lg.l_linger = 0;
            if (setsockopt(sock->fd, SOL_SOCKET, SO_LINGER, &lg, sizeof(lg)) != 0) {
                ws2_set_err(out_errno, (int32_t)errno);
            } else {
                sret = 0;
            }
        } else if (level == ASPF_WS2_LVL_SOCKET
            && (opt == ASPF_WS2_SO_SNDTIMEO || opt == ASPF_WS2_SO_RCVTIMEO)) {
            uint32_t ms = 0u;
            memcpy(&ms, val, 4u);
            int32_t clamped = (ms > (uint32_t)INT32_MAX) ? INT32_MAX : (int32_t)ms;
            pthread_mutex_lock(&sock->mu);
            if (opt == ASPF_WS2_SO_SNDTIMEO) {
                sock->snd_timeout_ms = clamped;
            } else {
                sock->rcv_timeout_ms = clamped;
            }
            pthread_mutex_unlock(&sock->mu);
            sret = 0;
        } else {
            uint32_t v = 0u;
            memcpy(&v, val, 4u);
            int mopt = (opt == ASPF_WS2_IP_MULTICAST_TTL) ? IP_MULTICAST_TTL : IP_MULTICAST_LOOP;
            if (opt == ASPF_WS2_IP_MULTICAST_TTL && v > 255u) {
                ws2_set_err(out_errno, EINVAL);
            } else {
                unsigned char uc = (opt == ASPF_WS2_IP_MULTICAST_LOOP) ? (v != 0u ? 1u : 0u) : (unsigned char)v;
                if (setsockopt(sock->fd, IPPROTO_IP, mopt, &uc, sizeof(uc)) != 0) {
                    ws2_set_err(out_errno, (int32_t)errno);
                } else {
                    sret = 0;
                }
            }
        }
        ws2_sock_unref(sock);
        return sret;
    }
    int64_t aligned_buf[8];
    if (val_len > sizeof(aligned_buf)) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    memset(aligned_buf, 0, sizeof(aligned_buf));
    if (val_len > 0u) {
        memcpy(aligned_buf, val, val_len);
    }
    int32_t ret = 0;
    if (setsockopt(sock->fd, hlvl, hopt, aligned_buf, (socklen_t)val_len) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        ret = -1;
    }
    ws2_sock_unref(sock);
    return ret;
}

static int ws2_ms_to_sec(uint32_t ms) {
    uint64_t sec = ((uint64_t)ms + 999u) / 1000u;
    if (sec == 0u) {
        sec = 1u;
    }
    if (sec > (uint64_t)INT_MAX) {
        sec = (uint64_t)INT_MAX;
    }
    return (int)sec;
}

int32_t aspf_ws2_set_keepalive(
    uint64_t sock_handle, uint32_t onoff, uint32_t time_ms, uint32_t interval_ms, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int en = (onoff != 0u) ? 1 : 0;
    if (en == 0 && sock->socktype != SOCK_STREAM) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, EOPNOTSUPP);
        return -1;
    }
    int old_on = 0;
    int old_idle = 0;
    socklen_t on_len = (socklen_t)sizeof(old_on);
    socklen_t idle_len = (socklen_t)sizeof(old_idle);
    int have_on = (getsockopt(sock->fd, SOL_SOCKET, SO_KEEPALIVE, &old_on, &on_len) == 0);
    int have_idle = (getsockopt(sock->fd, IPPROTO_TCP, TCP_KEEPALIVE, &old_idle, &idle_len) == 0);
    int32_t ret = -1;
    if (setsockopt(sock->fd, SOL_SOCKET, SO_KEEPALIVE, &en, sizeof(en)) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else if (en == 0) {
        ret = 0;
    } else {
        int idle = ws2_ms_to_sec(time_ms);
        int intvl = ws2_ms_to_sec(interval_ms);
        if (setsockopt(sock->fd, IPPROTO_TCP, TCP_KEEPALIVE, &idle, sizeof(idle)) != 0) {
            int saved = errno;
            if (have_on) {
                (void)setsockopt(sock->fd, SOL_SOCKET, SO_KEEPALIVE, &old_on, sizeof(old_on));
            }
            ws2_set_err(out_errno, (int32_t)saved);
        } else if (setsockopt(sock->fd, IPPROTO_TCP, TCP_KEEPINTVL, &intvl, sizeof(intvl)) != 0) {
            int saved = errno;
            if (have_idle) {
                (void)setsockopt(sock->fd, IPPROTO_TCP, TCP_KEEPALIVE, &old_idle, sizeof(old_idle));
            }
            if (have_on) {
                (void)setsockopt(sock->fd, SOL_SOCKET, SO_KEEPALIVE, &old_on, sizeof(old_on));
            }
            ws2_set_err(out_errno, (int32_t)saved);
        } else {
            ret = 0;
        }
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_sendmsg(
    uint64_t sock_handle,
    const uint8_t *addr, uint32_t addr_len,
    const uint8_t *data, uint32_t data_len,
    const uint8_t *ctrl, uint32_t ctrl_len,
    uint32_t flags, int32_t blocking,
    uint32_t *out_sent, int32_t *out_errno
) {
    if (out_sent != NULL) { *out_sent = 0u; }
    ws2_set_err(out_errno, 0);
    if (data_len > 0u && data == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    struct sockaddr_storage ss;
    socklen_t sl = 0;
    if (addr_len > 0u) {
        int aerr = ws2_read_sockaddr(addr, addr_len, &ss, &sl);
        if (aerr != 0) {
            ws2_sock_unref(sock);
            ws2_set_err(out_errno, aerr);
            return -1;
        }
    }
    uint8_t *cbuf = NULL;
    socklen_t clen = 0;
    int cerr = ws2_build_cmsg(ctrl, ctrl_len, &cbuf, &clen);
    if (cerr != 0) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, cerr);
        return -1;
    }
    uint8_t dummy = 0u;
    struct iovec iov;
    iov.iov_base = (data_len > 0u) ? (void *)(uintptr_t)data : (void *)&dummy;
    iov.iov_len = (size_t)data_len;
    struct msghdr mh;
    memset(&mh, 0, sizeof(mh));
    if (sl > 0) {
        mh.msg_name = &ss;
        mh.msg_namelen = sl;
    }
    mh.msg_iov = &iov;
    mh.msg_iovlen = 1;
    mh.msg_control = cbuf;
    mh.msg_controllen = clen;

    int32_t ret = -1;
    int hflags = ws2_in_flags(flags);
    pthread_mutex_lock(&sock->mu);
    int32_t snd_to = sock->snd_timeout_ms;
    pthread_mutex_unlock(&sock->mu);
    int32_t wait_to = (snd_to > 0) ? snd_to : -1;
    uint64_t deadline = (wait_to > 0) ? (ws2_now_ms() + (uint64_t)wait_to) : 0u;
    for (;;) {
        ssize_t sent = sendmsg(sock->fd, &mh, hflags);
        if (sent >= 0) {
            if (out_sent != NULL) { *out_sent = (uint32_t)sent; }
            ret = 0;
            break;
        }
        int saved = errno;
        if (saved == EINTR) {
            continue;
        }
        if (blocking == 0 || !aspf_ws2_errno_is_wouldblock((int32_t)saved)) {
            ws2_set_err(out_errno, (int32_t)saved);
            break;
        }
        int32_t rem = -1;
        if (wait_to > 0) {
            uint64_t now = ws2_now_ms();
            if (now >= deadline) {
                ws2_set_err(out_errno, ETIMEDOUT);
                break;
            }
            uint64_t diff = deadline - now;
            rem = (diff > (uint64_t)INT32_MAX) ? INT32_MAX : (int32_t)diff;
        }
        int32_t perr = 0;
        if (ws2_poll_wait(sock, POLLOUT, rem, &perr) != 1) {
            ws2_set_err(out_errno, perr);
            break;
        }
    }
    free(cbuf);
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_recvmsg(
    uint64_t sock_handle,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t flags, int32_t want_ctrl, int32_t blocking,
    uint32_t *out_flags, int32_t *out_errno
) {
    uint32_t dlen = 0u, nlen = 0u, clen = 0u, ofl = 0u;
    int32_t rerr = 0;
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        rerr = ENOTSOCK;
    } else {
        pthread_mutex_lock(&sock->mu);
        int32_t rcv_to = sock->rcv_timeout_ms;
        pthread_mutex_unlock(&sock->mu);
        int32_t wait_to = (rcv_to > 0) ? rcv_to : -1;
        uint64_t deadline = (wait_to > 0) ? (ws2_now_ms() + (uint64_t)wait_to) : 0u;
        int waitall = (blocking != 0 && sock->socktype == SOCK_STREAM
            && (flags & ASPF_WS2_FLAG_WAITALL) != 0u
            && (flags & ASPF_WS2_FLAG_PEEK) == 0u
            && want_ctrl == 0 && name_cap == 0u && data_cap > 0u);
        uint32_t total = 0u;
        for (;;) {
            uint32_t chunk = 0u;
            uint8_t *dst = (waitall && out_data != NULL) ? (out_data + total) : out_data;
            uint32_t cap = waitall ? (data_cap - total) : data_cap;
            if (ws2_recv_once(
                sock, dst, cap, &chunk, out_name, name_cap, &nlen,
                out_ctrl, ctrl_cap, &clen, flags, want_ctrl, &ofl, &rerr
            ) == 0) {
                if (!waitall) {
                    dlen = chunk;
                    break;
                }
                total += chunk;
                if (chunk == 0u || total >= data_cap) {
                    dlen = total;
                    break;
                }
                continue;
            }
            if (rerr == EINTR) {
                continue;
            }
            if (blocking == 0 || !aspf_ws2_errno_is_wouldblock(rerr)) {
                break;
            }
            int32_t rem = -1;
            if (wait_to > 0) {
                uint64_t now = ws2_now_ms();
                if (now >= deadline) {
                    rerr = ETIMEDOUT;
                    break;
                }
                uint64_t diff = deadline - now;
                rem = (diff > (uint64_t)INT32_MAX) ? INT32_MAX : (int32_t)diff;
            }
            int32_t perr = 0;
            if (ws2_poll_wait(sock, POLLIN, rem, &perr) != 1) {
                rerr = perr;
                break;
            }
        }
        ws2_sock_unref(sock);
    }
    if (out_data_len != NULL) { *out_data_len = dlen; }
    if (out_name_len != NULL) { *out_name_len = nlen; }
    if (out_ctrl_len != NULL) { *out_ctrl_len = clen; }
    if (out_flags != NULL)    { *out_flags = ofl; }
    ws2_set_err(out_errno, rerr);
    return (rerr == 0) ? 0 : -1;
}

static void *ws2_async_worker(void *arg) {
    ws2_op_t *op = (ws2_op_t *)arg;
    uint32_t dlen = 0u, nlen = 0u, clen = 0u, ofl = 0u;
    int32_t rerr = 0;

    for (;;) {
        pthread_mutex_lock(&op->mu);
        uint8_t is_canceled = op->canceled;
        pthread_mutex_unlock(&op->mu);
        if (is_canceled != 0u || ws2_sock_is_closed(op->sock)) {
            rerr = ECANCELED;
            break;
        }
        if (ws2_recv_once(
            op->sock, op->data, op->data_cap, &dlen,
            op->name, op->name_cap, &nlen,
            op->ctrl, ASPF_WS2_MAX_CTRL_CAP, &clen,
            op->req_flags, op->want_ctrl, &ofl, &rerr
        ) == 0) {
            break;
        }
        if (rerr == EINTR) {
            continue;
        }
        if (!aspf_ws2_errno_is_wouldblock(rerr)) {
            break;
        }
        struct pollfd pfds[3];
        pfds[0].fd = op->sock->fd;     pfds[0].events = POLLIN; pfds[0].revents = 0;
        pfds[1].fd = op->sock->wake_r; pfds[1].events = POLLIN; pfds[1].revents = 0;
        pfds[2].fd = op->wake_r;       pfds[2].events = POLLIN; pfds[2].revents = 0;
        int pr = poll(pfds, 3u, -1);
        if (pr < 0 && errno != EINTR) {
            rerr = (int32_t)errno;
            break;
        }
        if (pr > 0 && (pfds[1].revents != 0 || pfds[2].revents != 0)) {
            rerr = ECANCELED;
            break;
        }
    }

    pthread_mutex_lock(&op->mu);
    op->data_len = dlen;
    op->name_len = nlen;
    op->ctrl_len = clen;
    op->out_flags = ofl;
    op->out_errno = rerr;
    op->done = 1u;
    if (op->suppress_signal == 0u && op->signal_slot_va != 0u && (op->signal_slot_va & 3u) == 0u) {
        ws2_event_signal_slot((_Atomic uint32_t *)(uintptr_t)op->signal_slot_va);
    }
    (void)pthread_cond_broadcast(&op->cv);
    pthread_mutex_unlock(&op->mu);
    return NULL;
}

uint64_t aspf_ws2_async_recvmsg_start(
    uint64_t sock_handle, uint32_t flags, uint32_t data_cap, uint32_t name_cap,
    int32_t want_ctrl, uint64_t signal_slot_va, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (signal_slot_va != 0u && (signal_slot_va & 3u) != 0u) {
        ws2_set_err(out_errno, EINVAL);
        return 0u;
    }
    if (data_cap > ASPF_WS2_MAX_DATA_CAP) {
        data_cap = ASPF_WS2_MAX_DATA_CAP;
    }
    if (name_cap > ASPF_WS2_MAX_NAME_CAP) {
        name_cap = ASPF_WS2_MAX_NAME_CAP;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return 0u;
    }
    ws2_op_t *op = (ws2_op_t *)calloc(1u, sizeof(*op));
    if (op == NULL) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    op->wake_r = -1;
    op->wake_w = -1;
    op->refs = 1u;
    if (pthread_mutex_init(&op->mu, NULL) != 0) {
        free(op);
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    if (pthread_cond_init(&op->cv, NULL) != 0) {
        (void)pthread_mutex_destroy(&op->mu);
        free(op);
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    op->sock = sock;

    op->req_flags = flags;
    op->want_ctrl = want_ctrl;
    op->data_cap = data_cap;
    op->name_cap = name_cap;
    op->signal_slot_va = signal_slot_va;
    if (data_cap > 0u) {
        op->data = (uint8_t *)malloc(data_cap);
        if (op->data == NULL) {
            ws2_op_unref(op);
            ws2_set_err(out_errno, ENOMEM);
            return 0u;
        }
    }
    if (ws2_make_pipe(&op->wake_r, &op->wake_w) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        ws2_op_unref(op);
        return 0u;
    }
    if (signal_slot_va != 0u && (signal_slot_va & 3u) == 0u) {
        ws2_event_reset_slot((_Atomic uint32_t *)(uintptr_t)signal_slot_va);
    }
    int perr = pthread_create(&op->tid, NULL, ws2_async_worker, op);
    if (perr != 0) {
        ws2_op_unref(op);
        ws2_set_err(out_errno, (int32_t)perr);
        return 0u;
    }
    op->started = 1u;
    pthread_mutex_lock(&g_tbl_mu);
    uint64_t handle = ws2_tbl_insert_locked(&g_op_tbl, op);
    pthread_mutex_unlock(&g_tbl_mu);
    if (handle == 0u) {
        pthread_mutex_lock(&op->mu);
        op->canceled = 1u;
        op->suppress_signal = 1u;
        pthread_mutex_unlock(&op->mu);
        ws2_wake_fd(op->wake_w);
        (void)pthread_join(op->tid, NULL);
        ws2_op_unref(op);
        ws2_set_err(out_errno, ENOMEM);
        return 0u;
    }
    return handle;
}

int32_t aspf_ws2_async_wait(
    uint64_t op_handle, int32_t timeout_ms,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t *out_flags, int32_t *out_errno
) {
    ws2_op_t *op = ws2_op_acquire(op_handle);
    if (op == NULL) {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    pthread_mutex_lock(&op->mu);
    if (op->done == 0u && timeout_ms != 0) {
        if (timeout_ms < 0) {
            while (op->done == 0u) {
                (void)pthread_cond_wait(&op->cv, &op->mu);
            }
        } else {
            struct timespec ts;
            if (clock_gettime(CLOCK_REALTIME, &ts) == 0) {
                ts.tv_sec += (time_t)(timeout_ms / 1000);
                ts.tv_nsec += (long)(timeout_ms % 1000) * 1000000L;
                if (ts.tv_nsec >= 1000000000L) {
                    ts.tv_sec += 1;
                    ts.tv_nsec -= 1000000000L;
                }
                while (op->done == 0u) {
                    int wrc = pthread_cond_timedwait(&op->cv, &op->mu, &ts);
                    if (wrc != 0 && wrc != EINTR) {
                        break;
                    }
                }
            }
        }
    }
    int32_t is_done = (int32_t)op->done;
    if (is_done != 0) {
        uint32_t dcopy = (op->data_len < data_cap) ? op->data_len : data_cap;
        uint32_t ncopy = (op->name_len < name_cap) ? op->name_len : name_cap;
        uint32_t ccopy = (op->ctrl_len < ctrl_cap) ? op->ctrl_len : ctrl_cap;
        if (dcopy > 0u && out_data != NULL) { memcpy(out_data, op->data, dcopy); }
        if (ncopy > 0u && out_name != NULL) { memcpy(out_name, op->name, ncopy); }
        if (ccopy > 0u && out_ctrl != NULL) { memcpy(out_ctrl, op->ctrl, ccopy); }
        if (out_data_len != NULL) { *out_data_len = op->data_len; }
        if (out_name_len != NULL) { *out_name_len = op->name_len; }
        if (out_ctrl_len != NULL) { *out_ctrl_len = op->ctrl_len; }
        if (out_flags != NULL)    { *out_flags = op->out_flags; }
        ws2_set_err(out_errno, op->out_errno);
    }
    pthread_mutex_unlock(&op->mu);
    ws2_op_unref(op);
    return is_done;
}

int32_t aspf_ws2_async_cancel_and_free(uint64_t op_handle, int32_t suppress_signal) {
    ws2_op_t *op = (ws2_op_t *)ws2_tbl_detach(&g_op_tbl, op_handle);
    if (op == NULL) {
        return 0;
    }
    pthread_mutex_lock(&op->mu);
    op->canceled = 1u;
    if (suppress_signal != 0) {
        op->suppress_signal = 1u;
    }
    uint8_t was_started = op->started;
    int wfd = op->wake_w;
    pthread_mutex_unlock(&op->mu);
    ws2_wake_fd(wfd);
    if (was_started != 0u) {
        (void)pthread_join(op->tid, NULL);
    }
    ws2_op_unref(op);
    return 1;
}

int32_t aspf_ws2_listen(uint64_t sock_handle, int32_t backlog, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int bl = (int)backlog;
    if (bl < 0) {
        int hint = (backlog == INT32_MIN) ? SOMAXCONN : (int)(-backlog);
        bl = (hint > SOMAXCONN) ? SOMAXCONN : hint;
    } else if (bl > 4096) {
        bl = SOMAXCONN;
    }
    int32_t ret = -1;
    if (listen(sock->fd, bl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        pthread_mutex_lock(&sock->mu);
        sock->listening = 1u;
        pthread_mutex_unlock(&sock->mu);
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

uint64_t aspf_ws2_accept(
    uint64_t sock_handle, uint8_t *out_addr, uint32_t *inout_len, int32_t blocking, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return 0u;
    }
    pthread_mutex_lock(&sock->mu);
    uint8_t inherit_nb = sock->nonblocking;
    int32_t rcv_to = sock->rcv_timeout_ms;
    pthread_mutex_unlock(&sock->mu);
    int32_t wait_to = (rcv_to > 0) ? rcv_to : -1;
    uint64_t deadline = (wait_to > 0) ? (ws2_now_ms() + (uint64_t)wait_to) : 0u;

    struct sockaddr_storage ss;
    socklen_t sl = (socklen_t)sizeof(ss);
    int cfd = -1;
    for (;;) {
        memset(&ss, 0, sizeof(ss));
        sl = (socklen_t)sizeof(ss);
        cfd = accept(sock->fd, (struct sockaddr *)&ss, &sl);
        if (cfd >= 0) {
            break;
        }
        int saved = errno;
        if (saved == EINTR) {
            continue;
        }
        if (blocking == 0 || !aspf_ws2_errno_is_wouldblock((int32_t)saved)) {
            ws2_set_err(out_errno, (int32_t)saved);
            ws2_sock_unref(sock);
            return 0u;
        }
        int32_t rem = -1;
        if (wait_to > 0) {
            uint64_t now = ws2_now_ms();
            if (now >= deadline) {
                ws2_set_err(out_errno, ETIMEDOUT);
                ws2_sock_unref(sock);
                return 0u;
            }
            uint64_t diff = deadline - now;
            rem = (diff > (uint64_t)INT32_MAX) ? INT32_MAX : (int32_t)diff;
        }
        int32_t perr = 0;
        if (ws2_poll_wait(sock, POLLIN, rem, &perr) != 1) {
            ws2_set_err(out_errno, perr);
            ws2_sock_unref(sock);
            return 0u;
        }
    }
    pthread_mutex_lock(&sock->mu);
    int saf = sock->af;
    int stype = sock->socktype;
    int sproto = sock->proto;
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);

    uint64_t nh = ws2_sock_register_fd(cfd, saf, stype, sproto, inherit_nb, out_errno);
    if (nh == 0u) {
        return 0u;
    }
    ws2_sock_t *ns = ws2_sock_acquire(nh);
    if (ns != NULL) {
        pthread_mutex_lock(&ns->mu);
        ns->bound = 1u;
        ns->connected = 1u;
        pthread_mutex_unlock(&ns->mu);
        ws2_sock_unref(ns);
    }
    if (inout_len != NULL) {
        uint32_t cap = *inout_len;
        uint32_t actual = (uint32_t)sl;
        uint32_t copy_n = (actual < cap) ? actual : cap;
        if (copy_n > 0u && out_addr != NULL) {
            memcpy(out_addr, &ss, copy_n);
        }
        *inout_len = actual;
    }
    return nh;
}

int32_t aspf_ws2_connect(
    uint64_t sock_handle, const uint8_t *addr, uint32_t addr_len, int32_t blocking, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    struct sockaddr_storage ss;
    socklen_t sl = 0;
    int aerr = ws2_read_sockaddr(addr, addr_len, &ss, &sl);
    if (aerr != 0) {
        ws2_sock_unref(sock);
        ws2_set_err(out_errno, aerr);
        return -1;
    }
    int rc = 0;
    do {
        rc = connect(sock->fd, (const struct sockaddr *)&ss, sl);
    } while (rc != 0 && errno == EINTR);
    if (rc == 0) {
        pthread_mutex_lock(&sock->mu);
        sock->connecting = 0u;
        sock->connected = 1u;
        pthread_mutex_unlock(&sock->mu);
        ws2_sock_unref(sock);
        return 0;
    }
    int saved = errno;
    if (saved == EINPROGRESS) {
        if (blocking == 0) {
            pthread_mutex_lock(&sock->mu);
            sock->connecting = 1u;
            pthread_mutex_unlock(&sock->mu);
            ws2_sock_unref(sock);
            /* Winsock2 non-blocking connect returns WSAEWOULDBLOCK, not WSAEINPROGRESS. */
            ws2_set_err(out_errno, EWOULDBLOCK);
            return -1;
        }
        pthread_mutex_lock(&sock->mu);
        sock->connecting = 1u;
        int32_t snd_to = sock->snd_timeout_ms;
        pthread_mutex_unlock(&sock->mu);
        int32_t wait_to = (snd_to > 0) ? snd_to : -1;
        int32_t perr = 0;
        int pr = ws2_poll_wait(sock, POLLOUT, wait_to, &perr);
        pthread_mutex_lock(&sock->mu);
        sock->connecting = 0u;
        pthread_mutex_unlock(&sock->mu);
        if (pr != 1) {
            ws2_sock_unref(sock);
            ws2_set_err(out_errno, perr);
            return -1;
        }
        int so_err = 0;
        socklen_t el = (socklen_t)sizeof(so_err);
        if (getsockopt(sock->fd, SOL_SOCKET, SO_ERROR, &so_err, &el) != 0) {
            so_err = errno;
        }
        if (so_err == 0) {
            pthread_mutex_lock(&sock->mu);
            sock->connected = 1u;
            pthread_mutex_unlock(&sock->mu);
        }
        ws2_sock_unref(sock);
        if (so_err != 0) {
            ws2_set_err(out_errno, (int32_t)so_err);
            return -1;
        }
        return 0;
    }
    ws2_sock_unref(sock);
    ws2_set_err(out_errno, (int32_t)saved);
    return -1;
}

int32_t aspf_ws2_getpeername(
    uint64_t sock_handle, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (inout_len == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    socklen_t sl = (socklen_t)sizeof(ss);
    int32_t ret = -1;
    if (getpeername(sock->fd, (struct sockaddr *)&ss, &sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        uint32_t cap = *inout_len;
        uint32_t actual = (uint32_t)sl;
        uint32_t copy_n = (actual < cap) ? actual : cap;
        if (copy_n > 0u && out_addr != NULL) {
            memcpy(out_addr, &ss, copy_n);
        }
        *inout_len = actual;
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_shutdown(uint64_t sock_handle, int32_t how, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    int hhow = 0;
    if (how == ASPF_WS2_SD_RECEIVE) {
        hhow = SHUT_RD;
    } else if (how == ASPF_WS2_SD_SEND) {
        hhow = SHUT_WR;
    } else if (how == ASPF_WS2_SD_BOTH) {
        hhow = SHUT_RDWR;
    } else {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int32_t ret = 0;
    if (shutdown(sock->fd, hhow) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        ret = -1;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_set_nonblocking(uint64_t sock_handle, int32_t nonblocking, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    pthread_mutex_lock(&sock->mu);
    sock->nonblocking = (nonblocking != 0) ? 1u : 0u;
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
    return 0;
}

int32_t aspf_ws2_is_nonblocking(uint64_t sock_handle) {
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        return 0;
    }
    pthread_mutex_lock(&sock->mu);
    int32_t nb = (int32_t)sock->nonblocking;
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
    return nb;
}

int32_t aspf_ws2_ioctl_u32(uint64_t sock_handle, int32_t cmd, uint32_t *out_val, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    if (out_val == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    *out_val = 0u;
    unsigned long req = 0ul;
    if (cmd == ASPF_WS2_IOCTL_FIONREAD) {
        req = (unsigned long)FIONREAD;
    } else if (cmd == ASPF_WS2_IOCTL_SIOCATMARK) {
        req = (unsigned long)SIOCATMARK;
    } else {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int v = 0;
    int32_t ret = -1;
    if (ioctl(sock->fd, req, &v) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        *out_val = (v < 0) ? 0u : (uint32_t)v;
        ret = 0;
    }
    ws2_sock_unref(sock);
    return ret;
}

int32_t aspf_ws2_set_udp_bool_opt(uint64_t sock_handle, int32_t opt, int32_t enabled, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    if (opt != ASPF_WS2_UDP_OPT_CONNRESET && opt != ASPF_WS2_UDP_OPT_NETRESET) {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    uint8_t flag = (enabled != 0) ? 1u : 0u;
    pthread_mutex_lock(&sock->mu);
    if (opt == ASPF_WS2_UDP_OPT_CONNRESET) {
        sock->udp_connreset = flag;
    } else {
        sock->udp_netreset = flag;
    }
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
    return 0;
}

int32_t aspf_ws2_get_udp_bool_opt(uint64_t sock_handle, int32_t opt, int32_t *out_enabled, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    if (out_enabled != NULL) {
        *out_enabled = 0;
    }
    if (opt != ASPF_WS2_UDP_OPT_CONNRESET && opt != ASPF_WS2_UDP_OPT_NETRESET) {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    pthread_mutex_lock(&sock->mu);
    uint8_t flag = (opt == ASPF_WS2_UDP_OPT_CONNRESET) ? sock->udp_connreset : sock->udp_netreset;
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
    if (out_enabled != NULL) {
        *out_enabled = (int32_t)flag;
    }
    return 0;
}

static uint32_t ws2_normalize_darwin_sa(const struct sockaddr *sa, uint8_t out[28]) {
    memset(out, 0, 28u);
    if (sa == NULL) {
        return 0u;
    }
    if (sa->sa_family == AF_INET) {
        struct sockaddr_in sin;
        memcpy(&sin, sa, sizeof(sin));
        sin.sin_len = (uint8_t)sizeof(sin);
        sin.sin_port = 0u;
        memset(sin.sin_zero, 0, sizeof(sin.sin_zero));
        memcpy(out, &sin, sizeof(sin));
        return (uint32_t)sizeof(sin);
    }
    if (sa->sa_family == AF_INET6) {
        struct sockaddr_in6 sin6;
        memcpy(&sin6, sa, sizeof(sin6));
        sin6.sin6_len = (uint8_t)sizeof(sin6);
        sin6.sin6_port = 0u;
        if (IN6_IS_ADDR_LINKLOCAL(&sin6.sin6_addr) || IN6_IS_ADDR_MC_LINKLOCAL(&sin6.sin6_addr)) {
            uint16_t zone = (uint16_t)(((uint16_t)sin6.sin6_addr.s6_addr[2] << 8)
                | (uint16_t)sin6.sin6_addr.s6_addr[3]);
            if (zone != 0u) {
                if (sin6.sin6_scope_id == 0u) {
                    sin6.sin6_scope_id = (uint32_t)zone;
                }
                sin6.sin6_addr.s6_addr[2] = 0u;
                sin6.sin6_addr.s6_addr[3] = 0u;
            }
        }
        memcpy(out, &sin6, sizeof(sin6));
        return (uint32_t)sizeof(sin6);
    }
    return 0u;
}

int32_t aspf_ws2_get_local_addresses(
    int32_t af, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (out_len != NULL) {
        *out_len = 0u;
    }
    int want_fam = 0;
    if (af == ASPF_WS2_AF_INET) {
        want_fam = AF_INET;
    } else if (af == ASPF_WS2_AF_INET6) {
        want_fam = AF_INET6;
    } else {
        ws2_set_err(out_errno, EAFNOSUPPORT);
        return -1;
    }
    struct ifaddrs *ifap = NULL;
    if (getifaddrs(&ifap) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        return -1;
    }
    uint8_t addrs[256][28];
    uint32_t lens[256];
    uint32_t count = 0u;
    /* Pass 0: non-loopback interfaces; pass 1: loopback interfaces. */
    for (int pass = 0; pass < 2 && count < 256u; ++pass) {
        for (struct ifaddrs *it = ifap; it != NULL && count < 256u; it = it->ifa_next) {
            if (it->ifa_addr == NULL || (it->ifa_flags & IFF_UP) == 0u) {
                continue;
            }
            if ((int)it->ifa_addr->sa_family != want_fam) {
                continue;
            }
            int is_lo = ((it->ifa_flags & IFF_LOOPBACK) != 0u) ? 1 : 0;
            if (is_lo != pass) {
                continue;
            }
            uint8_t norm[28];
            uint32_t nlen = ws2_normalize_darwin_sa(it->ifa_addr, norm);
            if (nlen == 0u) {
                continue;
            }
            int dup = 0;
            for (uint32_t j = 0u; j < count; ++j) {
                if (lens[j] == nlen && memcmp(addrs[j], norm, (size_t)nlen) == 0) {
                    dup = 1;
                    break;
                }
            }
            if (dup) {
                continue;
            }
            memcpy(addrs[count], norm, (size_t)nlen);
            lens[count] = nlen;
            count += 1u;
        }
    }
    freeifaddrs(ifap);

    size_t needed = 4u;
    for (uint32_t i = 0u; i < count; ++i) {
        needed += 4u + (size_t)lens[i];
    }
    if (out_len != NULL) {
        *out_len = (uint32_t)needed;
    }
    if (out_buf == NULL || (size_t)out_cap < needed) {
        return -2;
    }
    memcpy(out_buf, &count, 4u);
    size_t pos = 4u;
    for (uint32_t i = 0u; i < count; ++i) {
        memcpy(out_buf + pos, &lens[i], 4u);
        pos += 4u;
        memcpy(out_buf + pos, addrs[i], (size_t)lens[i]);
        pos += (size_t)lens[i];
    }
    return 0;
}

int32_t aspf_ws2_route_query(
    const uint8_t *dst_addr, uint32_t dst_len,
    uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (inout_len == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    uint32_t cap = *inout_len;
    *inout_len = 0u;
    struct sockaddr_storage dst_ss;
    socklen_t dst_sl = 0;
    int aerr = ws2_read_sockaddr(dst_addr, dst_len, &dst_ss, &dst_sl);
    if (aerr != 0) {
        ws2_set_err(out_errno, (int32_t)aerr);
        return -1;
    }
    /* Darwin rejects UDP connect() to port 0; use discard port 9 on the local
     * copy (connected UDP sockets perform only a kernel route lookup and send
     * zero packets). */
    if (dst_ss.ss_family == AF_INET) {
        struct sockaddr_in *sin = (struct sockaddr_in *)&dst_ss;
        if (sin->sin_port == 0u) {
            sin->sin_port = htons(9u);
        }
    } else if (dst_ss.ss_family == AF_INET6) {
        struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)&dst_ss;
        if (sin6->sin6_port == 0u) {
            sin6->sin6_port = htons(9u);
        }
    }
    int pfd = socket((int)dst_ss.ss_family, SOCK_DGRAM, 0);
    if (pfd < 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        return -1;
    }
    int fd_fl = fcntl(pfd, F_GETFD, 0);
    if (fd_fl >= 0) {
        (void)fcntl(pfd, F_SETFD, fd_fl | FD_CLOEXEC);
    }
    int crc = 0;
    do {
        crc = connect(pfd, (const struct sockaddr *)&dst_ss, dst_sl);
    } while (crc < 0 && errno == EINTR);
    if (crc < 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        (void)close(pfd);
        return -1;
    }
    struct sockaddr_storage loc_ss;
    memset(&loc_ss, 0, sizeof(loc_ss));
    socklen_t loc_sl = (socklen_t)sizeof(loc_ss);
    if (getsockname(pfd, (struct sockaddr *)&loc_ss, &loc_sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        (void)close(pfd);
        return -1;
    }
    (void)close(pfd);

    uint8_t norm[28];
    uint32_t nlen = ws2_normalize_darwin_sa((const struct sockaddr *)&loc_ss, norm);
    if (nlen == 0u) {
        ws2_set_err(out_errno, EAFNOSUPPORT);
        return -1;
    }
    *inout_len = nlen;
    if (out_addr == NULL || cap < nlen) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    memcpy(out_addr, norm, (size_t)nlen);
    return 0;
}

uint64_t aspf_ws2_dup(uint64_t sock_handle, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return 0u;
    }
    pthread_mutex_lock(&sock->mu);
    uint8_t nb = sock->nonblocking;
    uint8_t ucr = sock->udp_connreset;
    uint8_t unr = sock->udp_netreset;
    uint8_t sb = sock->bound;
    uint8_t sc = sock->connected;
    int saf = sock->af;
    int stype = sock->socktype;
    int sproto = sock->proto;
    pthread_mutex_unlock(&sock->mu);
    int dfd = dup(sock->fd);
    int saved = errno;
    ws2_sock_unref(sock);
    if (dfd < 0) {
        ws2_set_err(out_errno, (int32_t)saved);
        return 0u;
    }
    uint64_t nh = ws2_sock_register_fd(dfd, saf, stype, sproto, nb, out_errno);
    if (nh != 0u) {
        ws2_sock_t *ns = ws2_sock_acquire(nh);
        if (ns != NULL) {
            pthread_mutex_lock(&ns->mu);
            ns->udp_connreset = ucr;
            ns->udp_netreset = unr;
            ns->bound = sb;
            ns->connected = sc;
            pthread_mutex_unlock(&ns->mu);
            ws2_sock_unref(ns);
        }
    }
    return nh;
}

uint32_t aspf_ws2_current_pid(void) {
    return (uint32_t)getpid();
}

int32_t aspf_ws2_socket_flags(uint64_t sock_handle, int32_t *out_listening, int32_t *out_connecting) {
    if (out_listening != NULL) { *out_listening = 0; }
    if (out_connecting != NULL) { *out_connecting = 0; }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        return -1;
    }
    pthread_mutex_lock(&sock->mu);
    if (out_listening != NULL) { *out_listening = (int32_t)sock->listening; }
    if (out_connecting != NULL) { *out_connecting = (int32_t)sock->connecting; }
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
    return 0;
}

void aspf_ws2_clear_connecting(uint64_t sock_handle) {
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        return;
    }
    pthread_mutex_lock(&sock->mu);
    sock->connecting = 0u;
    pthread_mutex_unlock(&sock->mu);
    ws2_sock_unref(sock);
}

static short ws2_shim_to_poll(uint32_t ev) {
    short out = 0;
    if ((ev & ASPF_WS2_POLL_IN) != 0u)     { out |= POLLIN; }
    if ((ev & ASPF_WS2_POLL_PRI) != 0u)    { out |= POLLPRI; }
    if ((ev & ASPF_WS2_POLL_OUT) != 0u)    { out |= POLLOUT; }
    if ((ev & ASPF_WS2_POLL_RDNORM) != 0u) { out |= POLLRDNORM; }
    if ((ev & ASPF_WS2_POLL_RDBAND) != 0u) { out |= POLLRDBAND; }
    if ((ev & ASPF_WS2_POLL_WRNORM) != 0u) { out |= POLLWRNORM; }
    if ((ev & ASPF_WS2_POLL_WRBAND) != 0u) { out |= POLLWRBAND; }
    return out;
}

static uint32_t ws2_poll_to_shim(short rev) {
    uint32_t out = 0u;
    if ((rev & POLLIN) != 0)     { out |= ASPF_WS2_POLL_IN; }
    if ((rev & POLLPRI) != 0)    { out |= ASPF_WS2_POLL_PRI; }
    if ((rev & POLLOUT) != 0)    { out |= ASPF_WS2_POLL_OUT; }
    if ((rev & POLLERR) != 0)    { out |= ASPF_WS2_POLL_ERR; }
    if ((rev & POLLHUP) != 0)    { out |= ASPF_WS2_POLL_HUP; }
    if ((rev & POLLNVAL) != 0)   { out |= ASPF_WS2_POLL_NVAL; }
    if ((rev & POLLRDNORM) != 0) { out |= ASPF_WS2_POLL_RDNORM; }
    if ((rev & POLLRDBAND) != 0) { out |= ASPF_WS2_POLL_RDBAND; }
    if ((rev & POLLWRNORM) != 0) { out |= ASPF_WS2_POLL_WRNORM; }
    if ((rev & POLLWRBAND) != 0) { out |= ASPF_WS2_POLL_WRBAND; }
    return out;
}

int32_t aspf_ws2_poll(
    const uint64_t *socks, const uint32_t *events, uint32_t *out_revents,
    uint32_t count, int32_t timeout_ms, int32_t *out_errno
) {
    ws2_set_err(out_errno, 0);
    if (count == 0u) {
        return 0;
    }
    if (count > 4096u || socks == NULL || events == NULL || out_revents == NULL) {
        ws2_set_err(out_errno, (count > 4096u) ? EINVAL : EFAULT);
        return -1;
    }
    ws2_sock_t **acquired = (ws2_sock_t **)calloc(count, sizeof(ws2_sock_t *));
    struct pollfd *pfds = (struct pollfd *)calloc((size_t)count * 2u, sizeof(struct pollfd));
    if (acquired == NULL || pfds == NULL) {
        free(acquired);
        free(pfds);
        ws2_set_err(out_errno, ENOMEM);
        return -1;
    }
    int32_t eff_timeout = timeout_ms;
    for (uint32_t i = 0u; i < count; ++i) {
        out_revents[i] = 0u;
        pfds[i].fd = -1;
        pfds[i].events = 0;
        pfds[i].revents = 0;
        pfds[count + i].fd = -1;
        pfds[count + i].events = 0;
        pfds[count + i].revents = 0;
        uint64_t h = socks[i];
        if (h == UINT64_MAX || (int64_t)h < 0) {
            continue;
        }
        ws2_sock_t *s = ws2_sock_acquire(h);
        if (s == NULL) {
            out_revents[i] = ASPF_WS2_POLL_NVAL;
            eff_timeout = 0;
        } else if (ws2_sock_is_closed(s)) {
            ws2_sock_unref(s);
            out_revents[i] = ASPF_WS2_POLL_NVAL;
            eff_timeout = 0;
        } else {
            acquired[i] = s;
            pfds[i].fd = s->fd;
            pfds[i].events = ws2_shim_to_poll(events[i]);
            pfds[count + i].fd = s->wake_r;
            pfds[count + i].events = POLLIN;
        }
    }

    int32_t ret = -1;
    uint64_t deadline = (eff_timeout > 0) ? (ws2_now_ms() + (uint64_t)eff_timeout) : 0u;
    int pr = 0;
    for (;;) {
        int rem = -1;
        if (eff_timeout == 0) {
            rem = 0;
        } else if (eff_timeout > 0) {
            uint64_t now = ws2_now_ms();
            if (now >= deadline) {
                pr = 0;
                break;
            }
            uint64_t diff = deadline - now;
            rem = (diff > (uint64_t)INT_MAX) ? INT_MAX : (int)diff;
        }
        pr = poll(pfds, (nfds_t)count * 2u, rem);
        if (pr < 0 && errno == EINTR) {
            continue;
        }
        break;
    }
    if (pr < 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        int32_t ready = 0;
        for (uint32_t i = 0u; i < count; ++i) {
            if (acquired[i] != NULL) {
                uint32_t rv = ws2_poll_to_shim(pfds[i].revents);
                if (pfds[count + i].revents != 0) {
                    rv |= ASPF_WS2_POLL_NVAL;
                }
                out_revents[i] = rv;
            }
            if (out_revents[i] != 0u) {
                ready += 1;
            }
        }
        ret = ready;
    }
    for (uint32_t i = 0u; i < count; ++i) {
        ws2_sock_unref(acquired[i]);
    }
    free(pfds);
    free(acquired);
    return ret;
}

uint64_t aspf_ws2_vm_alloc_rw(uint64_t min_len, uint64_t *out_len) {
    if (out_len != NULL) { *out_len = 0u; }
    if (min_len == 0u) {
        return 0u;
    }
    long ps = sysconf(_SC_PAGESIZE);
    uint64_t page = (ps > 0) ? (uint64_t)ps : 4096u;
    if (min_len > UINT64_MAX - (page - 1u)) {
        return 0u;
    }
    uint64_t rounded = (min_len + (page - 1u)) & ~(page - 1u);
    void *p = mmap(NULL, (size_t)rounded, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (p == MAP_FAILED) {
        return 0u;
    }
    if (out_len != NULL) { *out_len = rounded; }
    return (uint64_t)(uintptr_t)p;
}

void aspf_ws2_vm_free_rw(uint64_t addr, uint64_t len) {
    if (addr == 0u || len == 0u) {
        return;
    }
    (void)munmap((void *)(uintptr_t)addr, (size_t)len);
}

int32_t aspf_ws2_inet_pton(int32_t af, const uint8_t *src, uint32_t src_len, uint8_t *dst) {
    int haf = 0;
    if (af == ASPF_WS2_AF_INET) {
        haf = AF_INET;
    } else if (af == ASPF_WS2_AF_INET6) {
        haf = AF_INET6;
    } else {
        return -1;
    }
    if (src == NULL || dst == NULL || src_len == 0u || src_len >= 64u) {
        return 0;
    }
    char tmp[64];
    for (uint32_t i = 0u; i < src_len; ++i) {
        if (src[i] == 0u) {
            return 0;
        }
        tmp[i] = (char)src[i];
    }
    tmp[src_len] = '\0';
    return (int32_t)inet_pton(haf, tmp, dst);
}

int32_t aspf_ws2_inet_ntop(
    int32_t af, const uint8_t *src, uint8_t *dst, uint32_t dst_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    int haf = 0;
    if (af == ASPF_WS2_AF_INET) {
        haf = AF_INET;
    } else if (af == ASPF_WS2_AF_INET6) {
        haf = AF_INET6;
    } else {
        return -1;
    }
    if (src == NULL || dst == NULL || dst_cap == 0u) {
        return -2;
    }
    char tmp[INET6_ADDRSTRLEN];
    memset(tmp, 0, sizeof(tmp));
    if (inet_ntop(haf, src, tmp, (socklen_t)sizeof(tmp)) == NULL) {
        return -2;
    }
    size_t n = strlen(tmp);
    if (out_len != NULL) { *out_len = (uint32_t)n; }
    if (n >= (size_t)dst_cap) {
        return -2;
    }
    memcpy(dst, tmp, n + 1u);
    return 0;
}

int32_t aspf_ws2_gethostname(uint8_t *dst, uint32_t dst_cap, uint32_t *out_len, int32_t *out_errno) {
    ws2_set_err(out_errno, 0);
    if (out_len != NULL) { *out_len = 0u; }
    char tmp[256];
    memset(tmp, 0, sizeof(tmp));
    if (gethostname(tmp, sizeof(tmp) - 1u) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
        return -1;
    }
    tmp[sizeof(tmp) - 1u] = '\0';
    size_t n = strlen(tmp);
    if (out_len != NULL) { *out_len = (uint32_t)n; }
    if (dst == NULL || (size_t)dst_cap <= n) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    memcpy(dst, tmp, n + 1u);
    return 0;
}

static int32_t ws2_eai_to_wsa(int rc) {
    switch (rc) {
        case 0: return 0;
#ifdef EAI_AGAIN
        case EAI_AGAIN: return 11002;
#endif
#ifdef EAI_BADFLAGS
        case EAI_BADFLAGS: return 10022;
#endif
#ifdef EAI_FAIL
        case EAI_FAIL: return 11003;
#endif
#ifdef EAI_FAMILY
        case EAI_FAMILY: return 10047;
#endif
#ifdef EAI_MEMORY
        case EAI_MEMORY: return 8;
#endif
#ifdef EAI_NONAME
        case EAI_NONAME: return 11001;
#endif
#ifdef EAI_SERVICE
        case EAI_SERVICE: return 10109;
#endif
#ifdef EAI_SOCKTYPE
        case EAI_SOCKTYPE: return 10044;
#endif
#ifdef EAI_OVERFLOW
        case EAI_OVERFLOW: return 10014;
#endif
#ifdef EAI_SYSTEM
        case EAI_SYSTEM: return (int32_t)aspf_ws2_errno_to_wsa((int32_t)errno);
#endif
        default: return 11001;
    }
}

static int ws2_copy_cstr(const uint8_t *src, uint32_t len, char *buf, size_t cap) {
    if ((size_t)len >= cap) {
        return 0;
    }
    for (uint32_t i = 0u; i < len; ++i) {
        if (src == NULL || src[i] == 0u) {
            return 0;
        }
        buf[i] = (char)src[i];
    }
    buf[len] = '\0';
    return 1;
}

int32_t aspf_ws2_getaddrinfo(
    const uint8_t *node, uint32_t node_len, int32_t has_node,
    const uint8_t *serv, uint32_t serv_len, int32_t has_serv,
    uint32_t flags, int32_t af, int32_t socktype, int32_t proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    char node_s[512];
    char serv_s[128];
    const char *np = NULL;
    const char *sp = NULL;
    if (has_node != 0) {
        if (!ws2_copy_cstr(node, node_len, node_s, sizeof(node_s))) {
            return 10022;
        }
        np = node_s;
    }
    if (has_serv != 0) {
        if (!ws2_copy_cstr(serv, serv_len, serv_s, sizeof(serv_s))) {
            return 10022;
        }
        sp = serv_s;
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    if ((flags & ASPF_WS2_AI_PASSIVE) != 0u)     { hints.ai_flags |= AI_PASSIVE; }
    if ((flags & ASPF_WS2_AI_CANONNAME) != 0u)   { hints.ai_flags |= AI_CANONNAME; }
    if ((flags & ASPF_WS2_AI_NUMERICHOST) != 0u) { hints.ai_flags |= AI_NUMERICHOST; }
    if ((flags & ASPF_WS2_AI_NUMERICSERV) != 0u) { hints.ai_flags |= AI_NUMERICSERV; }
    if ((flags & ASPF_WS2_AI_ALL) != 0u)         { hints.ai_flags |= AI_ALL; }
    if ((flags & ASPF_WS2_AI_ADDRCONFIG) != 0u)  { hints.ai_flags |= AI_ADDRCONFIG; }
    if ((flags & ASPF_WS2_AI_V4MAPPED) != 0u)    { hints.ai_flags |= AI_V4MAPPED; }

    if (af == 0) {
        hints.ai_family = AF_UNSPEC;
    } else if (af == ASPF_WS2_AF_INET) {
        hints.ai_family = AF_INET;
    } else if (af == ASPF_WS2_AF_INET6) {
        hints.ai_family = AF_INET6;
    } else {
        return 10047;
    }
    if (socktype == 0) {
        hints.ai_socktype = 0;
    } else if (socktype == ASPF_WS2_SOCK_STREAM) {
        hints.ai_socktype = SOCK_STREAM;
    } else if (socktype == ASPF_WS2_SOCK_DGRAM) {
        hints.ai_socktype = SOCK_DGRAM;
    } else {
        return 10044;
    }
    hints.ai_protocol = (int)proto;

    struct addrinfo *res = NULL;
    int rc = getaddrinfo(np, sp, &hints, &res);
    if (rc != 0) {
        return ws2_eai_to_wsa(rc);
    }
    uint32_t count = 0u;
    size_t needed = 4u;
    for (struct addrinfo *it = res; it != NULL; it = it->ai_next) {
        if (it->ai_addr == NULL || (it->ai_family != AF_INET && it->ai_family != AF_INET6)) {
            continue;
        }
        size_t sl = (size_t)it->ai_addrlen;
        size_t cl = (it->ai_canonname != NULL) ? strlen(it->ai_canonname) : 0u;
        size_t rec = 16u + sl + 4u + cl;
        if (needed > UINT32_MAX - rec) {
            freeaddrinfo(res);
            return 8;
        }
        needed += rec;
        count += 1u;
    }
    if (count == 0u) {
        freeaddrinfo(res);
        return 11001;
    }
    if (out_len != NULL) { *out_len = (uint32_t)needed; }
    if (out_buf == NULL || (size_t)out_cap < needed) {
        freeaddrinfo(res);
        return -2;
    }
    memcpy(out_buf, &count, 4u);
    size_t pos = 4u;
    for (struct addrinfo *it = res; it != NULL; it = it->ai_next) {
        if (it->ai_addr == NULL || (it->ai_family != AF_INET && it->ai_family != AF_INET6)) {
            continue;
        }
        int32_t wfam = (it->ai_family == AF_INET) ? 2 : 23;
        int32_t wst = (int32_t)it->ai_socktype;
        int32_t wpr = (int32_t)it->ai_protocol;
        uint32_t sl = (uint32_t)it->ai_addrlen;
        uint32_t cl = (it->ai_canonname != NULL) ? (uint32_t)strlen(it->ai_canonname) : 0u;
        memcpy(out_buf + pos, &wfam, 4u); pos += 4u;
        memcpy(out_buf + pos, &wst, 4u);  pos += 4u;
        memcpy(out_buf + pos, &wpr, 4u);  pos += 4u;
        memcpy(out_buf + pos, &sl, 4u);   pos += 4u;
        memcpy(out_buf + pos, it->ai_addr, sl); pos += sl;
        memcpy(out_buf + pos, &cl, 4u);   pos += 4u;
        if (cl > 0u) {
            memcpy(out_buf + pos, it->ai_canonname, cl);
            pos += cl;
        }
    }
    freeaddrinfo(res);
    return 0;
}

int32_t aspf_ws2_getnameinfo(
    const uint8_t *addr, uint32_t addr_len,
    uint8_t *host_buf, uint32_t host_cap, uint32_t *out_host_len, int32_t want_host,
    uint8_t *serv_buf, uint32_t serv_cap, uint32_t *out_serv_len, int32_t want_serv,
    uint32_t flags
) {
    if (out_host_len != NULL) { *out_host_len = 0u; }
    if (out_serv_len != NULL) { *out_serv_len = 0u; }
    struct sockaddr_storage ss;
    socklen_t sl = 0;
    int aerr = ws2_read_sockaddr(addr, addr_len, &ss, &sl);
    if (aerr != 0) {
        return (int32_t)aspf_ws2_errno_to_wsa(aerr);
    }
    int hflags = 0;
    if ((flags & ASPF_WS2_NI_NOFQDN) != 0u)      { hflags |= NI_NOFQDN; }
    if ((flags & ASPF_WS2_NI_NUMERICHOST) != 0u) { hflags |= NI_NUMERICHOST; }
    if ((flags & ASPF_WS2_NI_NAMEREQD) != 0u)    { hflags |= NI_NAMEREQD; }
    if ((flags & ASPF_WS2_NI_NUMERICSERV) != 0u) { hflags |= NI_NUMERICSERV; }
    if ((flags & ASPF_WS2_NI_DGRAM) != 0u)       { hflags |= NI_DGRAM; }
    char htmp[NI_MAXHOST];
    char stmp[NI_MAXSERV];
    memset(htmp, 0, sizeof(htmp));
    memset(stmp, 0, sizeof(stmp));
    int rc = getnameinfo(
        (const struct sockaddr *)&ss, sl,
        (want_host != 0) ? htmp : NULL, (want_host != 0) ? (socklen_t)sizeof(htmp) : 0,
        (want_serv != 0) ? stmp : NULL, (want_serv != 0) ? (socklen_t)sizeof(stmp) : 0,
        hflags
    );
    if (rc != 0) {
        return ws2_eai_to_wsa(rc);
    }
    if (want_host != 0) {
        size_t hl = strlen(htmp);
        if (out_host_len != NULL) { *out_host_len = (uint32_t)hl; }
        if (host_buf == NULL || (size_t)host_cap <= hl) {
            return 10014;
        }
        memcpy(host_buf, htmp, hl + 1u);
    }
    if (want_serv != 0) {
        size_t svl = strlen(stmp);
        if (out_serv_len != NULL) { *out_serv_len = (uint32_t)svl; }
        if (serv_buf == NULL || (size_t)serv_cap <= svl) {
            return 10014;
        }
        memcpy(serv_buf, stmp, svl + 1u);
    }
    return 0;
}

static int32_t ws2_pack_protoent(const struct protoent *pe, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) {
    if (pe == NULL || pe->p_name == NULL) {
        return -1;
    }
    size_t nlen = strlen(pe->p_name);
    uint32_t acount = 0u;
    size_t needed = 4u + 4u + nlen + 4u;
    if (pe->p_aliases != NULL) {
        while (pe->p_aliases[acount] != NULL && acount < 32u) {
            size_t al = strlen(pe->p_aliases[acount]);
            needed += 4u + al;
            acount += 1u;
        }
    }
    if (out_len != NULL) { *out_len = (uint32_t)needed; }
    if (out_buf == NULL || (size_t)out_cap < needed) {
        return -1;
    }
    size_t pos = 0u;
    int32_t pnum = (int32_t)pe->p_proto;
    uint32_t nl = (uint32_t)nlen;
    memcpy(out_buf + pos, &pnum, 4u); pos += 4u;
    memcpy(out_buf + pos, &nl, 4u);   pos += 4u;
    memcpy(out_buf + pos, pe->p_name, nl); pos += nl;
    memcpy(out_buf + pos, &acount, 4u); pos += 4u;
    for (uint32_t i = 0u; i < acount; ++i) {
        uint32_t al = (uint32_t)strlen(pe->p_aliases[i]);
        memcpy(out_buf + pos, &al, 4u); pos += 4u;
        memcpy(out_buf + pos, pe->p_aliases[i], al); pos += al;
    }
    return 0;
}

static int32_t ws2_pack_servent(const struct servent *se, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) {
    if (se == NULL || se->s_name == NULL || se->s_proto == NULL) {
        return -1;
    }
    size_t nlen = strlen(se->s_name);
    size_t plen = strlen(se->s_proto);
    uint32_t acount = 0u;
    size_t needed = 4u + 4u + nlen + 4u + plen + 4u;
    if (se->s_aliases != NULL) {
        while (se->s_aliases[acount] != NULL && acount < 32u) {
            size_t al = strlen(se->s_aliases[acount]);
            needed += 4u + al;
            acount += 1u;
        }
    }
    if (out_len != NULL) { *out_len = (uint32_t)needed; }
    if (out_buf == NULL || (size_t)out_cap < needed) {
        return -1;
    }
    size_t pos = 0u;
    int32_t port = (int32_t)se->s_port;
    uint32_t nl = (uint32_t)nlen;
    uint32_t pl = (uint32_t)plen;
    memcpy(out_buf + pos, &port, 4u); pos += 4u;
    memcpy(out_buf + pos, &nl, 4u);   pos += 4u;
    memcpy(out_buf + pos, se->s_name, nl); pos += nl;
    memcpy(out_buf + pos, &pl, 4u);   pos += 4u;
    memcpy(out_buf + pos, se->s_proto, pl); pos += pl;
    memcpy(out_buf + pos, &acount, 4u); pos += 4u;
    for (uint32_t i = 0u; i < acount; ++i) {
        uint32_t al = (uint32_t)strlen(se->s_aliases[i]);
        memcpy(out_buf + pos, &al, 4u); pos += 4u;
        memcpy(out_buf + pos, se->s_aliases[i], al); pos += al;
    }
    return 0;
}

int32_t aspf_ws2_getprotobyname(
    const uint8_t *name, uint32_t name_len, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    char tmp[128];
    if (!ws2_copy_cstr(name, name_len, tmp, sizeof(tmp))) {
        return -1;
    }
    pthread_mutex_lock(&g_netdb_mu);
    int32_t rc = ws2_pack_protoent(getprotobyname(tmp), out_buf, out_cap, out_len);
    pthread_mutex_unlock(&g_netdb_mu);
    return rc;
}

int32_t aspf_ws2_getprotobynumber(
    int32_t number, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    pthread_mutex_lock(&g_netdb_mu);
    int32_t rc = ws2_pack_protoent(getprotobynumber((int)number), out_buf, out_cap, out_len);
    pthread_mutex_unlock(&g_netdb_mu);
    return rc;
}

int32_t aspf_ws2_getservbyname(
    const uint8_t *name, uint32_t name_len,
    const uint8_t *proto, uint32_t proto_len, int32_t has_proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    char ns[128];
    char ps[64];
    const char *pp = NULL;
    if (!ws2_copy_cstr(name, name_len, ns, sizeof(ns))) {
        return -1;
    }
    if (has_proto != 0) {
        if (!ws2_copy_cstr(proto, proto_len, ps, sizeof(ps))) {
            return -1;
        }
        pp = ps;
    }
    pthread_mutex_lock(&g_netdb_mu);
    int32_t rc = ws2_pack_servent(getservbyname(ns, pp), out_buf, out_cap, out_len);
    pthread_mutex_unlock(&g_netdb_mu);
    return rc;
}

int32_t aspf_ws2_getservbyport(
    int32_t port_be,
    const uint8_t *proto, uint32_t proto_len, int32_t has_proto,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    if (out_len != NULL) { *out_len = 0u; }
    char ps[64];
    const char *pp = NULL;
    if (has_proto != 0) {
        if (!ws2_copy_cstr(proto, proto_len, ps, sizeof(ps))) {
            return -1;
        }
        pp = ps;
    }
    pthread_mutex_lock(&g_netdb_mu);
    int32_t rc = ws2_pack_servent(getservbyport((int)port_be, pp), out_buf, out_cap, out_len);
    pthread_mutex_unlock(&g_netdb_mu);
    return rc;
}

void aspf_ws2_sleep_ms(uint32_t ms) {
    struct timespec ts;
    ts.tv_sec = (time_t)(ms / 1000u);
    ts.tv_nsec = (long)(ms % 1000u) * 1000000L;
    (void)nanosleep(&ts, NULL);
}

#else /* !__APPLE__ */

uint64_t aspf_ws2_socket(int32_t af, int32_t type, int32_t proto, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return 0u;
}
int32_t aspf_ws2_close(uint64_t sock, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_bind(uint64_t sock, const uint8_t *addr, uint32_t addr_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_getsockname(uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_getsockopt(uint64_t sock, int32_t level, int32_t opt, uint8_t *out_val, uint32_t *inout_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_setsockopt(uint64_t sock, int32_t level, int32_t opt, const uint8_t *val, uint32_t val_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_set_keepalive(uint64_t sock, uint32_t onoff, uint32_t time_ms, uint32_t interval_ms, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_sendmsg(
    uint64_t sock, const uint8_t *addr, uint32_t addr_len,
    const uint8_t *data, uint32_t data_len, const uint8_t *ctrl, uint32_t ctrl_len,
    uint32_t flags, int32_t blocking, uint32_t *out_sent, int32_t *out_errno
) {
    if (out_sent != NULL) { *out_sent = 0u; }
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_recvmsg(
    uint64_t sock, uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t flags, int32_t want_ctrl, int32_t blocking, uint32_t *out_flags, int32_t *out_errno
) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
uint64_t aspf_ws2_async_recvmsg_start(
    uint64_t sock, uint32_t flags, uint32_t data_cap, uint32_t name_cap,
    int32_t want_ctrl, uint64_t signal_slot_va, int32_t *out_errno
) {
    ws2_set_err(out_errno, ENOTSUP);
    return 0u;
}
int32_t aspf_ws2_async_wait(
    uint64_t op_handle, int32_t timeout_ms,
    uint8_t *out_data, uint32_t data_cap, uint32_t *out_data_len,
    uint8_t *out_name, uint32_t name_cap, uint32_t *out_name_len,
    uint8_t *out_ctrl, uint32_t ctrl_cap, uint32_t *out_ctrl_len,
    uint32_t *out_flags, int32_t *out_errno
) {
    ws2_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_async_cancel_and_free(uint64_t op_handle, int32_t suppress_signal) {
    return 0;
}
int32_t aspf_ws2_listen(uint64_t sock, int32_t backlog, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
uint64_t aspf_ws2_accept(uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t blocking, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return 0u;
}
int32_t aspf_ws2_connect(uint64_t sock, const uint8_t *addr, uint32_t addr_len, int32_t blocking, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_getpeername(uint64_t sock, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_shutdown(uint64_t sock, int32_t how, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_set_nonblocking(uint64_t sock, int32_t nonblocking, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_is_nonblocking(uint64_t sock) { return 0; }
int32_t aspf_ws2_ioctl_u32(uint64_t sock, int32_t cmd, uint32_t *out_val, int32_t *out_errno) {
    if (out_val != NULL) { *out_val = 0u; } ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_set_udp_bool_opt(uint64_t sock, int32_t opt, int32_t enabled, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_get_udp_bool_opt(uint64_t sock, int32_t opt, int32_t *out_enabled, int32_t *out_errno) {
    if (out_enabled != NULL) { *out_enabled = 0; } ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_get_local_addresses(int32_t af, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len, int32_t *out_errno) {
    if (out_len != NULL) { *out_len = 0u; } ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_route_query(const uint8_t *dst_addr, uint32_t dst_len, uint8_t *out_addr, uint32_t *inout_len, int32_t *out_errno) {
    if (inout_len != NULL) { *inout_len = 0u; } ws2_set_err(out_errno, ENOTSUP); return -1;
}
uint64_t aspf_ws2_dup(uint64_t sock, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return 0u;
}
uint32_t aspf_ws2_current_pid(void) { return 0u; }
int32_t aspf_ws2_poll(const uint64_t *socks, const uint32_t *events, uint32_t *out_revents, uint32_t count, int32_t timeout_ms, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_socket_flags(uint64_t sock, int32_t *out_listening, int32_t *out_connecting) { return -1; }
void aspf_ws2_clear_connecting(uint64_t sock) {}
uint64_t aspf_ws2_vm_alloc_rw(uint64_t min_len, uint64_t *out_len) {
    if (out_len != NULL) { *out_len = 0u; } return 0u;
}
void aspf_ws2_vm_free_rw(uint64_t addr, uint64_t len) {}
int32_t aspf_ws2_inet_pton(int32_t af, const uint8_t *src, uint32_t src_len, uint8_t *dst) { return -1; }
int32_t aspf_ws2_inet_ntop(int32_t af, const uint8_t *src, uint8_t *dst, uint32_t dst_cap, uint32_t *out_len) { return -1; }
int32_t aspf_ws2_gethostname(uint8_t *dst, uint32_t dst_cap, uint32_t *out_len, int32_t *out_errno) {
    ws2_set_err(out_errno, ENOTSUP); return -1;
}
int32_t aspf_ws2_getaddrinfo(const uint8_t *node, uint32_t node_len, int32_t has_node, const uint8_t *serv, uint32_t serv_len, int32_t has_serv, uint32_t flags, int32_t af, int32_t socktype, int32_t proto, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) {
    return 10045;
}
int32_t aspf_ws2_getnameinfo(const uint8_t *addr, uint32_t addr_len, uint8_t *host_buf, uint32_t host_cap, uint32_t *out_host_len, int32_t want_host, uint8_t *serv_buf, uint32_t serv_cap, uint32_t *out_serv_len, int32_t want_serv, uint32_t flags) {
    return 10045;
}
int32_t aspf_ws2_getprotobyname(const uint8_t *name, uint32_t name_len, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) { return -1; }
int32_t aspf_ws2_getprotobynumber(int32_t number, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) { return -1; }
int32_t aspf_ws2_getservbyname(const uint8_t *name, uint32_t name_len, const uint8_t *proto, uint32_t proto_len, int32_t has_proto, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) { return -1; }
int32_t aspf_ws2_getservbyport(int32_t port_be, const uint8_t *proto, uint32_t proto_len, int32_t has_proto, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) { return -1; }
void aspf_ws2_sleep_ms(uint32_t ms) {}

#endif /* __APPLE__ */
