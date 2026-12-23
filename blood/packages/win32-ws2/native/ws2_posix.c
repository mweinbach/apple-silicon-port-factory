#ifdef __APPLE__
#define __APPLE_USE_RFC_3542 1
#define _DARWIN_C_SOURCE 1
#endif

#include "ws2_posix.h"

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

#include <fcntl.h>
#include <limits.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define WS2_FREE_END UINT32_MAX
#define WS2_MAX_SLOTS 0x3FFFFFFEu
#define WS2_MAX_GEN   0x7FFFFFFEu
#define WS2_TAG_OP    (1ULL << 63)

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

typedef struct {
    void *ptr;
    uint32_t gen;
    uint32_t next_free;
} ws2_slot_t;

typedef struct {
    ws2_slot_t *slots;
    size_t cap;
    uint32_t free_head;
    uint64_t tag;
} ws2_tbl_t;

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs;   /* protected by g_tbl_mu */
    uint8_t closed;  /* protected by mu */
    int fd;
    int wake_r;
    int wake_w;
    int socktype;
} ws2_sock_t;

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    pthread_t tid;
    uint32_t refs;   /* protected by g_tbl_mu */
    uint8_t started;
    uint8_t done;
    uint8_t canceled;
    uint8_t suppress_signal;
    ws2_sock_t *sock;
    int wake_r;
    int wake_w;
    uint32_t req_flags;
    int32_t want_ctrl;
    uint64_t signal_slot_va;
    uint8_t *data;
    uint32_t data_cap;
    uint32_t data_len;
    uint8_t name[ASPF_WS2_MAX_NAME_CAP];
    uint32_t name_cap;
    uint32_t name_len;
    uint8_t ctrl[ASPF_WS2_MAX_CTRL_CAP];
    uint32_t ctrl_len;
    uint32_t out_flags;
    int32_t out_errno;
} ws2_op_t;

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
            case ASPF_WS2_SO_KEEPALIVE: *out_opt = SO_KEEPALIVE; return 1;
            case ASPF_WS2_SO_REUSEADDR: *out_opt = SO_REUSEADDR; return 1;
            case ASPF_WS2_SO_RCVBUF:    *out_opt = SO_RCVBUF; return 1;
            case ASPF_WS2_SO_SNDBUF:    *out_opt = SO_SNDBUF; return 1;
            case ASPF_WS2_SO_BROADCAST: *out_opt = SO_BROADCAST; return 1;
            case ASPF_WS2_SO_ERROR:     if (is_set) { return 0; } *out_opt = SO_ERROR; return 1;
            case ASPF_WS2_SO_TYPE:      if (is_set) { return 0; } *out_opt = SO_TYPE; return 1;
            default: return 0;
        }
    }
    if (level == ASPF_WS2_LVL_IP) {
        *out_lvl = IPPROTO_IP;
        if (opt == ASPF_WS2_IP_PKTINFO) { *out_opt = IP_PKTINFO; return 1; }
        if (opt == ASPF_WS2_IP_TTL)     { *out_opt = IP_TTL; return 1; }
        return 0;
    }
    if (level == ASPF_WS2_LVL_IPV6) {
        *out_lvl = IPPROTO_IPV6;
        if (opt == ASPF_WS2_IPV6_V6ONLY)  { *out_opt = IPV6_V6ONLY; return 1; }
        if (opt == ASPF_WS2_IPV6_PKTINFO) { *out_opt = IPV6_RECVPKTINFO; return 1; }
        return 0;
    }
    if (level == ASPF_WS2_LVL_TCP) {
        *out_lvl = IPPROTO_TCP;
        if (opt == ASPF_WS2_TCP_NODELAY)   { *out_opt = TCP_NODELAY; return 1; }
        if (opt == ASPF_WS2_TCP_KEEPALIVE) { *out_opt = TCP_KEEPALIVE; return 1; }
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
    sock->socktype = host_type;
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
    int hlvl = 0;
    int hopt = 0;
    if (!ws2_translate_opt(level, opt, 0, &hlvl, &hopt)) {
        ws2_set_err(out_errno, ENOPROTOOPT);
        return -1;
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int64_t aligned_buf[8];
    memset(aligned_buf, 0, sizeof(aligned_buf));
    uint32_t cap = *inout_len;
    socklen_t sl = (cap > sizeof(aligned_buf)) ? (socklen_t)sizeof(aligned_buf) : (socklen_t)cap;
    int32_t ret = -1;
    if (getsockopt(sock->fd, hlvl, hopt, aligned_buf, &sl) != 0) {
        ws2_set_err(out_errno, (int32_t)errno);
    } else {
        if (opt == ASPF_WS2_SO_ERROR && sl == (socklen_t)sizeof(int)) {
            int so_err = 0;
            memcpy(&so_err, aligned_buf, sizeof(so_err));
            uint32_t wsa_err = aspf_ws2_errno_to_wsa((int32_t)so_err);
            memcpy(aligned_buf, &wsa_err, sizeof(wsa_err));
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
    int hlvl = 0;
    int hopt = 0;
    if (!ws2_translate_opt(level, opt, 1, &hlvl, &hopt)) {
        ws2_set_err(out_errno, ENOPROTOOPT);
        return -1;
    }
    if (val_len > 0u && val == NULL) {
        ws2_set_err(out_errno, EFAULT);
        return -1;
    }
    int64_t aligned_buf[8];
    if (val_len > sizeof(aligned_buf)) {
        ws2_set_err(out_errno, EINVAL);
        return -1;
    }
    memset(aligned_buf, 0, sizeof(aligned_buf));
    if (val_len > 0u) {
        memcpy(aligned_buf, val, val_len);
    }
    ws2_sock_t *sock = ws2_sock_acquire(sock_handle);
    if (sock == NULL) {
        ws2_set_err(out_errno, ENOTSOCK);
        return -1;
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
        if (ws2_sock_is_closed(sock)) {
            ws2_set_err(out_errno, ECANCELED);
            break;
        }
        struct pollfd pfds[2];
        pfds[0].fd = sock->fd;     pfds[0].events = POLLOUT; pfds[0].revents = 0;
        pfds[1].fd = sock->wake_r; pfds[1].events = POLLIN;  pfds[1].revents = 0;
        int pr = poll(pfds, 2u, -1);
        if (pr < 0 && errno != EINTR) {
            ws2_set_err(out_errno, (int32_t)errno);
            break;
        }
        if (pr > 0 && pfds[1].revents != 0) {
            ws2_set_err(out_errno, ECANCELED);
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
        for (;;) {
            if (ws2_recv_once(
                sock, out_data, data_cap, &dlen, out_name, name_cap, &nlen,
                out_ctrl, ctrl_cap, &clen, flags, want_ctrl, &ofl, &rerr
            ) == 0) {
                break;
            }
            if (rerr == EINTR) {
                continue;
            }
            if (blocking == 0 || !aspf_ws2_errno_is_wouldblock(rerr)) {
                break;
            }
            if (ws2_sock_is_closed(sock)) {
                rerr = ECANCELED;
                break;
            }
            struct pollfd pfds[2];
            pfds[0].fd = sock->fd;     pfds[0].events = POLLIN; pfds[0].revents = 0;
            pfds[1].fd = sock->wake_r; pfds[1].events = POLLIN; pfds[1].revents = 0;
            int pr = poll(pfds, 2u, -1);
            if (pr < 0 && errno != EINTR) {
                rerr = (int32_t)errno;
                break;
            }
            if (pr > 0 && pfds[1].revents != 0) {
                rerr = ECANCELED;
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

#endif /* __APPLE__ */
