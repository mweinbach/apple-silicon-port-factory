/*
 * Clean-room MIT/Apache-2.0 TLS 1.0-1.3 memory-BIO wire pump and I/O entry
 * points (`handshake`, `shutdown`, `encrypt`, `decrypt`, `get_info`,
 * `get_alpn`, `copy_peer_cert`) for the `Network.framework` backend.
 *
 * Lifecycle, handle table, and loopback listener/connection setup live in
 * `crypt32_tls.c`. Lock ordering: `io_mu` -> `mu` -> `g_tls_mu`.
 */

#define __STDC_WANT_LIB_EXT1__ 1
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "crypt32_tls_internal.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

#include <errno.h>
#include <poll.h>
#include <unistd.h>

/* -------------------------------------------------------------------------
 * Wire-record framing & loopback fd pump helpers (caller holds `io_mu`)
 * ------------------------------------------------------------------------- */

static bool tls_wire_has_complete_records(const uint8_t *buf, size_t len, bool *out_has_partial) {
    size_t off = 0u;
    bool partial = false;
    while (off < len) {
        if (len - off < 5u) {
            partial = true;
            break;
        }
        uint32_t rlen = ((uint32_t)buf[off + 3u] << 8u) | (uint32_t)buf[off + 4u];
        if (rlen > ASPF_C32_MAX_TLS_RECORD_WIRE) {
            break;
        }
        if ((size_t)(5u + rlen) > len - off) {
            partial = true;
            break;
        }
        off += (size_t)(5u + rlen);
    }
    if (out_has_partial != NULL) {
        *out_has_partial = partial;
    }
    return off > 0u;
}

static bool tls_fd_read_nonblock(c32_tls_t *ctx, bool *out_got_bytes) {
    *out_got_bytes = false;
    if (ctx->peer_fd < 0 || ctx->fd_eof != 0u) {
        return true;
    }
    uint8_t tmp[16384];
    for (;;) {
        ssize_t n = read(ctx->peer_fd, tmp, sizeof(tmp));
        if (n > 0) {
            *out_got_bytes = true;
            if (!aspf_c32_priv_buf_append(&ctx->out_wire, tmp, (size_t)n)) {
                aspf_c32_priv_secure_zero(tmp, (size_t)n);
                return false;
            }
            aspf_c32_priv_secure_zero(tmp, (size_t)n);
            continue;
        }
        if (n == 0) {
            ctx->fd_eof = 1u;
            return true;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return true;
        }
        ctx->fd_eof = 1u;
        return true;
    }
}

static size_t tls_fd_write_all(c32_tls_t *ctx, const uint8_t *buf, size_t len, int32_t timeout_ms) {
    if (ctx->peer_fd < 0 || len == 0u) {
        return 0u;
    }
    size_t sent = 0u;
    uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)timeout_ms;
    while (sent < len) {
        ssize_t n = write(ctx->peer_fd, buf + sent, len - sent);
        if (n > 0) {
            sent += (size_t)n;
            continue;
        }
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            uint64_t now = aspf_c32_priv_tls_now_ms();
            if (now >= deadline) {
                break;
            }
            struct pollfd pfd;
            pfd.fd = ctx->peer_fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            int slice = (int)(deadline - now);
            if (slice > 10) { slice = 10; }
            (void)poll(&pfd, 1, slice);
            continue;
        }
        break;
    }
    return sent;
}

static int32_t tls_drain_out(c32_tls_t *ctx, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = (uint32_t)ctx->out_wire.len;
    if (ctx->out_wire.len == 0u) {
        return ASPF_C32_TLS_OK;
    }
    if (out_buf == NULL || out_cap < ctx->out_wire.len) {
        return ASPF_C32_TLS_ERR_BUFFER;
    }
    memcpy(out_buf, ctx->out_wire.data, ctx->out_wire.len);
    aspf_c32_priv_buf_consume(&ctx->out_wire, ctx->out_wire.len);
    return ASPF_C32_TLS_OK;
}

