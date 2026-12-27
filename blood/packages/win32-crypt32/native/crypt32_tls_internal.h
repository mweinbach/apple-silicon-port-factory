#ifndef ASPF_CRYPT32_TLS_INTERNAL_H
#define ASPF_CRYPT32_TLS_INTERNAL_H

#include "crypt32_internal.h"
#include "crypt32_ck_bridge.h"

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

#include <pthread.h>
#include <CoreFoundation/CoreFoundation.h>
#include <Network/Network.h>
#include <Security/Security.h>
#include <dispatch/dispatch.h>

#define C32_TLS_IO_TIMEOUT_MS      2000
#define C32_TLS_POLL_SLICE_MS      2
#define C32_TLS_FLIGHT_SETTLE_MS   12
#define C32_TLS_WAIT_MORE_MS       80
#define C32_TLS_DECRYPT_IDLE_MS    100
#define C32_TLS_TLS13_FIN_WAIT_MS  200

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
} c32_buf_t;

typedef struct {
    pthread_mutex_t io_mu;
    pthread_mutex_t mu;
    pthread_cond_t cond;

    /* Protected by `g_tls_mu`. */
    uint32_t refs;
    uint8_t destroyed;

    /* Immutable after creation. */
    uint8_t manual_verify;
    uint8_t is_server;
    uint8_t anchors_only;
    uint8_t require_client_cert;
    CFMutableArrayRef anchors;
    CFStringRef server_name_cf;
    dispatch_queue_t queue;

    /* Owned by handle until `tls_free_ctx` (fd is never closed while `refs > 0`). */
    int peer_fd;
    /* Non-zero when backed by `libaspf_cryptokit.a` RFC 8446 TLS 1.3 (Ed25519). */
    uint64_t ck_handle;

    /* Protected by `io_mu`. */
    c32_buf_t out_wire;
    uint8_t handshake_done;
    uint8_t client_hello_emitted;
    uint8_t closed;
    uint8_t fd_eof;

    /* Protected by `mu`. */
    nw_listener_t listener;
    nw_connection_t conn;
    uint16_t listener_port;
    uint8_t listener_ready;
    uint8_t listener_failed;
    uint8_t listener_has_ref;
    uint8_t listener_cancelled;
    uint8_t conn_has_ref;
    uint8_t conn_ready;
    uint8_t conn_failed;
    uint8_t conn_cancelled;
    uint8_t conn_attached;
    uint8_t closing;
    uint8_t rx_armed;
    uint8_t peer_closed;
    uint8_t send_done;
    int32_t send_err;
    int32_t rx_err;
    int32_t conn_err;
    int32_t verify_osstatus;
    uint32_t negotiated_protocol;
    uint32_t negotiated_cipher;
    char *negotiated_alpn;
    uint32_t negotiated_alpn_len;
    CFMutableArrayRef peer_certs;
    c32_buf_t plain_rx;
} c32_tls_t;

ASPF_C32_HIDDEN uint64_t aspf_c32_priv_tls_now_ms(void);
ASPF_C32_HIDDEN void aspf_c32_priv_tls_cond_wait_ms(pthread_cond_t *cond, pthread_mutex_t *mu, int32_t ms);
ASPF_C32_HIDDEN bool aspf_c32_priv_buf_append(c32_buf_t *b, const uint8_t *src, size_t n);
ASPF_C32_HIDDEN void aspf_c32_priv_buf_consume(c32_buf_t *b, size_t n);
ASPF_C32_HIDDEN bool aspf_c32_priv_tls_ref(c32_tls_t *ctx);
ASPF_C32_HIDDEN void aspf_c32_priv_tls_unref(c32_tls_t *ctx);
ASPF_C32_HIDDEN c32_tls_t *aspf_c32_priv_tls_acquire(uint64_t handle);
ASPF_C32_HIDDEN void aspf_c32_priv_tls_release(c32_tls_t *ctx);
ASPF_C32_HIDDEN int32_t aspf_c32_priv_map_nw_error(nw_error_t err, int32_t verify_osstatus);
ASPF_C32_HIDDEN void aspf_c32_priv_tls_arm_receive(c32_tls_t *ctx);
ASPF_C32_HIDDEN bool aspf_c32_priv_parse_ed25519_pfx(
    const uint8_t *pfx,
    uint32_t pfx_len,
    uint8_t **out_certs_blob,
    uint32_t *out_certs_blob_len,
    uint32_t **out_cert_lens,
    uint32_t *out_cert_count,
    uint8_t out_seed[32]
);

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */

#endif /* ASPF_CRYPT32_TLS_INTERNAL_H */
