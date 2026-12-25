/* SPDX-License-Identifier: Apache-2.0 OR MIT */
/* Clean-room MIT/Apache-2.0 Apple kqueue event-select reactor and async
 * AcceptEx / ConnectEx / TransmitFile helpers for win32_ws2 (macOS & iOS).
 * Zero foreign-thread Blood re-entry and zero extra Apple frameworks. */
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "ws2_internal.h"

#include <errno.h>
#include <stddef.h>
#include <stdint.h>

#ifndef ENOTSUP
#define ENOTSUP 45
#endif

#if defined(__APPLE__)

#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#define WS2_REACTOR_WAKE_IDENT 1u
#define WS2_REACTOR_LOW_MARK   2ULL
#define WS2_REACTOR_LOW_MASK   3ULL
#define WS2_MAX_ASYNC_SEND     (64u * 1024u * 1024u)

/* -------------------------------------------------------------------------
 * Socket bound-state query, AcceptEx fd adoption, and TransmitFile flags
 * ------------------------------------------------------------------------- */

int32_t aspf_ws2_is_bound(uint64_t sock_handle) {
    ws2_sock_t *sock = aspf_ws2_int_sock_acquire(sock_handle);
    if (sock == NULL) {
        return 0;
    }
    pthread_mutex_lock(&sock->mu);
    int32_t b = (int32_t)sock->bound;
    pthread_mutex_unlock(&sock->mu);
    aspf_ws2_int_sock_unref(sock);
    return b;
}

static int32_t ws2_adopt_fd_into(
    ws2_sock_t *s_listen,
    ws2_sock_t *s_accept,
    int cfd,
    int32_t *out_errno
) {
    int one = 1;
    if (aspf_ws2_int_fd_setup(cfd) != 0
        || setsockopt(cfd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one)) != 0) {
        int saved = errno;
        (void)close(cfd);
        aspf_ws2_int_set_err(out_errno, (int32_t)saved);
        return -1;
    }
    uint8_t inherit_nb = 0u;
    int listen_af = 0;
    int listen_type = 0;
    int listen_proto = 0;
    if (s_listen != NULL) {
        pthread_mutex_lock(&s_listen->mu);
        inherit_nb = s_listen->nonblocking;
        listen_af = s_listen->af;
        listen_type = s_listen->socktype;
        listen_proto = s_listen->proto;
        pthread_mutex_unlock(&s_listen->mu);
    }
    pthread_mutex_lock(&s_accept->mu);
    if (s_accept->closed != 0u || s_accept->fd < 0) {
        pthread_mutex_unlock(&s_accept->mu);
        (void)close(cfd);
        aspf_ws2_int_set_err(out_errno, ECANCELED);
        return -1;
    }
    int target_fd = s_accept->fd;
    if (cfd != target_fd) {
        int drc = 0;
        do {
            drc = dup2(cfd, target_fd);
        } while (drc < 0 && errno == EINTR);
        if (drc < 0) {
            int saved = errno;
            pthread_mutex_unlock(&s_accept->mu);
            (void)close(cfd);
            aspf_ws2_int_set_err(out_errno, (int32_t)saved);
            return -1;
        }
        (void)close(cfd);
        /* POSIX dup2 clears FD_CLOEXEC on target_fd; re-apply it. */
        (void)aspf_ws2_int_fd_setup(target_fd);
    }
    if (s_listen != NULL) {
        s_accept->nonblocking = inherit_nb;
        s_accept->af = listen_af;
        s_accept->socktype = listen_type;
        s_accept->proto = listen_proto;
    }
    s_accept->bound = 1u;
    s_accept->connected = 1u;
    s_accept->listening = 0u;
    s_accept->connecting = 0u;
    pthread_mutex_unlock(&s_accept->mu);
    return 0;
}