static bool tls_pump_wire(
    c32_tls_t *ctx,
    int32_t wait_first_ms,
    int32_t settle_ms,
    size_t min_bytes,
    bool stop_on_ready_or_fail,
    bool *out_ready,
    bool *out_failed,
    int32_t *out_err
) {
    uint64_t start = aspf_c32_priv_tls_now_ms();
    uint64_t first_deadline = start + (uint64_t)wait_first_ms;
    uint64_t last_rx_ms = 0u;
    size_t initial_len = ctx->out_wire.len;
    if (initial_len > 0u) {
        last_rx_ms = start;
    }

    for (;;) {
        bool got = false;
        if (!tls_fd_read_nonblock(ctx, &got)) {
            if (out_err != NULL) { *out_err = ASPF_C32_TLS_ERR_NOMEM; }
            return false;
        }
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (got) {
            last_rx_ms = now;
        }

        pthread_mutex_lock(&ctx->mu);
        bool ready = (ctx->conn_ready != 0u);
        bool failed = (ctx->conn_failed != 0u || ctx->conn_cancelled != 0u || ctx->closing != 0u);
        int32_t cerr = ctx->conn_err;
        int32_t vost = ctx->verify_osstatus;
        if (!ready && !failed && vost != 0) {
            failed = true;
            cerr = aspf_c32_priv_map_nw_error(NULL, vost);
        }
        pthread_mutex_unlock(&ctx->mu);

        if (out_ready != NULL) { *out_ready = ready; }
        if (out_failed != NULL) { *out_failed = failed; }
        if (out_err != NULL && failed && cerr != ASPF_C32_TLS_OK) { *out_err = cerr; }

        if (ctx->fd_eof != 0u) {
            if (stop_on_ready_or_fail && !ready && !failed) {
                pthread_mutex_lock(&ctx->mu);
                if (ctx->conn_ready == 0u && ctx->conn_failed == 0u &&
                    ctx->conn_cancelled == 0u && ctx->closing == 0u &&
                    ctx->verify_osstatus == 0) {
                    aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, 50);
                }
                ready = (ctx->conn_ready != 0u);
                failed = (ctx->conn_failed != 0u || ctx->conn_cancelled != 0u ||
                          ctx->closing != 0u || ctx->verify_osstatus != 0);
                cerr = (ctx->conn_err != ASPF_C32_TLS_OK)
                    ? ctx->conn_err
                    : ((ctx->verify_osstatus != 0) ? aspf_c32_priv_map_nw_error(NULL, ctx->verify_osstatus) : ASPF_C32_TLS_OK);
                pthread_mutex_unlock(&ctx->mu);
                if (out_ready != NULL) { *out_ready = ready; }
                if (out_failed != NULL) { *out_failed = failed; }
                if (out_err != NULL && failed && cerr != ASPF_C32_TLS_OK) { *out_err = cerr; }
            }
            return true;
        }
        bool has_partial = false;
        bool has_complete = tls_wire_has_complete_records(ctx->out_wire.data, ctx->out_wire.len, &has_partial);
        if (min_bytes > 0u && has_complete && !has_partial && ctx->out_wire.len >= min_bytes) {
            return true;
        }
        if (stop_on_ready_or_fail && (ready || failed)) {
            if (!has_partial) {
                return true;
            }
        }
        if (ctx->out_wire.len > initial_len && has_complete && !has_partial) {
            if (settle_ms <= 0 || (now >= last_rx_ms && (now - last_rx_ms) >= (uint64_t)settle_ms)) {
                return true;
            }
        }
        if (ctx->out_wire.len == initial_len && now >= first_deadline) {
            return true;
        }
        if (has_partial && now >= start + (uint64_t)C32_TLS_IO_TIMEOUT_MS) {
            return true;
        }
        if (ctx->out_wire.len > initial_len && now >= start + (uint64_t)C32_TLS_IO_TIMEOUT_MS) {
            return true;
        }
        if (ctx->peer_fd < 0) {
            return true;
        }
        struct pollfd pfd;
        pfd.fd = ctx->peer_fd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        (void)poll(&pfd, 1, C32_TLS_POLL_SLICE_MS);
    }
}

int32_t aspf_c32_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_consumed != NULL) { *out_consumed = 0u; }
    if (out_missing != NULL) { *out_missing = 0u; }
    if (out_len != NULL) { *out_len = 0u; }
    if (out_consumed == NULL || out_missing == NULL || out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }

    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_handshake(ctx->ck_handle, in_buf, in_len, out_consumed, out_missing, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    if (ctx->out_wire.len > 0u) {
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        int32_t rc = (drc != ASPF_C32_TLS_OK)
            ? drc
            : ((ctx->handshake_done != 0u) ? ASPF_C32_TLS_OK : ASPF_C32_TLS_CONTINUE);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    if (ctx->handshake_done != 0u) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_OK;
    }

    uint32_t feed_len = 0u;
    if (in_len > 0u) {
        uint32_t off = 0u;
        uint32_t need_more = 0u;
        while (off + 5u <= in_len) {
            uint8_t rtype = in_buf[off];
            uint32_t rlen = ((uint32_t)in_buf[off + 3u] << 8u) | (uint32_t)in_buf[off + 4u];
            if (rtype < 20u || rtype > 23u || rlen > ASPF_C32_MAX_TLS_RECORD_WIRE) {
                if (off == 0u) {
                    aspf_c32_priv_tls_release(ctx);
                    return ASPF_C32_TLS_ERR_TOKEN;
                }
                break;
            }
            if (5u + rlen > in_len - off) {
                need_more = (5u + rlen) - (in_len - off);
                break;
            }
            off += 5u + rlen;
        }
        if (off == 0u) {
            *out_missing = (in_len < 5u) ? (5u - in_len) : ((need_more > 0u) ? need_more : 1u);
            aspf_c32_priv_tls_release(ctx);
            return ASPF_C32_TLS_INCOMPLETE;
        }
        feed_len = off;
    }

    if (feed_len > 0u) {
        size_t written = tls_fd_write_all(ctx, in_buf, (size_t)feed_len, C32_TLS_IO_TIMEOUT_MS);
        *out_consumed = (uint32_t)written;
    } else if (ctx->is_server != 0u) {
        *out_missing = 5u;
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }

    bool ready = false;
    bool failed = false;
    int32_t cerr = ASPF_C32_TLS_OK;
    int32_t wait_ms = (ctx->is_server == 0u && ctx->client_hello_emitted == 0u && feed_len == 0u)
        ? C32_TLS_IO_TIMEOUT_MS
        : ((feed_len > 0u) ? C32_TLS_WAIT_MORE_MS : 20);
    int32_t settle_ms = (ctx->is_server == 0u && ctx->client_hello_emitted == 0u && feed_len == 0u)
        ? 0
        : C32_TLS_FLIGHT_SETTLE_MS;

    if (!tls_pump_wire(ctx, wait_ms, settle_ms, 0u, true, &ready, &failed, &cerr)) {
        aspf_c32_priv_tls_release(ctx);
        return (cerr != ASPF_C32_TLS_OK) ? cerr : ASPF_C32_TLS_ERR_NOMEM;
    }

    if (ready) {
        ctx->handshake_done = 1u;
        ctx->client_hello_emitted = 1u;
        /* In TLS 1.3 client mode, `nw_connection` may emit its final CCS+Finished
         * right as it reports ready; collect it before returning `OK`. */
        pthread_mutex_lock(&ctx->mu);
        uint32_t proto = ctx->negotiated_protocol;
        pthread_mutex_unlock(&ctx->mu);
        if (ctx->is_server == 0u && proto == 0x0304u && ctx->out_wire.len == 0u) {
            (void)tls_pump_wire(ctx, C32_TLS_TLS13_FIN_WAIT_MS, C32_TLS_FLIGHT_SETTLE_MS, 0u, false, NULL, NULL, NULL);
        } else {
            (void)tls_pump_wire(ctx, 5, 5, 0u, false, NULL, NULL, NULL);
        }
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return (drc != ASPF_C32_TLS_OK) ? drc : ASPF_C32_TLS_OK;
    }

    if (failed) {
        (void)tls_pump_wire(ctx, 20, 5, 0u, false, NULL, NULL, NULL);
        if (ctx->out_wire.len > 0u && out_buf != NULL && out_cap >= ctx->out_wire.len) {
            (void)tls_drain_out(ctx, out_buf, out_cap, out_len);
        }
        int32_t rc = (cerr != ASPF_C32_TLS_OK) ? cerr : ASPF_C32_TLS_ERR_HANDSHAKE;
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }

    if (ctx->out_wire.len > 0u) {
        ctx->client_hello_emitted = 1u;
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return (drc != ASPF_C32_TLS_OK) ? drc : ASPF_C32_TLS_CONTINUE;
    }
    if (*out_consumed > 0u) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_CONTINUE;
    }
    *out_missing = 5u;
    aspf_c32_priv_tls_release(ctx);
    return ASPF_C32_TLS_INCOMPLETE;
}