int32_t aspf_ws2_adopt_accepted(
    uint64_t s_listen_h,
    uint64_t s_accept_h,
    uint64_t accepted_sock_h,
    int32_t *out_errno
) {
    aspf_ws2_int_set_err(out_errno, 0);
    ws2_sock_t *acc = aspf_ws2_int_sock_detach(accepted_sock_h);
    if (acc == NULL) {
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    ws2_sock_t *sl = aspf_ws2_int_sock_acquire(s_listen_h);
    ws2_sock_t *sa = aspf_ws2_int_sock_acquire(s_accept_h);
    if (sl == NULL || sa == NULL) {
        aspf_ws2_int_sock_unref(sl);
        aspf_ws2_int_sock_unref(sa);
        aspf_ws2_int_sock_unref(acc);
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    pthread_mutex_lock(&acc->mu);
    int cfd = acc->fd;
    acc->fd = -1;
    acc->closed = 1u;
    pthread_mutex_unlock(&acc->mu);
    aspf_ws2_int_sock_unref(acc);
    if (cfd < 0) {
        aspf_ws2_int_sock_unref(sl);
        aspf_ws2_int_sock_unref(sa);
        aspf_ws2_int_set_err(out_errno, EBADF);
        return -1;
    }
    int32_t rc = ws2_adopt_fd_into(sl, sa, cfd, out_errno);
    aspf_ws2_int_sock_unref(sl);
    aspf_ws2_int_sock_unref(sa);
    return rc;
}

static int32_t ws2_apply_tf_flags_sock(ws2_sock_t *sock, uint32_t flags, int32_t *out_errno) {
    if ((flags & (ASPF_WS2_TF_DISCONNECT | ASPF_WS2_TF_REUSE_SOCKET)) == 0u) {
        return 0;
    }
    pthread_mutex_lock(&sock->mu);
    if (sock->closed != 0u || sock->fd < 0) {
        pthread_mutex_unlock(&sock->mu);
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int cur_fd = sock->fd;
    int af = sock->af;
    int stype = sock->socktype;
    int proto = sock->proto;
    pthread_mutex_unlock(&sock->mu);

    (void)shutdown(cur_fd, SHUT_RDWR);
    if ((flags & ASPF_WS2_TF_REUSE_SOCKET) == 0u) {
        pthread_mutex_lock(&sock->mu);
        sock->connected = 0u;
        sock->connecting = 0u;
        pthread_mutex_unlock(&sock->mu);
        return 0;
    }
    int nfd = socket(af, stype, proto);
    if (nfd < 0) {
        aspf_ws2_int_set_err(out_errno, (int32_t)errno);
        return -1;
    }
    int one = 1;
    if (aspf_ws2_int_fd_setup(nfd) != 0
        || setsockopt(nfd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one)) != 0) {
        int saved = errno;
        (void)close(nfd);
        aspf_ws2_int_set_err(out_errno, (int32_t)saved);
        return -1;
    }
    pthread_mutex_lock(&sock->mu);
    if (sock->closed != 0u || sock->fd < 0) {
        pthread_mutex_unlock(&sock->mu);
        (void)close(nfd);
        aspf_ws2_int_set_err(out_errno, ECANCELED);
        return -1;
    }
    if (nfd != sock->fd) {
        int drc = 0;
        do {
            drc = dup2(nfd, sock->fd);
        } while (drc < 0 && errno == EINTR);
        if (drc < 0) {
            int saved = errno;
            pthread_mutex_unlock(&sock->mu);
            (void)close(nfd);
            aspf_ws2_int_set_err(out_errno, (int32_t)saved);
            return -1;
        }
        (void)close(nfd);
        (void)aspf_ws2_int_fd_setup(sock->fd);
    }
    sock->bound = 0u;
    sock->connected = 0u;
    sock->listening = 0u;
    sock->connecting = 0u;
    pthread_mutex_unlock(&sock->mu);
    return 0;
}

int32_t aspf_ws2_apply_transmit_flags(uint64_t sock_handle, uint32_t flags, int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, 0);
    ws2_sock_t *sock = aspf_ws2_int_sock_acquire(sock_handle);
    if (sock == NULL) {
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    int32_t rc = ws2_apply_tf_flags_sock(sock, flags, out_errno);
    aspf_ws2_int_sock_unref(sock);
    return rc;
}

/* -------------------------------------------------------------------------
 * Pure-C async AcceptEx and ConnectEx/TransmitFile workers
 * ------------------------------------------------------------------------- */

static int ws2_op_is_canceled(ws2_op_t *op) {
    pthread_mutex_lock(&op->mu);
    int c = (int)op->canceled;
    pthread_mutex_unlock(&op->mu);
    if (c != 0 || aspf_ws2_int_sock_is_closed(op->sock)) {
        return 1;
    }
    if (op->secondary_sock != NULL && aspf_ws2_int_sock_is_closed(op->secondary_sock)) {
        return 1;
    }
    return 0;
}

static void ws2_op_finish(
    ws2_op_t *op,
    uint32_t dlen,
    uint32_t nlen,
    uint32_t clen,
    int32_t rerr
) {
    pthread_mutex_lock(&op->mu);
    op->data_len = dlen;
    op->name_len = nlen;
    op->ctrl_len = clen;
    op->out_flags = 0u;
    op->out_errno = rerr;
    op->done = 1u;
    if (op->suppress_signal == 0u
        && op->signal_slot_va != 0u
        && (op->signal_slot_va & 3u) == 0u) {
        aspf_ws2_int_event_signal_slot((_Atomic uint32_t *)(uintptr_t)op->signal_slot_va);
    }
    (void)pthread_cond_broadcast(&op->cv);
    pthread_mutex_unlock(&op->mu);
}

static void *ws2_async_accept_worker(void *arg) {
    ws2_op_t *op = (ws2_op_t *)arg;
    ws2_sock_t *sl = op->sock;
    ws2_sock_t *sa = op->secondary_sock;
    uint32_t dlen = 0u;
    uint32_t nlen = 0u;
    uint32_t clen = 0u;
    int32_t rerr = 0;

    int cfd = -1;
    struct sockaddr_storage peer_ss;
    socklen_t peer_sl = 0;
    for (;;) {
        if (ws2_op_is_canceled(op)) {
            rerr = ECANCELED;
            break;
        }
        memset(&peer_ss, 0, sizeof(peer_ss));
        peer_sl = (socklen_t)sizeof(peer_ss);
        cfd = accept(sl->fd, (struct sockaddr *)&peer_ss, &peer_sl);
        if (cfd >= 0) {
            break;
        }
        int saved = errno;
        if (saved == EINTR) {
            continue;
        }
        if (!aspf_ws2_errno_is_wouldblock((int32_t)saved)) {
            rerr = (int32_t)saved;
            break;
        }
        struct pollfd pfds[4];
        pfds[0].fd = sl->fd;     pfds[0].events = POLLIN; pfds[0].revents = 0;
        pfds[1].fd = sl->wake_r; pfds[1].events = POLLIN; pfds[1].revents = 0;
        pfds[2].fd = sa->wake_r; pfds[2].events = POLLIN; pfds[2].revents = 0;
        pfds[3].fd = op->wake_r; pfds[3].events = POLLIN; pfds[3].revents = 0;
        int pr = poll(pfds, 4u, -1);
        if (pr < 0 && errno != EINTR) {
            rerr = (int32_t)errno;
            break;
        }
        if (pr > 0 && (pfds[1].revents != 0 || pfds[2].revents != 0 || pfds[3].revents != 0)) {
            rerr = ECANCELED;
            break;
        }
    }

    if (rerr == 0 && cfd >= 0) {
        if (ws2_adopt_fd_into(sl, sa, cfd, &rerr) == 0) {
            struct sockaddr_storage loc_ss;
            memset(&loc_ss, 0, sizeof(loc_ss));
            socklen_t loc_sl = (socklen_t)sizeof(loc_ss);
            if (getsockname(sa->fd, (struct sockaddr *)&loc_ss, &loc_sl) == 0 && loc_sl > 0) {
                uint32_t lc = (uint32_t)loc_sl;
                if (lc > ASPF_WS2_MAX_NAME_CAP) { lc = ASPF_WS2_MAX_NAME_CAP; }
                memcpy(op->ctrl, &loc_ss, lc);
                clen = lc;
            }
            if (peer_sl > 0) {
                uint32_t pc = (uint32_t)peer_sl;
                if (pc > ASPF_WS2_MAX_NAME_CAP) { pc = ASPF_WS2_MAX_NAME_CAP; }
                memcpy(op->name, &peer_ss, pc);
                nlen = pc;
            }
            if (op->data_cap > 0u) {
                for (;;) {
                    if (ws2_op_is_canceled(op)) {
                        rerr = ECANCELED;
                        break;
                    }
                    ssize_t got = recv(sa->fd, op->data, (size_t)op->data_cap, 0);
                    if (got >= 0) {
                        dlen = (uint32_t)got;
                        break;
                    }
                    int saved = errno;
                    if (saved == EINTR) {
                        continue;
                    }
                    if (!aspf_ws2_errno_is_wouldblock((int32_t)saved)) {
                        rerr = (int32_t)saved;
                        break;
                    }
                    struct pollfd pfds[4];
                    pfds[0].fd = sa->fd;     pfds[0].events = POLLIN; pfds[0].revents = 0;
                    pfds[1].fd = sl->wake_r; pfds[1].events = POLLIN; pfds[1].revents = 0;
                    pfds[2].fd = sa->wake_r; pfds[2].events = POLLIN; pfds[2].revents = 0;
                    pfds[3].fd = op->wake_r; pfds[3].events = POLLIN; pfds[3].revents = 0;
                    int pr = poll(pfds, 4u, -1);
                    if (pr < 0 && errno != EINTR) {
                        rerr = (int32_t)errno;
                        break;
                    }
                    if (pr > 0 && (pfds[1].revents != 0 || pfds[2].revents != 0 || pfds[3].revents != 0)) {
                        rerr = ECANCELED;
                        break;
                    }
                }
            }
        }
    }

    ws2_op_finish(op, dlen, nlen, clen, rerr);
    return NULL;
}

uint64_t aspf_ws2_async_accept_start(
    uint64_t s_listen_h,
    uint64_t s_accept_h,
    uint32_t recv_cap,
    uint64_t signal_slot_va,
    int32_t *out_errno
) {
    aspf_ws2_int_set_err(out_errno, 0);
    if (signal_slot_va != 0u && (signal_slot_va & 3u) != 0u) {
        aspf_ws2_int_set_err(out_errno, EINVAL);
        return 0u;
    }
    if (recv_cap > ASPF_WS2_MAX_DATA_CAP) {
        recv_cap = ASPF_WS2_MAX_DATA_CAP;
    }
    ws2_sock_t *sl = aspf_ws2_int_sock_acquire(s_listen_h);
    ws2_sock_t *sa = aspf_ws2_int_sock_acquire(s_accept_h);
    if (sl == NULL || sa == NULL) {
        aspf_ws2_int_sock_unref(sl);
        aspf_ws2_int_sock_unref(sa);
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return 0u;
    }
    ws2_op_t *op = aspf_ws2_int_op_alloc();
    if (op == NULL) {
        aspf_ws2_int_sock_unref(sl);
        aspf_ws2_int_sock_unref(sa);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    op->sock = sl;
    op->secondary_sock = sa;
    op->data_cap = recv_cap;
    op->name_cap = ASPF_WS2_MAX_NAME_CAP;
    op->signal_slot_va = signal_slot_va;
    if (recv_cap > 0u) {
        op->data = (uint8_t *)malloc(recv_cap);
        if (op->data == NULL) {
            aspf_ws2_int_op_unref(op);
            aspf_ws2_int_set_err(out_errno, ENOMEM);
            return 0u;
        }
    }
    if (aspf_ws2_int_make_pipe(&op->wake_r, &op->wake_w) != 0) {
        aspf_ws2_int_set_err(out_errno, (int32_t)errno);
        aspf_ws2_int_op_unref(op);
        return 0u;
    }
    if (signal_slot_va != 0u) {
        aspf_ws2_int_event_reset_slot((_Atomic uint32_t *)(uintptr_t)signal_slot_va);
    }
    int perr = pthread_create(&op->tid, NULL, ws2_async_accept_worker, op);
    if (perr != 0) {
        aspf_ws2_int_op_unref(op);
        aspf_ws2_int_set_err(out_errno, (int32_t)perr);
        return 0u;
    }
    op->started = 1u;
    uint64_t handle = aspf_ws2_int_op_insert(op);
    if (handle == 0u) {
        pthread_mutex_lock(&op->mu);
        op->canceled = 1u;
        op->suppress_signal = 1u;
        pthread_mutex_unlock(&op->mu);
        aspf_ws2_int_wake_fd(op->wake_w);
        (void)pthread_join(op->tid, NULL);
        aspf_ws2_int_op_unref(op);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    return handle;
}

static void *ws2_async_connect_send_worker(void *arg) {
    ws2_op_t *op = (ws2_op_t *)arg;
    ws2_sock_t *sock = op->sock;
    uint32_t sent_local = 0u;
    int32_t rerr = 0;

    if (op->already_connected == 0u) {
        for (;;) {
            if (ws2_op_is_canceled(op)) {
                rerr = ECANCELED;
                break;
            }
            struct pollfd pfds[3];
            pfds[0].fd = sock->fd;     pfds[0].events = POLLOUT; pfds[0].revents = 0;
            pfds[1].fd = sock->wake_r; pfds[1].events = POLLIN;  pfds[1].revents = 0;
            pfds[2].fd = op->wake_r;   pfds[2].events = POLLIN;  pfds[2].revents = 0;
            int pr = poll(pfds, 3u, -1);
            if (pr < 0 && errno != EINTR) {
                rerr = (int32_t)errno;
                break;
            }
            if (pr > 0 && (pfds[1].revents != 0 || pfds[2].revents != 0)) {
                rerr = ECANCELED;
                break;
            }
            if (pr > 0 && pfds[0].revents != 0) {
                int so_err = 0;
                socklen_t el = (socklen_t)sizeof(so_err);
                if (getsockopt(sock->fd, SOL_SOCKET, SO_ERROR, &so_err, &el) != 0) {
                    so_err = errno;
                }
                pthread_mutex_lock(&sock->mu);
                sock->connecting = 0u;
                sock->connected = (so_err == 0) ? 1u : 0u;
                pthread_mutex_unlock(&sock->mu);
                rerr = (int32_t)so_err;
                break;
            }
        }
    }

    while (rerr == 0 && sent_local < op->data_cap) {
        if (ws2_op_is_canceled(op)) {
            rerr = ECANCELED;
            break;
        }
        size_t rem = (size_t)(op->data_cap - sent_local);
        ssize_t n = send(sock->fd, op->data + sent_local, rem, 0);
        if (n > 0) {
            sent_local += (uint32_t)n;
            continue;
        }
        if (n == 0) {
            rerr = EPIPE;
            break;
        }
        int saved = errno;
        if (saved == EINTR) {
            continue;
        }
        if (!aspf_ws2_errno_is_wouldblock((int32_t)saved)) {
            rerr = (int32_t)saved;
            break;
        }
        struct pollfd pfds[3];
        pfds[0].fd = sock->fd;     pfds[0].events = POLLOUT; pfds[0].revents = 0;
        pfds[1].fd = sock->wake_r; pfds[1].events = POLLIN;  pfds[1].revents = 0;
        pfds[2].fd = op->wake_r;   pfds[2].events = POLLIN;  pfds[2].revents = 0;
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

    if (rerr == 0 && op->req_flags != 0u) {
        int32_t tferr = 0;
        if (ws2_apply_tf_flags_sock(sock, op->req_flags, &tferr) != 0) {
            rerr = tferr;
        }
    }

    uint32_t total = op->send_base_offset + sent_local;
    ws2_op_finish(op, total, 0u, 0u, rerr);
    return NULL;
}

uint64_t aspf_ws2_async_connect_send_start(
    uint64_t sock_handle,
    int32_t already_connected,
    const uint8_t *data,
    uint32_t data_len,
    uint32_t sent_so_far,
    uint32_t tf_flags,
    uint64_t signal_slot_va,
    int32_t *out_errno
) {
    aspf_ws2_int_set_err(out_errno, 0);
    if (signal_slot_va != 0u && (signal_slot_va & 3u) != 0u) {
        aspf_ws2_int_set_err(out_errno, EINVAL);
        return 0u;
    }
    if ((data_len > 0u && data == NULL)
        || data_len > WS2_MAX_ASYNC_SEND
        || sent_so_far > UINT32_MAX - data_len) {
        aspf_ws2_int_set_err(out_errno, (data_len > 0u && data == NULL) ? EFAULT : EINVAL);
        return 0u;
    }
    ws2_sock_t *sock = aspf_ws2_int_sock_acquire(sock_handle);
    if (sock == NULL) {
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return 0u;
    }
    ws2_op_t *op = aspf_ws2_int_op_alloc();
    if (op == NULL) {
        aspf_ws2_int_sock_unref(sock);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    op->sock = sock;
    op->already_connected = (already_connected != 0) ? 1u : 0u;
    op->req_flags = tf_flags & (ASPF_WS2_TF_DISCONNECT | ASPF_WS2_TF_REUSE_SOCKET);
    op->send_base_offset = sent_so_far;
    op->data_cap = data_len;
    op->signal_slot_va = signal_slot_va;
    if (data_len > 0u) {
        op->data = (uint8_t *)malloc(data_len);
        if (op->data == NULL) {
            aspf_ws2_int_op_unref(op);
            aspf_ws2_int_set_err(out_errno, ENOMEM);
            return 0u;
        }
        memcpy(op->data, data, data_len);
    }
    if (aspf_ws2_int_make_pipe(&op->wake_r, &op->wake_w) != 0) {
        aspf_ws2_int_set_err(out_errno, (int32_t)errno);
        aspf_ws2_int_op_unref(op);
        return 0u;
    }
    if (signal_slot_va != 0u) {
        aspf_ws2_int_event_reset_slot((_Atomic uint32_t *)(uintptr_t)signal_slot_va);
    }
    int perr = pthread_create(&op->tid, NULL, ws2_async_connect_send_worker, op);
    if (perr != 0) {
        aspf_ws2_int_op_unref(op);
        aspf_ws2_int_set_err(out_errno, (int32_t)perr);
        return 0u;
    }
    op->started = 1u;
    uint64_t handle = aspf_ws2_int_op_insert(op);
    if (handle == 0u) {
        pthread_mutex_lock(&op->mu);
        op->canceled = 1u;
        op->suppress_signal = 1u;
        pthread_mutex_unlock(&op->mu);
        aspf_ws2_int_wake_fd(op->wake_w);
        (void)pthread_join(op->tid, NULL);
        aspf_ws2_int_op_unref(op);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    return handle;
}

/* -------------------------------------------------------------------------
 * Apple kqueue background reactor for WSAEventSelect (EVFILT_USER wake)
 * ------------------------------------------------------------------------- */

typedef struct {
    uint64_t watch_id;
    uint64_t sock_handle;
    ws2_sock_t *sock;
    int reg_fd;
    uint32_t mask;
    uint64_t signal_slot_va;
} ws2_watch_t;

typedef struct {
    pthread_mutex_t mu;
    pthread_t tid;
    uint32_t refs; /* protected by g_reactor_mu */
    int kq;
    uint8_t stop;
    uint8_t started;
    uint64_t next_watch_id;
    ws2_watch_t *watches;
    size_t len;
    size_t cap;
} ws2_reactor_t;

static pthread_mutex_t g_reactor_mu = PTHREAD_MUTEX_INITIALIZER;
static ws2_slot_t *g_reactor_slots = NULL;
static size_t g_reactor_cap = 0u;
static uint32_t g_reactor_free = ASPF_WS2_FREE_END;
static _Atomic uint32_t g_active_reactors = 0u;

static uint64_t ws2_reactor_insert(ws2_reactor_t *r) {
    pthread_mutex_lock(&g_reactor_mu);
    if (g_reactor_free == ASPF_WS2_FREE_END) {
        if (g_reactor_cap >= ASPF_WS2_MAX_SLOTS) {
            pthread_mutex_unlock(&g_reactor_mu);
            return 0u;
        }
        size_t next_cap = (g_reactor_cap == 0u) ? 4u : g_reactor_cap * 2u;
        if (next_cap > ASPF_WS2_MAX_SLOTS || next_cap > SIZE_MAX / sizeof(ws2_slot_t)) {
            pthread_mutex_unlock(&g_reactor_mu);
            return 0u;
        }
        ws2_slot_t *grown = (ws2_slot_t *)realloc(g_reactor_slots, next_cap * sizeof(ws2_slot_t));
        if (grown == NULL) {
            pthread_mutex_unlock(&g_reactor_mu);
            return 0u;
        }
        for (size_t k = g_reactor_cap; k < next_cap; ++k) {
            grown[k].ptr = NULL;
            grown[k].gen = 1u;
            grown[k].next_free = (k + 1u < next_cap) ? (uint32_t)(k + 1u) : ASPF_WS2_FREE_END;
        }
        g_reactor_slots = grown;
        g_reactor_free = (uint32_t)g_reactor_cap;
        g_reactor_cap = next_cap;
    }
    uint32_t idx = g_reactor_free;
    g_reactor_free = g_reactor_slots[idx].next_free;
    g_reactor_slots[idx].next_free = ASPF_WS2_FREE_END;
    g_reactor_slots[idx].ptr = r;
    uint32_t gen = g_reactor_slots[idx].gen;
    pthread_mutex_unlock(&g_reactor_mu);
    return ((uint64_t)gen << 32) | ((uint64_t)(idx + 1u) << 2) | WS2_REACTOR_LOW_MARK;
}

static ws2_slot_t *ws2_reactor_find_locked(uint64_t handle, uint32_t *out_idx) {
    if ((handle & WS2_REACTOR_LOW_MASK) != WS2_REACTOR_LOW_MARK) {
        return NULL;
    }
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t low = (uint32_t)((handle & 0xFFFFFFFFu) & ~WS2_REACTOR_LOW_MASK);
    if (gen == 0u || gen > ASPF_WS2_MAX_GEN || low == 0u) {
        return NULL;
    }
    uint32_t idx = (low >> 2) - 1u;
    if ((size_t)idx >= g_reactor_cap) {
        return NULL;
    }
    ws2_slot_t *slot = &g_reactor_slots[idx];
    if (slot->gen != gen || slot->ptr == NULL) {
        return NULL;
    }
    *out_idx = idx;
    return slot;
}

static ws2_reactor_t *ws2_reactor_acquire(uint64_t handle) {
    pthread_mutex_lock(&g_reactor_mu);
    uint32_t idx = 0u;
    ws2_slot_t *slot = ws2_reactor_find_locked(handle, &idx);
    ws2_reactor_t *r = NULL;
    if (slot != NULL) {
        ws2_reactor_t *cand = (ws2_reactor_t *)slot->ptr;
        if (cand->refs < UINT32_MAX) {
            cand->refs += 1u;
            r = cand;
        }
    }
    pthread_mutex_unlock(&g_reactor_mu);
    return r;
}

static ws2_reactor_t *ws2_reactor_detach(uint64_t handle) {
    pthread_mutex_lock(&g_reactor_mu);
    uint32_t idx = 0u;
    ws2_slot_t *slot = ws2_reactor_find_locked(handle, &idx);
    ws2_reactor_t *r = NULL;
    if (slot != NULL) {
        r = (ws2_reactor_t *)slot->ptr;
        slot->ptr = NULL;
        if (slot->gen < ASPF_WS2_MAX_GEN) {
            slot->gen += 1u;
            slot->next_free = g_reactor_free;
            g_reactor_free = idx;
        } else {
            slot->gen = ASPF_WS2_MAX_GEN + 1u;
        }
    }
    pthread_mutex_unlock(&g_reactor_mu);
    return r;
}

static void ws2_reactor_unref(ws2_reactor_t *r) {
    if (r == NULL) {
        return;
    }
    pthread_mutex_lock(&g_reactor_mu);
    uint32_t rem = --r->refs;
    pthread_mutex_unlock(&g_reactor_mu);
    if (rem == 0u) {
        if (r->kq >= 0) {
            (void)close(r->kq);
        }
        free(r->watches);
        (void)pthread_mutex_destroy(&r->mu);
        free(r);
    }
}

static void ws2_reactor_wake(int kq) {
    if (kq < 0) {
        return;
    }
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)WS2_REACTOR_WAKE_IDENT, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
    struct timespec z = { 0, 0 };
    (void)kevent(kq, &ev, 1, NULL, 0, &z);
}

static void ws2_reactor_del_filters(int kq, int fd) {
    if (kq < 0 || fd < 0) {
        return;
    }
    struct kevent ch[3];
    struct kevent rc[3];
    int n = 0;
    EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_READ, EV_DELETE | EV_RECEIPT, 0, 0, NULL);
    EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_WRITE, EV_DELETE | EV_RECEIPT, 0, 0, NULL);
#if defined(EVFILT_EXCEPT)
    EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_EXCEPT, EV_DELETE | EV_RECEIPT, 0, 0, NULL);
#endif
    struct timespec z = { 0, 0 };
    (void)kevent(kq, ch, n, rc, n, &z);
}

static void ws2_reactor_add_filters(
    int kq,
    int fd,
    int socktype,
    uint32_t mask,
    uint64_t watch_id
) {
    if (kq < 0 || fd < 0) {
        return;
    }
    struct kevent ch[3];
    struct kevent rc[3];
    int n = 0;
    void *ud = (void *)(uintptr_t)watch_id;
    const uint16_t flags = (uint16_t)(EV_ADD | EV_ENABLE | EV_CLEAR | EV_RECEIPT);
    if ((mask & (ASPF_WS2_FD_READ | ASPF_WS2_FD_ACCEPT | ASPF_WS2_FD_CLOSE)) != 0u) {
        EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_READ, flags, 0, 0, ud);
    }
    if ((mask & (ASPF_WS2_FD_WRITE | ASPF_WS2_FD_CONNECT)) != 0u) {
        EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_WRITE, flags, 0, 0, ud);
    }
#if defined(EVFILT_EXCEPT) && defined(NOTE_OOB)
    if (socktype == SOCK_STREAM && (mask & ASPF_WS2_FD_OOB) != 0u) {
        EV_SET(&ch[n++], (uintptr_t)fd, EVFILT_EXCEPT, flags, NOTE_OOB, 0, ud);
    }
#else
    (void)socktype;
#endif
    if (n > 0) {
        struct timespec z = { 0, 0 };
        (void)kevent(kq, ch, n, rc, n, &z);
    }
}

static int ws2_reactor_event_matches(const ws2_watch_t *w, const struct kevent *ev) {
    ws2_sock_t *sock = w->sock;
    uint32_t mask = w->mask;
    pthread_mutex_lock(&sock->mu);
    uint8_t closed = sock->closed;
    uint8_t is_l = sock->listening;
    uint8_t is_c = sock->connecting;
    uint8_t connected = sock->connected;
    int stype = sock->socktype;
    pthread_mutex_unlock(&sock->mu);

    if (closed != 0u || mask == 0u) {
        return 0;
    }
    if (is_l != 0u) {
        return (ev->filter == EVFILT_READ && (mask & ASPF_WS2_FD_ACCEPT) != 0u) ? 1 : 0;
    }
    if (is_c != 0u) {
        if ((ev->filter == EVFILT_WRITE || (ev->flags & (EV_EOF | EV_ERROR)) != 0)
            && (mask & (ASPF_WS2_FD_CONNECT | ASPF_WS2_FD_WRITE)) != 0u) {
            return 1;
        }
        return 0;
    }
    if (ev->filter == EVFILT_READ) {
        if (ev->data > 0 && (mask & ASPF_WS2_FD_READ) != 0u) {
            return 1;
        }
        if (stype != SOCK_STREAM && (ev->flags & EV_EOF) == 0 && (mask & ASPF_WS2_FD_READ) != 0u) {
            return 1;
        }
        if ((ev->flags & (EV_EOF | EV_ERROR)) != 0
            && (mask & ASPF_WS2_FD_CLOSE) != 0u
            && (connected != 0u || ev->fflags != 0u)) {
            return 1;
        }
        return 0;
    }
    if (ev->filter == EVFILT_WRITE) {
        if ((ev->flags & (EV_EOF | EV_ERROR)) != 0
            && (mask & ASPF_WS2_FD_CLOSE) != 0u
            && (connected != 0u || ev->fflags != 0u)) {
            return 1;
        }
        if ((mask & ASPF_WS2_FD_WRITE) != 0u && (connected != 0u || stype != SOCK_STREAM)) {
            return 1;
        }
        return 0;
    }
#if defined(EVFILT_EXCEPT)
    if (ev->filter == EVFILT_EXCEPT && (mask & ASPF_WS2_FD_OOB) != 0u) {
        return 1;
    }
#endif
    return 0;
}

static void *ws2_reactor_worker(void *arg) {
    ws2_reactor_t *r = (ws2_reactor_t *)arg;
    struct kevent evs[64];
    for (;;) {
        int n = kevent(r->kq, NULL, 0, evs, 64, NULL);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            pthread_mutex_lock(&r->mu);
            uint8_t stop = r->stop;
            pthread_mutex_unlock(&r->mu);
            if (stop != 0u) {
                break;
            }
            break;
        }
        pthread_mutex_lock(&r->mu);
        if (r->stop != 0u) {
            pthread_mutex_unlock(&r->mu);
            break;
        }
        for (int i = 0; i < n; ++i) {
            if (evs[i].filter == EVFILT_USER) {
                continue;
            }
            uint64_t wid = (uint64_t)(uintptr_t)evs[i].udata;
            if (wid == 0u) {
                continue;
            }
            for (size_t k = 0u; k < r->len; ++k) {
                const ws2_watch_t *w = &r->watches[k];
                if (w->watch_id == wid) {
                    if (w->signal_slot_va != 0u
                        && (w->signal_slot_va & 3u) == 0u
                        && ws2_reactor_event_matches(w, &evs[i]) != 0) {
                        aspf_ws2_int_event_signal_slot(
                            (_Atomic uint32_t *)(uintptr_t)w->signal_slot_va);
                    }
                    break;
                }
            }
        }
        pthread_mutex_unlock(&r->mu);
    }
    return NULL;
}