int32_t aspf_c32_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = 0u;
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_shutdown(ctx->ck_handle, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    if (ctx->out_wire.len > 0u) {
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return drc;
    }
    if (ctx->closed == 0u) {
        ctx->closed = 1u;
        nw_connection_t conn = NULL;
        bool is_ready = false;
        pthread_mutex_lock(&ctx->mu);
        is_ready = (ctx->conn_ready != 0u && ctx->conn_failed == 0u &&
                    ctx->conn_cancelled == 0u && ctx->conn != NULL);
        if (is_ready) {
            conn = ctx->conn;
            nw_retain(conn);
            ctx->send_done = 0u;
            ctx->send_err = ASPF_C32_TLS_OK;
        }
        pthread_mutex_unlock(&ctx->mu);

        if (is_ready && conn != NULL && aspf_c32_priv_tls_ref(ctx)) {
            nw_connection_send(
                conn,
                NULL,
                NW_CONNECTION_FINAL_MESSAGE_CONTEXT,
                true,
                ^(nw_error_t error) {
                    pthread_mutex_lock(&ctx->mu);
                    ctx->send_done = 1u;
                    ctx->send_err = (error != NULL) ? aspf_c32_priv_map_nw_error(error, 0) : ASPF_C32_TLS_OK;
                    pthread_cond_broadcast(&ctx->cond);
                    pthread_mutex_unlock(&ctx->mu);
                    nw_release(conn);
                    aspf_c32_priv_tls_unref(ctx);
                }
            );
            uint64_t deadline = aspf_c32_priv_tls_now_ms() + 250u;
            pthread_mutex_lock(&ctx->mu);
            while (ctx->send_done == 0u && ctx->conn_cancelled == 0u) {
                uint64_t now = aspf_c32_priv_tls_now_ms();
                if (now >= deadline) { break; }
                aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, 10);
            }
            pthread_mutex_unlock(&ctx->mu);
            (void)tls_pump_wire(ctx, 100, 5, 0u, false, NULL, NULL, NULL);
        } else if (conn != NULL) {
            nw_release(conn);
        }
    }
    int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
    aspf_c32_priv_tls_release(ctx);
    return drc;
}

int32_t aspf_c32_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_len = 0u;
    if (plain_len > ASPF_C32_MAX_TLS_RECORD_PAYLOAD || (plain_len > 0u && plain == NULL)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_encrypt(ctx->ck_handle, plain, plain_len, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    if (ctx->handshake_done == 0u || ctx->closed != 0u) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (ctx->out_wire.len > 0u) {
        int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return drc;
    }
    if (plain_len == 0u) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_OK;
    }

    nw_connection_t conn = NULL;
    pthread_mutex_lock(&ctx->mu);
    if (ctx->conn == NULL || ctx->conn_failed != 0u || ctx->conn_cancelled != 0u) {
        int32_t err = (ctx->conn_err != ASPF_C32_TLS_OK) ? ctx->conn_err : ASPF_C32_TLS_ERR_HANDSHAKE;
        pthread_mutex_unlock(&ctx->mu);
        aspf_c32_priv_tls_release(ctx);
        return err;
    }
    conn = ctx->conn;
    nw_retain(conn);
    ctx->send_done = 0u;
    ctx->send_err = ASPF_C32_TLS_OK;
    pthread_mutex_unlock(&ctx->mu);

    dispatch_data_t dd = dispatch_data_create(plain, (size_t)plain_len, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
    if (dd == NULL || !aspf_c32_priv_tls_ref(ctx)) {
        if (dd != NULL) { dispatch_release(dd); }
        nw_release(conn);
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    nw_connection_send(
        conn,
        dd,
        NW_CONNECTION_DEFAULT_MESSAGE_CONTEXT,
        false,
        ^(nw_error_t error) {
            pthread_mutex_lock(&ctx->mu);
            ctx->send_done = 1u;
            ctx->send_err = (error != NULL) ? aspf_c32_priv_map_nw_error(error, 0) : ASPF_C32_TLS_OK;
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
            nw_release(conn);
            aspf_c32_priv_tls_unref(ctx);
        }
    );
    dispatch_release(dd);

    uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)C32_TLS_IO_TIMEOUT_MS;
    int32_t serr = ASPF_C32_TLS_OK;
    bool sdone = false;
    pthread_mutex_lock(&ctx->mu);
    while (ctx->send_done == 0u && ctx->conn_failed == 0u && ctx->conn_cancelled == 0u) {
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (now >= deadline) { break; }
        aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, 10);
    }
    sdone = (ctx->send_done != 0u);
    serr = ctx->send_err;
    if (!sdone && serr == ASPF_C32_TLS_OK) {
        serr = (ctx->conn_err != ASPF_C32_TLS_OK) ? ctx->conn_err : ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    pthread_mutex_unlock(&ctx->mu);
    if (serr != ASPF_C32_TLS_OK) {
        aspf_c32_priv_tls_release(ctx);
        return serr;
    }

    size_t want_min = (size_t)plain_len + 5u;
    int32_t perr = ASPF_C32_TLS_OK;
    if (!tls_pump_wire(ctx, C32_TLS_IO_TIMEOUT_MS, 5, want_min, false, NULL, NULL, &perr)) {
        aspf_c32_priv_tls_release(ctx);
        return (perr != ASPF_C32_TLS_OK) ? perr : ASPF_C32_TLS_ERR_NOMEM;
    }
    int32_t drc = tls_drain_out(ctx, out_buf, out_cap, out_len);
    aspf_c32_priv_tls_release(ctx);
    return drc;
}

int32_t aspf_c32_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_consumed != NULL) { *out_consumed = 0u; }
    if (out_missing != NULL) { *out_missing = 0u; }
    if (out_len != NULL) { *out_len = 0u; }
    if (out_consumed == NULL || out_missing == NULL || out_len == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_decrypt(ctx->ck_handle, in_buf, in_len, out_consumed, out_missing, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    if (ctx->handshake_done == 0u) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (in_len < 5u) {
        *out_missing = 5u - in_len;
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }
    uint8_t rtype = in_buf[0];
    uint32_t rlen = ((uint32_t)in_buf[3] << 8u) | (uint32_t)in_buf[4];
    if (rtype < 20u || rtype > 23u || rlen > ASPF_C32_MAX_TLS_RECORD_WIRE) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_TOKEN;
    }
    uint32_t rec_total = 5u + rlen;
    if (in_len < rec_total) {
        *out_missing = rec_total - in_len;
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_INCOMPLETE;
    }
    if (rlen > 0u && (out_buf == NULL || out_cap < rlen)) {
        *out_len = rlen;
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_BUFFER;
    }

    size_t written = tls_fd_write_all(ctx, in_buf, (size_t)rec_total, C32_TLS_IO_TIMEOUT_MS);
    *out_consumed = (uint32_t)written;
    if (written != (size_t)rec_total) {
        aspf_c32_priv_tls_release(ctx);
        return ASPF_C32_TLS_ERR_DECRYPT;
    }
    aspf_c32_priv_tls_arm_receive(ctx);

    uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)C32_TLS_DECRYPT_IDLE_MS;
    int32_t rc = ASPF_C32_TLS_OK;
    pthread_mutex_lock(&ctx->mu);
    while (ctx->plain_rx.len == 0u && ctx->peer_closed == 0u && ctx->rx_err == ASPF_C32_TLS_OK &&
           ctx->conn_failed == 0u && ctx->conn_cancelled == 0u) {
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (now >= deadline) {
            break;
        }
        int32_t rem = (int32_t)(deadline - now);
        if (rem > 10) { rem = 10; }
        aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, rem);
    }
    if (ctx->plain_rx.len > 0u) {
        size_t take = ctx->plain_rx.len;
        if (take > (size_t)rlen) { take = (size_t)rlen; }
        if (take > (size_t)out_cap) { take = (size_t)out_cap; }
        if (take > 0u) {
            memcpy(out_buf, ctx->plain_rx.data, take);
            aspf_c32_priv_buf_consume(&ctx->plain_rx, take);
        }
        *out_len = (uint32_t)take;
        rc = ASPF_C32_TLS_OK;
    } else if (ctx->peer_closed != 0u) {
        rc = ASPF_C32_TLS_EXPIRED;
    } else if (ctx->rx_err != ASPF_C32_TLS_OK) {
        rc = ctx->rx_err;
    } else if (ctx->conn_failed != 0u) {
        rc = ASPF_C32_TLS_ERR_DECRYPT;
    } else {
        /* Valid TLS 1.3 post-handshake control record (e.g. NewSessionTicket)
         * or empty record yielding 0 application plaintext bytes. */
        rc = ASPF_C32_TLS_OK;
    }
    bool should_rearm = (ctx->rx_armed == 0u && ctx->peer_closed == 0u && ctx->rx_err == ASPF_C32_TLS_OK &&
                         ctx->conn_failed == 0u && ctx->conn_cancelled == 0u);
    pthread_mutex_unlock(&ctx->mu);

    if (should_rearm) {
        aspf_c32_priv_tls_arm_receive(ctx);
    }
    aspf_c32_priv_tls_release(ctx);
    return rc;
}