uint64_t aspf_ws2_reactor_create(int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, 0);
    int kq = kqueue();
    if (kq < 0) {
        aspf_ws2_int_set_err(out_errno, (int32_t)errno);
        return 0u;
    }
    int fd_fl = fcntl(kq, F_GETFD, 0);
    if (fd_fl >= 0) {
        (void)fcntl(kq, F_SETFD, fd_fl | FD_CLOEXEC);
    }
    struct kevent wake_ev;
    EV_SET(&wake_ev, (uintptr_t)WS2_REACTOR_WAKE_IDENT, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, NULL);
    struct timespec z = { 0, 0 };
    if (kevent(kq, &wake_ev, 1, NULL, 0, &z) < 0) {
        int saved = errno;
        (void)close(kq);
        aspf_ws2_int_set_err(out_errno, (int32_t)saved);
        return 0u;
    }
    ws2_reactor_t *r = (ws2_reactor_t *)calloc(1u, sizeof(*r));
    if (r == NULL) {
        (void)close(kq);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    r->kq = kq;
    r->refs = 1u;
    r->next_watch_id = 1u;
    if (pthread_mutex_init(&r->mu, NULL) != 0) {
        (void)close(kq);
        free(r);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    int perr = pthread_create(&r->tid, NULL, ws2_reactor_worker, r);
    if (perr != 0) {
        ws2_reactor_unref(r);
        aspf_ws2_int_set_err(out_errno, (int32_t)perr);
        return 0u;
    }
    r->started = 1u;
    (void)atomic_fetch_add_explicit(&g_active_reactors, 1u, memory_order_release);
    uint64_t handle = ws2_reactor_insert(r);
    if (handle == 0u) {
        pthread_mutex_lock(&r->mu);
        r->stop = 1u;
        pthread_mutex_unlock(&r->mu);
        ws2_reactor_wake(r->kq);
        (void)pthread_join(r->tid, NULL);
        (void)atomic_fetch_sub_explicit(&g_active_reactors, 1u, memory_order_acq_rel);
        ws2_reactor_unref(r);
        aspf_ws2_int_set_err(out_errno, ENOMEM);
        return 0u;
    }
    return handle;
}

int32_t aspf_ws2_reactor_set(
    uint64_t reactor_h,
    uint64_t sock_h,
    uint32_t fd_mask,
    uint64_t signal_slot_va,
    int32_t *out_errno
) {
    aspf_ws2_int_set_err(out_errno, 0);
    if (fd_mask == 0u || signal_slot_va == 0u) {
        (void)aspf_ws2_reactor_remove(reactor_h, sock_h);
        return 0;
    }
    if ((signal_slot_va & 3u) != 0u) {
        aspf_ws2_int_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_reactor_t *r = ws2_reactor_acquire(reactor_h);
    if (r == NULL) {
        aspf_ws2_int_set_err(out_errno, EINVAL);
        return -1;
    }
    ws2_sock_t *sock = aspf_ws2_int_sock_acquire(sock_h);
    if (sock == NULL) {
        ws2_reactor_unref(r);
        aspf_ws2_int_set_err(out_errno, ENOTSOCK);
        return -1;
    }
    ws2_sock_t *old_sock = NULL;
    int32_t ret = 0;

    pthread_mutex_lock(&r->mu);
    if (r->stop != 0u) {
        old_sock = sock;
        aspf_ws2_int_set_err(out_errno, ECANCELED);
        ret = -1;
    } else {
        pthread_mutex_lock(&sock->mu);
        int fd = (sock->closed == 0u) ? sock->fd : -1;
        int stype = sock->socktype;
        pthread_mutex_unlock(&sock->mu);
        if (fd < 0) {
            old_sock = sock;
            aspf_ws2_int_set_err(out_errno, ENOTSOCK);
            ret = -1;
        } else {
            size_t found = r->len;
            for (size_t k = 0u; k < r->len; ++k) {
                if (r->watches[k].sock_handle == sock_h) {
                    found = k;
                    break;
                }
            }
            if (found == r->len && r->len == r->cap) {
                size_t next_cap = (r->cap == 0u) ? 16u : r->cap * 2u;
                ws2_watch_t *grown = (next_cap <= SIZE_MAX / sizeof(ws2_watch_t))
                    ? (ws2_watch_t *)realloc(r->watches, next_cap * sizeof(ws2_watch_t))
                    : NULL;
                if (grown == NULL) {
                    old_sock = sock;
                    aspf_ws2_int_set_err(out_errno, ENOMEM);
                    ret = -1;
                } else {
                    r->watches = grown;
                    r->cap = next_cap;
                }
            }
            if (ret == 0) {
                uint64_t wid = r->next_watch_id++;
                if (wid == 0u) { wid = r->next_watch_id++; }
                if (found < r->len) {
                    ws2_reactor_del_filters(r->kq, r->watches[found].reg_fd);
                    old_sock = r->watches[found].sock;
                } else {
                    r->len += 1u;
                }
                r->watches[found].watch_id = wid;
                r->watches[found].sock_handle = sock_h;
                r->watches[found].sock = sock;
                r->watches[found].reg_fd = fd;
                r->watches[found].mask = fd_mask;
                r->watches[found].signal_slot_va = signal_slot_va;
                ws2_reactor_add_filters(r->kq, fd, stype, fd_mask, wid);
            }
        }
    }
    pthread_mutex_unlock(&r->mu);
    aspf_ws2_int_sock_unref(old_sock);
    ws2_reactor_unref(r);
    return ret;
}

int32_t aspf_ws2_reactor_remove(uint64_t reactor_h, uint64_t sock_h) {
    ws2_reactor_t *r = ws2_reactor_acquire(reactor_h);
    if (r == NULL) {
        return 0;
    }
    ws2_sock_t *old_sock = NULL;
    int32_t removed = 0;
    pthread_mutex_lock(&r->mu);
    for (size_t k = 0u; k < r->len; ++k) {
        if (r->watches[k].sock_handle == sock_h) {
            ws2_reactor_del_filters(r->kq, r->watches[k].reg_fd);
            old_sock = r->watches[k].sock;
            r->len -= 1u;
            if (k < r->len) {
                r->watches[k] = r->watches[r->len];
            }
            removed = 1;
            break;
        }
    }
    pthread_mutex_unlock(&r->mu);
    aspf_ws2_int_sock_unref(old_sock);
    ws2_reactor_unref(r);
    return removed;
}

void aspf_ws2_reactor_refresh(uint64_t reactor_h, uint64_t sock_h) {
    ws2_reactor_t *r = ws2_reactor_acquire(reactor_h);
    if (r == NULL) {
        return;
    }
    pthread_mutex_lock(&r->mu);
    if (r->stop == 0u) {
        for (size_t k = 0u; k < r->len; ++k) {
            if (r->watches[k].sock_handle == sock_h) {
                ws2_watch_t *w = &r->watches[k];
                pthread_mutex_lock(&w->sock->mu);
                int fd = (w->sock->closed == 0u) ? w->sock->fd : -1;
                int stype = w->sock->socktype;
                pthread_mutex_unlock(&w->sock->mu);
                ws2_reactor_del_filters(r->kq, w->reg_fd);
                if (fd >= 0) {
                    w->reg_fd = fd;
                    ws2_reactor_add_filters(r->kq, fd, stype, w->mask, w->watch_id);
                }
                break;
            }
        }
    }
    pthread_mutex_unlock(&r->mu);
    ws2_reactor_unref(r);
}

void aspf_ws2_reactor_destroy(uint64_t reactor_h) {
    ws2_reactor_t *r = ws2_reactor_detach(reactor_h);
    if (r == NULL) {
        return;
    }
    pthread_mutex_lock(&r->mu);
    r->stop = 1u;
    uint8_t was_started = r->started;
    r->started = 0u;
    int kq = r->kq;
    pthread_mutex_unlock(&r->mu);

    ws2_reactor_wake(kq);
    if (was_started != 0u) {
        (void)pthread_join(r->tid, NULL);
        (void)atomic_fetch_sub_explicit(&g_active_reactors, 1u, memory_order_acq_rel);
    }

    pthread_mutex_lock(&r->mu);
    ws2_watch_t *stale = r->watches;
    size_t count = r->len;
    r->watches = NULL;
    r->len = 0u;
    r->cap = 0u;
    for (size_t k = 0u; k < count; ++k) {
        ws2_reactor_del_filters(kq, stale[k].reg_fd);
    }
    pthread_mutex_unlock(&r->mu);

    for (size_t k = 0u; k < count; ++k) {
        aspf_ws2_int_sock_unref(stale[k].sock);
    }
    free(stale);
    ws2_reactor_unref(r);
}

uint32_t aspf_ws2_reactor_active_count(void) {
    return atomic_load_explicit(&g_active_reactors, memory_order_acquire);
}

#else /* !__APPLE__ */

int32_t aspf_ws2_is_bound(uint64_t sock) { return 0; }
int32_t aspf_ws2_adopt_accepted(uint64_t s_listen, uint64_t s_accept, uint64_t accepted_sock, int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_apply_transmit_flags(uint64_t sock, uint32_t flags, int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return -1;
}
uint64_t aspf_ws2_async_accept_start(uint64_t s_listen, uint64_t s_accept, uint32_t recv_cap, uint64_t signal_slot_va, int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return 0u;
}
uint64_t aspf_ws2_async_connect_send_start(
    uint64_t sock, int32_t already_connected, const uint8_t *data, uint32_t data_len,
    uint32_t sent_so_far, uint32_t tf_flags, uint64_t signal_slot_va, int32_t *out_errno
) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return 0u;
}
uint64_t aspf_ws2_reactor_create(int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return 0u;
}
int32_t aspf_ws2_reactor_set(uint64_t reactor, uint64_t sock, uint32_t fd_mask, uint64_t signal_slot_va, int32_t *out_errno) {
    aspf_ws2_int_set_err(out_errno, ENOTSUP);
    return -1;
}
int32_t aspf_ws2_reactor_remove(uint64_t reactor, uint64_t sock) { return 0; }
void aspf_ws2_reactor_refresh(uint64_t reactor, uint64_t sock) {}
void aspf_ws2_reactor_destroy(uint64_t reactor) {}
uint32_t aspf_ws2_reactor_active_count(void) { return 0u; }

#endif /* __APPLE__ */