int32_t aspf_c32_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
) {
    if (out_protocol != NULL) { *out_protocol = 0u; }
    if (out_cipher_suite != NULL) { *out_cipher_suite = 0u; }
    if (out_ready != NULL) { *out_ready = 0u; }
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_get_info(ctx->ck_handle, out_protocol, out_cipher_suite, out_ready);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    pthread_mutex_lock(&ctx->mu);
    uint32_t ready = (ctx->handshake_done != 0u || ctx->conn_ready != 0u) ? 1u : 0u;
    if (out_ready != NULL) { *out_ready = ready; }
    if (ready != 0u) {
        if (out_protocol != NULL) { *out_protocol = ctx->negotiated_protocol; }
        if (out_cipher_suite != NULL) { *out_cipher_suite = ctx->negotiated_cipher; }
    }
    pthread_mutex_unlock(&ctx->mu);
    aspf_c32_priv_tls_release(ctx);
    return ASPF_C32_TLS_OK;
}

int32_t aspf_c32_tls_get_alpn(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_ERR_NOT_FOUND;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_get_alpn(ctx->ck_handle, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    int32_t rc = ASPF_C32_ERR_NOT_FOUND;
    pthread_mutex_lock(&ctx->mu);
    if (ctx->conn_ready != 0u && ctx->negotiated_alpn != NULL && ctx->negotiated_alpn_len > 0u) {
        *out_len = ctx->negotiated_alpn_len;
        if (out_buf == NULL || out_cap < ctx->negotiated_alpn_len) {
            rc = ASPF_C32_ERR_BUFFER_TOO_SMALL;
        } else {
            memcpy(out_buf, ctx->negotiated_alpn, (size_t)ctx->negotiated_alpn_len);
            rc = ASPF_C32_OK;
        }
    }
    pthread_mutex_unlock(&ctx->mu);
    aspf_c32_priv_tls_release(ctx);
    return rc;
}

int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_C32_ERR_INVALID;
    }
    *out_len = 0u;
    c32_tls_t *ctx = aspf_c32_priv_tls_acquire(handle);
    if (ctx == NULL) {
        return ASPF_C32_ERR_NOT_FOUND;
    }
    if (ctx->ck_handle != 0u) {
        int32_t rc = aspf_ck_tls_copy_peer_cert(ctx->ck_handle, index, out_buf, out_cap, out_len);
        aspf_c32_priv_tls_release(ctx);
        return rc;
    }
    CFDataRef cdata = NULL;
    pthread_mutex_lock(&ctx->mu);
    if (ctx->peer_certs != NULL) {
        CFIndex cnt = CFArrayGetCount(ctx->peer_certs);
        if (cnt > 0 && (uint64_t)index < (uint64_t)cnt) {
            cdata = (CFDataRef)CFArrayGetValueAtIndex(ctx->peer_certs, (CFIndex)index);
            if (cdata != NULL) {
                CFRetain(cdata);
            }
        }
    }
    pthread_mutex_unlock(&ctx->mu);
    aspf_c32_priv_tls_release(ctx);
    if (cdata == NULL) {
        return ASPF_C32_ERR_NOT_FOUND;
    }
    int32_t rc = aspf_c32_priv_copy_cfdata_out(cdata, out_buf, out_cap, out_len);
    CFRelease(cdata);
    return rc;
}


#else /* !defined(__APPLE__) || defined(ASPF_C32_FORCE_STUB) */

int32_t aspf_c32_tls_handshake(
    uint64_t handle, const uint8_t *in_buf, uint32_t in_len,
    uint32_t *out_consumed, uint32_t *out_missing,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)in_buf; (void)in_len; (void)out_buf; (void)out_cap;
    if (out_consumed != NULL) { *out_consumed = 0u; }
    if (out_missing != NULL) { *out_missing = 0u; }
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_shutdown(
    uint64_t handle, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_encrypt(
    uint64_t handle, const uint8_t *plain, uint32_t plain_len,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)plain; (void)plain_len; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_decrypt(
    uint64_t handle, const uint8_t *in_buf, uint32_t in_len,
    uint32_t *out_consumed, uint32_t *out_missing,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)in_buf; (void)in_len; (void)out_buf; (void)out_cap;
    if (out_consumed != NULL) { *out_consumed = 0u; }
    if (out_missing != NULL) { *out_missing = 0u; }
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_get_info(
    uint64_t handle, uint32_t *out_protocol, uint32_t *out_cipher_suite, uint32_t *out_ready
) {
    (void)handle;
    if (out_protocol != NULL) { *out_protocol = 0u; }
    if (out_cipher_suite != NULL) { *out_cipher_suite = 0u; }
    if (out_ready != NULL) { *out_ready = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_get_alpn(
    uint64_t handle, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle, uint32_t index, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)index; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
