/*
 * Clean-room MIT/Apache-2.0 synchronous memory-BIO TLS 1.0-1.3 backend backed
 * by Apple `Network.framework` (`nw_protocol_tls` + `sec_protocol_options_t`)
 * on both macOS and iOS (`!TARGET_OS_OSX`).
 *
 * Bridges the raw ciphertext byte contract of `aspf_c32_tls_*` onto
 * `Network.framework` through a private in-process non-blocking TCP loopback
 * (`127.0.0.1:0`) single-accept proxy socket (the listener is closed/cancelled
 * immediately after accepting the single local connection) pumped on a private
 * serial `dispatch_queue_t`.
 *
 * Lock ordering (strictly acyclic): `io_mu` -> `mu` -> `g_tls_mu`.
 * Blocking/external calls (`poll`, `read`, `write`, `nw_*`, `SecTrust*`,
 * `aspf_c32_priv_tls_unref`) are never invoked while holding `mu` or `g_tls_mu`.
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

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define C32_TLS_TAG_MASK    0xFF00000000000000ULL
#define C32_TLS_TAG         0x5400000000000000ULL /* 'T' */
#define C32_TLS_GEN_SHIFT   24u
#define C32_TLS_GEN_MASK    0xFFFFFFFFULL
#define C32_TLS_IDX_MASK    0x00FFFFFFULL
#define C32_TLS_MAX_SLOTS   4096u
#define C32_TLS_GEN_MAX     0xFFFFFFFEu
#define C32_TLS_GEN_RETIRED 0xFFFFFFFFu
#define C32_TLS_FREE_END    UINT32_MAX

#define C32_TLS_FLAGS_MASK \
    (ASPF_C32_TLS_FLAG_MANUAL_VERIFY | ASPF_C32_TLS_FLAG_SERVER | \
     ASPF_C32_TLS_FLAG_ANCHORS_ONLY | ASPF_C32_TLS_FLAG_REQUIRE_CLIENT_CERT)

#define C32_TLS_CONNECT_TIMEOUT_MS 2000
#define C32_TLS_DESTROY_WAIT_MS    250

typedef struct {
    c32_tls_t *ptr;
    uint32_t gen;
    uint32_t next_free;
} c32_tls_slot_t;

static pthread_mutex_t g_tls_mu = PTHREAD_MUTEX_INITIALIZER;
static c32_tls_slot_t *g_tls_slots = NULL;
static uint32_t g_tls_cap = 0u;
static uint32_t g_tls_free_head = C32_TLS_FREE_END;
static uint32_t g_tls_live = 0u;

ASPF_C32_HIDDEN uint64_t aspf_c32_priv_tls_now_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0u;
    }
    return ((uint64_t)ts.tv_sec * 1000u) + ((uint64_t)ts.tv_nsec / 1000000u);
}

ASPF_C32_HIDDEN void aspf_c32_priv_tls_cond_wait_ms(pthread_cond_t *cond, pthread_mutex_t *mu, int32_t ms) {
    if (ms <= 0) {
        return;
    }
    struct timespec rel;
    rel.tv_sec = (time_t)(ms / 1000);
    rel.tv_nsec = (long)((ms % 1000) * 1000000L);
    (void)pthread_cond_timedwait_relative_np(cond, mu, &rel);
}

ASPF_C32_HIDDEN bool aspf_c32_priv_buf_append(c32_buf_t *b, const uint8_t *src, size_t n) {
    if (n == 0u) {
        return true;
    }
    if (src == NULL || n > ASPF_C32_MAX_TLS_BUF || b->len > ASPF_C32_MAX_TLS_BUF - n) {
        return false;
    }
    size_t need = b->len + n;
    if (need > b->cap) {
        size_t nc = (b->cap == 0u) ? 4096u : b->cap;
        while (nc < need) {
            if (nc > ASPF_C32_MAX_TLS_BUF / 2u) {
                nc = ASPF_C32_MAX_TLS_BUF;
                break;
            }
            nc *= 2u;
        }
        uint8_t *nb = (uint8_t *)realloc(b->data, nc);
        if (nb == NULL) {
            return false;
        }
        b->data = nb;
        b->cap = nc;
    }
    memcpy(b->data + b->len, src, n);
    b->len += n;
    return true;
}

ASPF_C32_HIDDEN void aspf_c32_priv_buf_consume(c32_buf_t *b, size_t n) {
    if (n == 0u || b->len == 0u) {
        return;
    }
    if (n >= b->len) {
        aspf_c32_priv_secure_zero(b->data, b->len);
        b->len = 0u;
        return;
    }
    memmove(b->data, b->data + n, b->len - n);
    aspf_c32_priv_secure_zero(b->data + (b->len - n), n);
    b->len -= n;
}

static void buf_free(c32_buf_t *b) {
    if (b->data != NULL) {
        aspf_c32_priv_secure_zero(b->data, b->cap);
        free(b->data);
        b->data = NULL;
    }
    b->len = 0u;
    b->cap = 0u;
}

static void tls_free_ctx(c32_tls_t *ctx) {
    if (ctx == NULL) {
        return;
    }
    if (ctx->ck_handle != 0u) {
        (void)aspf_ck_tls_destroy(ctx->ck_handle);
        ctx->ck_handle = 0u;
    }
    if (ctx->conn != NULL) {
        nw_release(ctx->conn);
        ctx->conn = NULL;
    }
    if (ctx->listener != NULL) {
        nw_release(ctx->listener);
        ctx->listener = NULL;
    }
    if (ctx->queue != NULL) {
        dispatch_release(ctx->queue);
        ctx->queue = NULL;
    }
    if (ctx->peer_fd >= 0) {
        (void)close(ctx->peer_fd);
        ctx->peer_fd = -1;
    }
    if (ctx->anchors != NULL) {
        CFRelease(ctx->anchors);
        ctx->anchors = NULL;
    }
    if (ctx->server_name_cf != NULL) {
        CFRelease(ctx->server_name_cf);
        ctx->server_name_cf = NULL;
    }
    if (ctx->peer_certs != NULL) {
        CFRelease(ctx->peer_certs);
        ctx->peer_certs = NULL;
    }
    if (ctx->negotiated_alpn != NULL) {
        free(ctx->negotiated_alpn);
        ctx->negotiated_alpn = NULL;
    }
    buf_free(&ctx->out_wire);
    buf_free(&ctx->plain_rx);
    pthread_cond_destroy(&ctx->cond);
    pthread_mutex_destroy(&ctx->mu);
    pthread_mutex_destroy(&ctx->io_mu);
    free(ctx);
}

ASPF_C32_HIDDEN bool aspf_c32_priv_tls_ref(c32_tls_t *ctx) {
    pthread_mutex_lock(&g_tls_mu);
    if (ctx->refs == 0u || ctx->refs == UINT32_MAX) {
        pthread_mutex_unlock(&g_tls_mu);
        return false;
    }
    ctx->refs += 1u;
    pthread_mutex_unlock(&g_tls_mu);
    return true;
}

ASPF_C32_HIDDEN void aspf_c32_priv_tls_unref(c32_tls_t *ctx) {
    if (ctx == NULL) {
        return;
    }
    bool should_free = false;
    pthread_mutex_lock(&g_tls_mu);
    if (ctx->refs > 0u) {
        ctx->refs -= 1u;
    }
    if (ctx->refs == 0u) {
        should_free = true;
    }
    pthread_mutex_unlock(&g_tls_mu);
    if (should_free) {
        tls_free_ctx(ctx);
    }
}

static bool tls_decode_handle(uint64_t handle, uint32_t *out_idx, uint32_t *out_gen) {
    if ((handle & C32_TLS_TAG_MASK) != C32_TLS_TAG || (handle & 0x3ULL) != 0ULL) {
        return false;
    }
    uint32_t raw_idx = (uint32_t)((handle & C32_TLS_IDX_MASK) >> 2u);
    if (raw_idx == 0u) {
        return false;
    }
    uint32_t gen = (uint32_t)((handle >> C32_TLS_GEN_SHIFT) & C32_TLS_GEN_MASK);
    if (gen == 0u || gen == C32_TLS_GEN_RETIRED) {
        return false;
    }
    *out_idx = raw_idx - 1u;
    *out_gen = gen;
    return true;
}

static uint64_t tls_encode_handle(uint32_t idx, uint32_t gen) {
    return C32_TLS_TAG | ((uint64_t)gen << C32_TLS_GEN_SHIFT) | ((uint64_t)(idx + 1u) << 2u);
}

static int32_t tls_insert_ctx(c32_tls_t *ctx, uint64_t *out_handle) {
    pthread_mutex_lock(&g_tls_mu);
    if (g_tls_free_head == C32_TLS_FREE_END) {
        if (g_tls_cap >= C32_TLS_MAX_SLOTS) {
            pthread_mutex_unlock(&g_tls_mu);
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        uint32_t new_cap = (g_tls_cap == 0u) ? 16u : (g_tls_cap * 2u);
        if (new_cap > C32_TLS_MAX_SLOTS) {
            new_cap = C32_TLS_MAX_SLOTS;
        }
        c32_tls_slot_t *ns = (c32_tls_slot_t *)realloc(
            g_tls_slots, (size_t)new_cap * sizeof(c32_tls_slot_t)
        );
        if (ns == NULL) {
            pthread_mutex_unlock(&g_tls_mu);
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        for (uint32_t i = g_tls_cap; i < new_cap; i++) {
            ns[i].ptr = NULL;
            ns[i].gen = 1u;
            ns[i].next_free = (i + 1u < new_cap) ? (i + 1u) : C32_TLS_FREE_END;
        }
        g_tls_slots = ns;
        g_tls_free_head = g_tls_cap;
        g_tls_cap = new_cap;
    }
    uint32_t idx = g_tls_free_head;
    g_tls_free_head = g_tls_slots[idx].next_free;
    uint32_t gen = g_tls_slots[idx].gen;
    g_tls_slots[idx].ptr = ctx;
    g_tls_slots[idx].next_free = C32_TLS_FREE_END;
    /* Transfer caller's initial ref to the handle table. */
    ctx->destroyed = 0u;
    g_tls_live += 1u;
    *out_handle = tls_encode_handle(idx, gen);
    pthread_mutex_unlock(&g_tls_mu);
    return ASPF_C32_TLS_OK;
}

ASPF_C32_HIDDEN c32_tls_t *aspf_c32_priv_tls_acquire(uint64_t handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!tls_decode_handle(handle, &idx, &gen)) {
        return NULL;
    }
    pthread_mutex_lock(&g_tls_mu);
    if (idx >= g_tls_cap || g_tls_slots[idx].gen != gen || g_tls_slots[idx].ptr == NULL) {
        pthread_mutex_unlock(&g_tls_mu);
        return NULL;
    }
    c32_tls_t *ctx = g_tls_slots[idx].ptr;
    if (ctx->refs == UINT32_MAX) {
        pthread_mutex_unlock(&g_tls_mu);
        return NULL;
    }
    ctx->refs += 1u;
    pthread_mutex_unlock(&g_tls_mu);
    pthread_mutex_lock(&ctx->io_mu);
    return ctx;
}

ASPF_C32_HIDDEN void aspf_c32_priv_tls_release(c32_tls_t *ctx) {
    if (ctx == NULL) {
        return;
    }
    pthread_mutex_unlock(&ctx->io_mu);
    aspf_c32_priv_tls_unref(ctx);
}

static int32_t map_osstatus_to_tls(int32_t st) {
    switch (st) {
        case errSSLClosedGraceful:
            return ASPF_C32_TLS_EXPIRED;
        case errSecHostNameMismatch:
        case errSSLHostNameMismatch:
            return ASPF_C32_TLS_ERR_HOSTNAME;
        case errSecCertificateExpired:
        case errSecCertificateNotValidYet:
        case errSSLCertExpired:
        case errSSLCertNotYetValid:
        case errSSLPeerCertExpired:
            return ASPF_C32_TLS_ERR_EXPIRED_CERT;
        case errSecNotTrusted:
        case errSecCertificateRevoked:
        case errSecCertificateValidityPeriodTooLong:
        case errSSLXCertChainInvalid:
        case errSSLUnknownRootCert:
        case errSSLNoRootCert:
        case errSSLBadCert:
        case errSSLPeerBadCert:
        case errSSLPeerUnsupportedCert:
        case errSSLPeerCertRevoked:
        case errSSLPeerCertUnknown:
        case errSSLPeerUnknownCA:
            return ASPF_C32_TLS_ERR_UNTRUSTED;
        case errSSLNegotiation:
        case errSSLBadCipherSuite:
        case errSSLPeerProtocolVersion:
        case errSSLPeerInsufficientSecurity:
        case errSSLWeakPeerEphemeralDHKey:
            return ASPF_C32_TLS_ERR_ALGO;
        case errSSLBadRecordMac:
        case errSSLDecryptionFail:
        case errSSLPeerBadRecordMac:
        case errSSLPeerDecryptionFail:
        case errSSLPeerDecryptError:
        case errSSLCrypto:
            return ASPF_C32_TLS_ERR_DECRYPT;
        case errSSLProtocol:
        case errSSLIllegalParam:
        case errSSLRecordOverflow:
        case errSSLUnexpectedRecord:
        case errSSLPeerUnexpectedMsg:
        case errSSLPeerDecodeError:
        case errSSLPeerRecordOverflow:
            return ASPF_C32_TLS_ERR_TOKEN;
        default:
            return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
}

ASPF_C32_HIDDEN int32_t aspf_c32_priv_map_nw_error(nw_error_t err, int32_t verify_osstatus) {
    if (verify_osstatus != 0) {
        return map_osstatus_to_tls(verify_osstatus);
    }
    if (err == NULL) {
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    nw_error_domain_t dom = nw_error_get_error_domain(err);
    int code = nw_error_get_error_code(err);
    if (dom == nw_error_domain_tls) {
        return map_osstatus_to_tls((int32_t)code);
    }
    if (dom == nw_error_domain_posix && (code == ECONNRESET || code == EPIPE || code == ENOTCONN)) {
        return ASPF_C32_TLS_EXPIRED;
    }
    return ASPF_C32_TLS_ERR_HANDSHAKE;
}

static void tls_store_peer_certs_from_trust(c32_tls_t *ctx, SecTrustRef trust) {
    if (trust == NULL) {
        return;
    }
    CFMutableArrayRef arr = CFArrayCreateMutable(kCFAllocatorDefault, 0, &kCFTypeArrayCallBacks);
    if (arr == NULL) {
        return;
    }
    CFArrayRef chain = NULL;
    if (__builtin_available(macOS 12.0, iOS 15.0, *)) {
        chain = SecTrustCopyCertificateChain(trust);
    }
    if (chain != NULL) {
        CFIndex cnt = CFArrayGetCount(chain);
        for (CFIndex i = 0; i < cnt && i < (CFIndex)ASPF_C32_MAX_CHAIN; i++) {
            SecCertificateRef cert = (SecCertificateRef)CFArrayGetValueAtIndex(chain, i);
            if (cert != NULL) {
                CFDataRef der = SecCertificateCopyData(cert);
                if (der != NULL) {
                    CFArrayAppendValue(arr, der);
                    CFRelease(der);
                }
            }
        }
        CFRelease(chain);
    }
    pthread_mutex_lock(&ctx->mu);
    if (ctx->peer_certs != NULL) {
        CFRelease(ctx->peer_certs);
    }
    ctx->peer_certs = arr;
    pthread_mutex_unlock(&ctx->mu);
}

static void tls_capture_ready_metadata(c32_tls_t *ctx, nw_connection_t conn) {
    nw_protocol_definition_t tls_def = nw_protocol_copy_tls_definition();
    if (tls_def == NULL) {
        return;
    }
    nw_protocol_metadata_t pmeta = nw_connection_copy_protocol_metadata(conn, tls_def);
    nw_release(tls_def);
    if (pmeta == NULL) {
        return;
    }
    sec_protocol_metadata_t smeta = nw_tls_copy_sec_protocol_metadata(pmeta);
    nw_release(pmeta);
    if (smeta == NULL) {
        return;
    }

    uint32_t proto = 0u;
    uint32_t cipher = 0u;
    if (__builtin_available(macOS 10.15, iOS 13.0, *)) {
        proto = (uint32_t)sec_protocol_metadata_get_negotiated_tls_protocol_version(smeta);
        cipher = (uint32_t)sec_protocol_metadata_get_negotiated_tls_ciphersuite(smeta);
    }

    char *alpn_copy = NULL;
    uint32_t alpn_len = 0u;
    if (__builtin_available(macOS 15.5, iOS 18.5, *)) {
        const char *alpn = sec_protocol_metadata_copy_negotiated_protocol(smeta);
        if (alpn != NULL) {
            size_t n = strlen(alpn);
            if (n > 0u && n <= ASPF_C32_MAX_ALPN_LEN) {
                alpn_copy = (char *)malloc(n + 1u);
                if (alpn_copy != NULL) {
                    memcpy(alpn_copy, alpn, n + 1u);
                    alpn_len = (uint32_t)n;
                }
            }
            free((void *)alpn);
        }
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        const char *alpn = sec_protocol_metadata_get_negotiated_protocol(smeta);
#pragma clang diagnostic pop
        if (alpn != NULL) {
            size_t n = strlen(alpn);
            if (n > 0u && n <= ASPF_C32_MAX_ALPN_LEN) {
                alpn_copy = (char *)malloc(n + 1u);
                if (alpn_copy != NULL) {
                    memcpy(alpn_copy, alpn, n + 1u);
                    alpn_len = (uint32_t)n;
                }
            }
        }
    }

    pthread_mutex_lock(&ctx->mu);
    ctx->negotiated_protocol = proto;
    ctx->negotiated_cipher = cipher;
    if (ctx->negotiated_alpn != NULL) {
        free(ctx->negotiated_alpn);
        ctx->negotiated_alpn = NULL;
        ctx->negotiated_alpn_len = 0u;
    }
    ctx->negotiated_alpn = alpn_copy;
    ctx->negotiated_alpn_len = alpn_len;
    bool need_certs = (ctx->peer_certs == NULL || CFArrayGetCount(ctx->peer_certs) == 0);
    pthread_mutex_unlock(&ctx->mu);

    if (need_certs) {
        CFMutableArrayRef arr = CFArrayCreateMutable(kCFAllocatorDefault, 0, &kCFTypeArrayCallBacks);
        if (arr != NULL) {
            sec_protocol_metadata_access_peer_certificate_chain(smeta, ^(sec_certificate_t sc) {
                if (CFArrayGetCount(arr) >= (CFIndex)ASPF_C32_MAX_CHAIN) {
                    return;
                }
                SecCertificateRef cert = sec_certificate_copy_ref(sc);
                if (cert != NULL) {
                    CFDataRef der = SecCertificateCopyData(cert);
                    CFRelease(cert);
                    if (der != NULL) {
                        CFArrayAppendValue(arr, der);
                        CFRelease(der);
                    }
                }
            });
            pthread_mutex_lock(&ctx->mu);
            if (ctx->peer_certs == NULL || CFArrayGetCount(ctx->peer_certs) == 0) {
                if (ctx->peer_certs != NULL) {
                    CFRelease(ctx->peer_certs);
                }
                ctx->peer_certs = arr;
            } else {
                CFRelease(arr);
            }
            pthread_mutex_unlock(&ctx->mu);
        }
    }

    sec_release(smeta);
}

ASPF_C32_HIDDEN void aspf_c32_priv_tls_arm_receive(c32_tls_t *ctx) {
    nw_connection_t conn = NULL;
    pthread_mutex_lock(&ctx->mu);
    if (ctx->rx_armed != 0u || ctx->closing != 0u || ctx->conn_ready == 0u ||
        ctx->conn_failed != 0u || ctx->conn_cancelled != 0u || ctx->peer_closed != 0u ||
        ctx->conn == NULL || ctx->plain_rx.len >= ASPF_C32_MAX_TLS_BUF) {
        pthread_mutex_unlock(&ctx->mu);
        return;
    }
    ctx->rx_armed = 1u;
    conn = ctx->conn;
    nw_retain(conn);
    pthread_mutex_unlock(&ctx->mu);

    if (!aspf_c32_priv_tls_ref(ctx)) {
        nw_release(conn);
        pthread_mutex_lock(&ctx->mu);
        ctx->rx_armed = 0u;
        pthread_mutex_unlock(&ctx->mu);
        return;
    }

    nw_connection_receive(
        conn,
        1u,
        65536u,
        ^(dispatch_data_t content, nw_content_context_t context, bool is_complete, nw_error_t error) {
            (void)context;
            bool rearm = false;
            pthread_mutex_lock(&ctx->mu);
            ctx->rx_armed = 0u;
            if (content != NULL && ctx->closing == 0u) {
                __block bool append_ok = true;
                (void)dispatch_data_apply(
                    content,
                    ^bool(dispatch_data_t region, size_t offset, const void *buffer, size_t size) {
                        (void)region;
                        (void)offset;
                        if (size > 0u && !aspf_c32_priv_buf_append(&ctx->plain_rx, (const uint8_t *)buffer, size)) {
                            append_ok = false;
                            return false;
                        }
                        return true;
                    }
                );
                if (!append_ok && ctx->rx_err == ASPF_C32_TLS_OK) {
                    ctx->rx_err = ASPF_C32_TLS_ERR_NOMEM;
                }
            }
            if (error != NULL) {
                int32_t mapped = aspf_c32_priv_map_nw_error(error, 0);
                if (mapped == ASPF_C32_TLS_EXPIRED) {
                    ctx->peer_closed = 1u;
                } else if (ctx->rx_err == ASPF_C32_TLS_OK) {
                    ctx->rx_err = (mapped == ASPF_C32_TLS_ERR_HANDSHAKE) ? ASPF_C32_TLS_ERR_DECRYPT : mapped;
                }
            } else if (is_complete && content == NULL) {
                ctx->peer_closed = 1u;
            } else if (is_complete && content != NULL) {
                /* Final chunk with FIN/close_notify. */
                ctx->peer_closed = 1u;
            } else if (ctx->closing == 0u && ctx->conn_failed == 0u && ctx->conn_cancelled == 0u &&
                       ctx->rx_err == ASPF_C32_TLS_OK && ctx->plain_rx.len < ASPF_C32_MAX_TLS_BUF) {
                rearm = true;
            }
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);

            if (rearm) {
                aspf_c32_priv_tls_arm_receive(ctx);
            }
            nw_release(conn);
            aspf_c32_priv_tls_unref(ctx);
        }
    );
}

static bool tls_attach_connection(c32_tls_t *ctx, nw_connection_t conn) {
    if (!aspf_c32_priv_tls_ref(ctx)) {
        return false;
    }
    pthread_mutex_lock(&ctx->mu);
    if (ctx->conn != NULL) {
        pthread_mutex_unlock(&ctx->mu);
        aspf_c32_priv_tls_unref(ctx);
        return false;
    }
    nw_retain(conn);
    ctx->conn = conn;
    ctx->conn_has_ref = 1u;
    ctx->conn_attached = 1u;
    pthread_cond_broadcast(&ctx->cond);
    pthread_mutex_unlock(&ctx->mu);

    nw_connection_set_queue(conn, ctx->queue);
    nw_connection_set_state_changed_handler(conn, ^(nw_connection_state_t state, nw_error_t error) {
        if (state == nw_connection_state_ready) {
            tls_capture_ready_metadata(ctx, conn);
            pthread_mutex_lock(&ctx->mu);
            ctx->conn_ready = 1u;
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
            aspf_c32_priv_tls_arm_receive(ctx);
        } else if (state == nw_connection_state_failed) {
            pthread_mutex_lock(&ctx->mu);
            if (ctx->conn_err == ASPF_C32_TLS_OK) {
                ctx->conn_err = aspf_c32_priv_map_nw_error(error, ctx->verify_osstatus);
            }
            ctx->conn_failed = 1u;
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
        } else if (state == nw_connection_state_waiting && error != NULL) {
            bool dom_is_tls = (nw_error_get_error_domain(error) == nw_error_domain_tls);
            pthread_mutex_lock(&ctx->mu);
            if (dom_is_tls || ctx->verify_osstatus != 0) {
                if (ctx->conn_err == ASPF_C32_TLS_OK) {
                    ctx->conn_err = aspf_c32_priv_map_nw_error(error, ctx->verify_osstatus);
                }
                ctx->conn_failed = 1u;
                pthread_cond_broadcast(&ctx->cond);
            }
            pthread_mutex_unlock(&ctx->mu);
        } else if (state == nw_connection_state_cancelled) {
            bool drop_ref = false;
            pthread_mutex_lock(&ctx->mu);
            ctx->conn_cancelled = 1u;
            if (ctx->conn_has_ref != 0u) {
                ctx->conn_has_ref = 0u;
                drop_ref = true;
            }
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
            nw_connection_set_state_changed_handler(conn, NULL);
            if (drop_ref) {
                aspf_c32_priv_tls_unref(ctx);
            }
        }
    });
    nw_connection_start(conn);
    return true;
}

static void tls_cancel_async(c32_tls_t *ctx, int32_t wait_ms) {
    nw_connection_t conn = NULL;
    nw_listener_t listener = NULL;
    int fd = -1;
    pthread_mutex_lock(&ctx->mu);
    ctx->closing = 1u;
    fd = ctx->peer_fd;
    if (ctx->conn != NULL) {
        conn = ctx->conn;
        nw_retain(conn);
    }
    if (ctx->listener != NULL) {
        listener = ctx->listener;
        nw_retain(listener);
    }
    pthread_cond_broadcast(&ctx->cond);
    pthread_mutex_unlock(&ctx->mu);

    if (fd >= 0) {
        (void)shutdown(fd, SHUT_RDWR);
    }
    if (listener != NULL) {
        nw_listener_cancel(listener);
        nw_release(listener);
    }
    if (conn != NULL) {
        nw_connection_force_cancel(conn);
        nw_release(conn);
    }

    if (wait_ms > 0) {
        uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)wait_ms;
        pthread_mutex_lock(&ctx->mu);
        while ((ctx->conn_has_ref != 0u && ctx->conn_cancelled == 0u) ||
               (ctx->listener_has_ref != 0u && ctx->listener_cancelled == 0u)) {
            uint64_t now = aspf_c32_priv_tls_now_ms();
            if (now >= deadline) {
                break;
            }
            int32_t rem = (int32_t)(deadline - now);
            if (rem > 50) { rem = 50; }
            aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, rem);
        }
        pthread_mutex_unlock(&ctx->mu);
    }
}

static bool tls_configure_socket(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) {
        return false;
    }
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, (socklen_t)sizeof(one));
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, (socklen_t)sizeof(one));
    return true;
}

static int32_t tls_load_pfx_identity(
    const uint8_t *pfx,
    uint32_t pfx_len,
    const uint8_t *pass,
    uint32_t pass_len,
    sec_identity_t *out_ident
) {
    *out_ident = NULL;
    if (pfx == NULL || pfx_len == 0u || pfx_len > ASPF_C32_MAX_PFX_LEN ||
        !aspf_c32_priv_cf_index_fits_u32(pfx_len)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (pass_len > 65536u || (pass_len > 0u && pass == NULL)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (__builtin_available(macOS 15.0, iOS 18.0, *)) {
        CFDataRef pdata = CFDataCreate(kCFAllocatorDefault, pfx, (CFIndex)pfx_len);
        if (pdata == NULL) {
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        CFStringRef pass_cf = CFStringCreateWithBytes(
            kCFAllocatorDefault,
            (pass_len > 0u) ? pass : &aspf_c32_priv_empty_byte,
            (CFIndex)pass_len,
            kCFStringEncodingUTF8,
            false
        );
        if (pass_cf == NULL) {
            CFRelease(pdata);
            return ASPF_C32_TLS_ERR_INVALID;
        }
        const void *keys[2] = { kSecImportExportPassphrase, kSecImportToMemoryOnly };
        const void *vals[2] = { pass_cf, kCFBooleanTrue };
        CFDictionaryRef opts = CFDictionaryCreate(
            kCFAllocatorDefault, keys, vals, 2,
            &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
        );
        CFRelease(pass_cf);
        if (opts == NULL) {
            CFRelease(pdata);
            return ASPF_C32_TLS_ERR_NOMEM;
        }
        CFArrayRef items = NULL;
        OSStatus st = SecPKCS12Import(pdata, opts, &items);
        CFRelease(opts);
        CFRelease(pdata);
        if (st != errSecSuccess || items == NULL) {
            if (items != NULL) { CFRelease(items); }
            return ASPF_C32_TLS_ERR_INVALID;
        }
        sec_identity_t found = NULL;
        CFIndex n = CFArrayGetCount(items);
        for (CFIndex i = 0; i < n; i++) {
            CFTypeRef elem = CFArrayGetValueAtIndex(items, i);
            if (elem == NULL || CFGetTypeID(elem) != CFDictionaryGetTypeID()) {
                continue;
            }
            CFDictionaryRef dict = (CFDictionaryRef)elem;
            SecIdentityRef sid = (SecIdentityRef)CFDictionaryGetValue(dict, kSecImportItemIdentity);
            if (sid != NULL && CFGetTypeID(sid) == SecIdentityGetTypeID()) {
                CFArrayRef chain = (CFArrayRef)CFDictionaryGetValue(dict, kSecImportItemCertChain);
                if (chain != NULL && CFGetTypeID(chain) == CFArrayGetTypeID() &&
                    CFArrayGetCount(chain) > 0) {
                    found = sec_identity_create_with_certificates(sid, chain);
                } else {
                    found = sec_identity_create(sid);
                }
                break;
            }
        }
        CFRelease(items);
        if (found == NULL) {
            return ASPF_C32_TLS_ERR_INVALID;
        }
        *out_ident = found;
        return ASPF_C32_TLS_OK;
    }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

static bool map_wire_ver(uint32_t wire, uint16_t *out_ver) {
    switch (wire) {
        case 0x0301u:
        case 0x0302u:
        case 0x0303u:
        case 0x0304u:
            *out_ver = (uint16_t)wire;
            return true;
        default:
            return false;
    }
}

static bool validate_alpn_wire(const uint8_t *wire, uint32_t wire_len) {
    if (wire_len == 0u) {
        return true;
    }
    if (wire == NULL || wire_len > ASPF_C32_MAX_ALPN_LEN) {
        return false;
    }
    uint32_t off = 0u;
    uint32_t count = 0u;
    while (off < wire_len) {
        uint32_t n = (uint32_t)wire[off];
        off += 1u;
        if (n == 0u || n > wire_len - off || count >= ASPF_C32_MAX_ALPN_PROTOS) {
            return false;
        }
        for (uint32_t i = 0u; i < n; i++) {
            if (wire[off + i] == 0u) {
                return false;
            }
        }
        off += n;
        count += 1u;
    }
    return true;
}

static nw_parameters_t tls_build_parameters(
    c32_tls_t *ctx,
    uint16_t min_ver,
    uint16_t max_ver,
    const char *sni_cstr,
    const uint8_t *alpn_wire,
    uint32_t alpn_wire_len,
    sec_identity_t local_ident
) {
    nw_parameters_configure_protocol_block_t cfg_tls = ^(nw_protocol_options_t tls_opts) {
        sec_protocol_options_t sopts = nw_tls_copy_sec_protocol_options(tls_opts);
        if (sopts == NULL) {
            return;
        }
        if (__builtin_available(macOS 10.15, iOS 13.0, *)) {
            sec_protocol_options_set_min_tls_protocol_version(sopts, (tls_protocol_version_t)min_ver);
            sec_protocol_options_set_max_tls_protocol_version(sopts, (tls_protocol_version_t)max_ver);
        }
        if (ctx->is_server == 0u && sni_cstr != NULL && sni_cstr[0] != '\0') {
            sec_protocol_options_set_tls_server_name(sopts, sni_cstr);
        }
        if (alpn_wire_len > 0u && alpn_wire != NULL) {
            uint32_t off = 0u;
            char proto_buf[256];
            while (off < alpn_wire_len) {
                uint32_t n = (uint32_t)alpn_wire[off++];
                memcpy(proto_buf, alpn_wire + off, (size_t)n);
                proto_buf[n] = '\0';
                sec_protocol_options_add_tls_application_protocol(sopts, proto_buf);
                off += n;
            }
        }
        if (local_ident != NULL) {
            sec_protocol_options_set_local_identity(sopts, local_ident);
        }
        if (ctx->is_server != 0u && ctx->require_client_cert != 0u) {
            sec_protocol_options_set_peer_authentication_required(sopts, true);
        }
        if (ctx->is_server == 0u || ctx->require_client_cert != 0u) {
            sec_protocol_options_set_verify_block(
                sopts,
                ^(sec_protocol_metadata_t metadata, sec_trust_t trust_ref, sec_protocol_verify_complete_t complete) {
                    (void)metadata;
                    pthread_mutex_lock(&ctx->mu);
                    bool is_closing = (ctx->closing != 0u);
                    pthread_mutex_unlock(&ctx->mu);
                    if (is_closing) {
                        complete(false);
                        return;
                    }
                    SecTrustRef trust = sec_trust_copy_ref(trust_ref);
                    if (trust != NULL) {
                        tls_store_peer_certs_from_trust(ctx, trust);
                    }
                    if (ctx->manual_verify != 0u) {
                        if (trust != NULL) { CFRelease(trust); }
                        complete(true);
                        return;
                    }
                    if (trust == NULL) {
                        pthread_mutex_lock(&ctx->mu);
                        ctx->verify_osstatus = (int32_t)errSecNotTrusted;
                        pthread_cond_broadcast(&ctx->cond);
                        pthread_mutex_unlock(&ctx->mu);
                        complete(false);
                        return;
                    }
                    /* Bind policy to configured SNI (never the 127.0.0.1 loopback proxy). */
                    SecPolicyRef pol = SecPolicyCreateSSL(ctx->is_server == 0u, ctx->server_name_cf);
                    if (pol != NULL) {
                        (void)SecTrustSetPolicies(trust, pol);
                        CFRelease(pol);
                    }
                    if (ctx->anchors != NULL) {
                        (void)SecTrustSetAnchorCertificates(trust, ctx->anchors);
                        (void)SecTrustSetAnchorCertificatesOnly(trust, ctx->anchors_only != 0u);
                    } else if (ctx->anchors_only != 0u) {
                        CFArrayRef empty = CFArrayCreate(
                            kCFAllocatorDefault, NULL, 0, &kCFTypeArrayCallBacks
                        );
                        if (empty != NULL) {
                            (void)SecTrustSetAnchorCertificates(trust, empty);
                            CFRelease(empty);
                        }
                        (void)SecTrustSetAnchorCertificatesOnly(trust, true);
                    }
                    CFErrorRef eval_err = NULL;
                    bool trusted = SecTrustEvaluateWithError(trust, &eval_err);
                    if (!trusted) {
                        int32_t code = (int32_t)errSecNotTrusted;
                        if (eval_err != NULL) {
                            CFIndex c = CFErrorGetCode(eval_err);
                            if (c >= (CFIndex)INT32_MIN && c <= (CFIndex)INT32_MAX && c != 0) {
                                code = (int32_t)c;
                            }
                        }
                        pthread_mutex_lock(&ctx->mu);
                        ctx->verify_osstatus = code;
                        pthread_cond_broadcast(&ctx->cond);
                        pthread_mutex_unlock(&ctx->mu);
                    }
                    if (eval_err != NULL) { CFRelease(eval_err); }
                    CFRelease(trust);
                    complete(trusted);
                },
                ctx->queue
            );
        }
        sec_release(sopts);
    };

    nw_parameters_configure_protocol_block_t cfg_tcp = ^(nw_protocol_options_t tcp_opts) {
        nw_tcp_options_set_no_delay(tcp_opts, true);
    };

    nw_parameters_t params = nw_parameters_create_secure_tcp(cfg_tls, cfg_tcp);
    if (params != NULL) {
        nw_parameters_set_include_peer_to_peer(params, false);
        nw_parameters_set_reuse_local_address(params, true);
    }
    return params;
}

static int32_t tls_start_client_loopback(c32_tls_t *ctx, nw_parameters_t params) {
    int listen_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (listen_fd < 0) {
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (!tls_configure_socket(listen_fd)) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_len = (uint8_t)sizeof(sin);
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;
    if (bind(listen_fd, (struct sockaddr *)&sin, (socklen_t)sizeof(sin)) < 0 ||
        listen(listen_fd, 1) < 0) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    socklen_t slen = (socklen_t)sizeof(sin);
    if (getsockname(listen_fd, (struct sockaddr *)&sin, &slen) < 0 || sin.sin_port == 0) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }

    nw_endpoint_t ep = nw_endpoint_create_address((const struct sockaddr *)&sin);
    if (ep == NULL) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    nw_connection_t conn = nw_connection_create(ep, params);
    nw_release(ep);
    if (conn == NULL) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    bool attached = tls_attach_connection(ctx, conn);
    nw_release(conn);
    if (!attached) {
        (void)close(listen_fd);
        return ASPF_C32_TLS_ERR_NOMEM;
    }

    int peer_fd = -1;
    uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)C32_TLS_CONNECT_TIMEOUT_MS;
    while (peer_fd < 0) {
        struct pollfd pfd;
        pfd.fd = listen_fd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (now >= deadline) {
            break;
        }
        int timeout = (int)(deadline - now);
        if (timeout > C32_TLS_POLL_SLICE_MS * 5) {
            timeout = C32_TLS_POLL_SLICE_MS * 5;
        }
        int pr = poll(&pfd, 1, timeout);
        if (pr < 0) {
            if (errno == EINTR) { continue; }
            break;
        }
        if (pr > 0 && (pfd.revents & POLLIN) != 0) {
            struct sockaddr_in peer_addr;
            socklen_t plen = (socklen_t)sizeof(peer_addr);
            int fd = accept(listen_fd, (struct sockaddr *)&peer_addr, &plen);
            if (fd >= 0) {
                peer_fd = fd;
                break;
            }
            if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
                break;
            }
        }
        pthread_mutex_lock(&ctx->mu);
        bool dead = (ctx->conn_failed != 0u || ctx->conn_cancelled != 0u);
        pthread_mutex_unlock(&ctx->mu);
        if (dead) {
            break;
        }
    }
    /* Close listener immediately after the single accept (or timeout/failure). */
    (void)close(listen_fd);
    if (peer_fd < 0 || !tls_configure_socket(peer_fd)) {
        if (peer_fd >= 0) { (void)close(peer_fd); }
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    ctx->peer_fd = peer_fd;
    return ASPF_C32_TLS_OK;
}

static int32_t tls_start_server_loopback(c32_tls_t *ctx, nw_parameters_t params) {
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_len = (uint8_t)sizeof(sin);
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;

    nw_endpoint_t local_ep = nw_endpoint_create_address((const struct sockaddr *)&sin);
    if (local_ep == NULL) {
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    nw_parameters_set_local_endpoint(params, local_ep);
    nw_release(local_ep);

    nw_listener_t listener = nw_listener_create(params);
    if (listener == NULL) {
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (!aspf_c32_priv_tls_ref(ctx)) {
        nw_release(listener);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    pthread_mutex_lock(&ctx->mu);
    ctx->listener = listener;
    ctx->listener_has_ref = 1u;
    pthread_mutex_unlock(&ctx->mu);

    nw_listener_set_queue(listener, ctx->queue);
    nw_listener_set_state_changed_handler(listener, ^(nw_listener_state_t state, nw_error_t error) {
        (void)error;
        if (state == nw_listener_state_ready) {
            uint16_t port = nw_listener_get_port(listener);
            pthread_mutex_lock(&ctx->mu);
            ctx->listener_port = port;
            ctx->listener_ready = 1u;
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
        } else if (state == nw_listener_state_failed) {
            pthread_mutex_lock(&ctx->mu);
            ctx->listener_failed = 1u;
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
        } else if (state == nw_listener_state_cancelled) {
            bool drop_ref = false;
            pthread_mutex_lock(&ctx->mu);
            ctx->listener_cancelled = 1u;
            if (ctx->listener_has_ref != 0u) {
                ctx->listener_has_ref = 0u;
                drop_ref = true;
            }
            pthread_cond_broadcast(&ctx->cond);
            pthread_mutex_unlock(&ctx->mu);
            nw_listener_set_state_changed_handler(listener, NULL);
            nw_listener_set_new_connection_handler(listener, NULL);
            if (drop_ref) {
                aspf_c32_priv_tls_unref(ctx);
            }
        }
    });
    nw_listener_set_new_connection_handler(listener, ^(nw_connection_t incoming) {
        pthread_mutex_lock(&ctx->mu);
        bool accept_ok = (ctx->conn == NULL && ctx->closing == 0u);
        pthread_mutex_unlock(&ctx->mu);
        if (!accept_ok) {
            nw_connection_force_cancel(incoming);
            return;
        }
        /* Single-accept proxy: cancel listener immediately. */
        nw_listener_cancel(listener);
        if (!tls_attach_connection(ctx, incoming)) {
            nw_connection_force_cancel(incoming);
        }
    });
    nw_listener_start(listener);

    uint64_t deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)C32_TLS_CONNECT_TIMEOUT_MS;
    uint16_t port = 0u;
    pthread_mutex_lock(&ctx->mu);
    while (ctx->listener_ready == 0u && ctx->listener_failed == 0u && ctx->listener_cancelled == 0u) {
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (now >= deadline) { break; }
        int32_t rem = (int32_t)(deadline - now);
        if (rem > 20) { rem = 20; }
        aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, rem);
    }
    if (ctx->listener_ready != 0u) {
        port = ctx->listener_port;
    }
    pthread_mutex_unlock(&ctx->mu);
    if (port == 0u) {
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }

    int peer_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (peer_fd < 0 || !tls_configure_socket(peer_fd)) {
        if (peer_fd >= 0) { (void)close(peer_fd); }
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    sin.sin_port = htons(port);
    int cr = connect(peer_fd, (struct sockaddr *)&sin, (socklen_t)sizeof(sin));
    if (cr < 0 && errno != EINPROGRESS) {
        (void)close(peer_fd);
        return ASPF_C32_TLS_ERR_HANDSHAKE;
    }
    if (cr < 0) {
        struct pollfd pfd;
        pfd.fd = peer_fd;
        pfd.events = POLLOUT;
        pfd.revents = 0;
        int pr = poll(&pfd, 1, C32_TLS_CONNECT_TIMEOUT_MS);
        int so_err = 0;
        socklen_t elen = (socklen_t)sizeof(so_err);
        if (pr <= 0 || getsockopt(peer_fd, SOL_SOCKET, SO_ERROR, &so_err, &elen) < 0 || so_err != 0) {
            (void)close(peer_fd);
            return ASPF_C32_TLS_ERR_HANDSHAKE;
        }
    }
    ctx->peer_fd = peer_fd;

    /* Wait for single-accept connection to attach. */
    deadline = aspf_c32_priv_tls_now_ms() + (uint64_t)C32_TLS_CONNECT_TIMEOUT_MS;
    bool attached = false;
    pthread_mutex_lock(&ctx->mu);
    while (ctx->conn_attached == 0u && ctx->listener_failed == 0u) {
        uint64_t now = aspf_c32_priv_tls_now_ms();
        if (now >= deadline) { break; }
        int32_t rem = (int32_t)(deadline - now);
        if (rem > 20) { rem = 20; }
        aspf_c32_priv_tls_cond_wait_ms(&ctx->cond, &ctx->mu, rem);
    }
    attached = (ctx->conn_attached != 0u);
    pthread_mutex_unlock(&ctx->mu);
    return attached ? ASPF_C32_TLS_OK : ASPF_C32_TLS_ERR_HANDSHAKE;
}

static int32_t tls_wrap_ck_handle(uint64_t ck_h, bool is_server, uint64_t *out_handle) {
    c32_tls_t *ctx = (c32_tls_t *)calloc(1u, sizeof(c32_tls_t));
    if (ctx == NULL) {
        (void)aspf_ck_tls_destroy(ck_h);
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    ctx->peer_fd = -1;
    ctx->ck_handle = ck_h;
    ctx->refs = 1u;
    ctx->is_server = is_server ? 1u : 0u;
    if (pthread_mutex_init(&ctx->io_mu, NULL) != 0) {
        (void)aspf_ck_tls_destroy(ck_h); free(ctx); return ASPF_C32_TLS_ERR_NOMEM;
    }
    if (pthread_mutex_init(&ctx->mu, NULL) != 0) {
        pthread_mutex_destroy(&ctx->io_mu); (void)aspf_ck_tls_destroy(ck_h); free(ctx); return ASPF_C32_TLS_ERR_NOMEM;
    }
    if (pthread_cond_init(&ctx->cond, NULL) != 0) {
        pthread_mutex_destroy(&ctx->mu); pthread_mutex_destroy(&ctx->io_mu); (void)aspf_ck_tls_destroy(ck_h); free(ctx); return ASPF_C32_TLS_ERR_NOMEM;
    }
    int32_t rc = tls_insert_ctx(ctx, out_handle);
    if (rc != ASPF_C32_TLS_OK) { aspf_c32_priv_tls_unref(ctx); }
    return rc;
}

int32_t aspf_c32_tls_create_ex(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t flags,
    const uint8_t *alpn_wire,
    uint32_t alpn_wire_len,
    const uint8_t *anchors_blob,
    uint32_t anchors_blob_len,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const uint8_t *identity_pfx,
    uint32_t identity_pfx_len,
    const uint8_t *identity_pass,
    uint32_t identity_pass_len,
    uint64_t *out_handle
) {
    if (out_handle == NULL) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    *out_handle = 0u;
    if ((flags & ~C32_TLS_FLAGS_MASK) != 0u) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    if (server_name_len > ASPF_C32_MAX_HOSTNAME || (server_name_len > 0u && server_name == NULL)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }
    for (uint32_t i = 0u; i < server_name_len; i++) {
        if (server_name[i] == '\0') {
            return ASPF_C32_TLS_ERR_INVALID;
        }
    }
    if (!validate_alpn_wire(alpn_wire, alpn_wire_len)) {
        return ASPF_C32_TLS_ERR_INVALID;
    }

    bool is_server = (flags & ASPF_C32_TLS_FLAG_SERVER) != 0u;
    if (is_server && identity_pfx_len == 0u) {
        return ASPF_C32_TLS_ERR_INVALID;
    }

    uint32_t eff_min = (min_ver == 0u)
        ? ((max_ver != 0u && max_ver < 0x0303u) ? max_ver : 0x0303u)
        : min_ver;
    uint32_t eff_max = (max_ver == 0u)
        ? ((min_ver != 0u && min_ver > 0x0304u) ? min_ver : 0x0304u)
        : max_ver;
    uint16_t min_v = 0x0303u;
    uint16_t max_v = 0x0304u;
    if (eff_min > eff_max || !map_wire_ver(eff_min, &min_v) || !map_wire_ver(eff_max, &max_v)) {
        return ASPF_C32_TLS_ERR_ALGO;
    }

    CFMutableArrayRef anchors = NULL;
    if (anchor_count > 0u) {
        if (anchor_count > ASPF_C32_MAX_ANCHORS) {
            return ASPF_C32_TLS_ERR_INVALID;
        }
        const uint8_t *ptrs[ASPF_C32_MAX_ANCHORS];
        if (aspf_c32_priv_unpack_flat_blob(
                anchors_blob, anchors_blob_len, anchor_lens, anchor_count,
                ASPF_C32_MAX_ANCHORS, ptrs) != ASPF_C32_OK) {
            return ASPF_C32_TLS_ERR_INVALID;
        }
        int32_t arc = aspf_c32_priv_build_cert_array(ptrs, anchor_lens, anchor_count, &anchors);
        if (arc != ASPF_C32_OK) {
            return (arc == ASPF_C32_ERR_NOMEM) ? ASPF_C32_TLS_ERR_NOMEM : ASPF_C32_TLS_ERR_INVALID;
        }
    } else if (anchors_blob_len != 0u) {
        return ASPF_C32_TLS_ERR_INVALID;
    }

    if (!is_server && min_v == 0x0304u && max_v == 0x0304u && identity_pfx_len == 0u && aspf_ck_available() != 0) {
        uint64_t ck_h = 0u;
        int32_t crc = aspf_ck_tls_client_create(
            server_name, server_name_len,
            ((flags & ASPF_C32_TLS_FLAG_MANUAL_VERIFY) != 0u) ? 1u : 0u,
            alpn_wire, alpn_wire_len, anchors_blob, anchors_blob_len, anchor_lens, anchor_count,
            ((flags & ASPF_C32_TLS_FLAG_ANCHORS_ONLY) != 0u) ? 1u : 0u, &ck_h
        );
        if (anchors != NULL) { CFRelease(anchors); }
        return (crc == ASPF_C32_TLS_OK) ? tls_wrap_ck_handle(ck_h, false, out_handle) : crc;
    }

    sec_identity_t local_ident = NULL;
    if (identity_pfx_len > 0u) {
        int32_t irc = tls_load_pfx_identity(
            identity_pfx, identity_pfx_len, identity_pass, identity_pass_len, &local_ident
        );
        if (irc != ASPF_C32_TLS_OK && is_server && identity_pass_len == 0u &&
            (flags & ASPF_C32_TLS_FLAG_REQUIRE_CLIENT_CERT) == 0u &&
            max_v >= 0x0304u && aspf_ck_available() != 0) {
            uint8_t *cblob = NULL; uint32_t cblob_len = 0u; uint32_t *clens = NULL; uint32_t ccount = 0u;
            uint8_t seed[32];
            if (aspf_c32_priv_parse_ed25519_pfx(identity_pfx, identity_pfx_len, &cblob, &cblob_len, &clens, &ccount, seed)) {
                uint64_t ck_h = 0u;
                int32_t src = aspf_ck_tls_server_create(cblob, cblob_len, clens, ccount, seed, 32u, alpn_wire, alpn_wire_len, &ck_h);
                aspf_c32_priv_secure_zero(seed, sizeof(seed));
                free(cblob); free(clens);
                if (src == ASPF_C32_TLS_OK) {
                    if (anchors != NULL) { CFRelease(anchors); }
                    return tls_wrap_ck_handle(ck_h, true, out_handle);
                }
            }
        }
        if (irc != ASPF_C32_TLS_OK) {
            if (anchors != NULL) { CFRelease(anchors); }
            return irc;
        }
    }

    c32_tls_t *ctx = (c32_tls_t *)calloc(1u, sizeof(c32_tls_t));
    if (ctx == NULL) {
        if (local_ident != NULL) { sec_release(local_ident); }
        if (anchors != NULL) { CFRelease(anchors); }
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    ctx->peer_fd = -1;
    ctx->refs = 1u;
    if (pthread_mutex_init(&ctx->io_mu, NULL) != 0) {
        free(ctx);
        if (local_ident != NULL) { sec_release(local_ident); }
        if (anchors != NULL) { CFRelease(anchors); }
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    if (pthread_mutex_init(&ctx->mu, NULL) != 0) {
        pthread_mutex_destroy(&ctx->io_mu);
        free(ctx);
        if (local_ident != NULL) { sec_release(local_ident); }
        if (anchors != NULL) { CFRelease(anchors); }
        return ASPF_C32_TLS_ERR_NOMEM;
    }
    if (pthread_cond_init(&ctx->cond, NULL) != 0) {
        pthread_mutex_destroy(&ctx->mu);
        pthread_mutex_destroy(&ctx->io_mu);
        free(ctx);
        if (local_ident != NULL) { sec_release(local_ident); }
        if (anchors != NULL) { CFRelease(anchors); }
        return ASPF_C32_TLS_ERR_NOMEM;
    }

    ctx->manual_verify = ((flags & ASPF_C32_TLS_FLAG_MANUAL_VERIFY) != 0u) ? 1u : 0u;
    ctx->is_server = is_server ? 1u : 0u;
    ctx->anchors_only = ((flags & ASPF_C32_TLS_FLAG_ANCHORS_ONLY) != 0u) ? 1u : 0u;
    ctx->require_client_cert = ((flags & ASPF_C32_TLS_FLAG_REQUIRE_CLIENT_CERT) != 0u) ? 1u : 0u;
    ctx->anchors = anchors;

    char sni_buf[ASPF_C32_MAX_HOSTNAME + 1u];
    sni_buf[0] = '\0';
    if (server_name_len > 0u) {
        memcpy(sni_buf, server_name, (size_t)server_name_len);
        sni_buf[server_name_len] = '\0';
        ctx->server_name_cf = CFStringCreateWithBytes(
            kCFAllocatorDefault, (const UInt8 *)server_name, (CFIndex)server_name_len,
            kCFStringEncodingUTF8, false
        );
        if (ctx->server_name_cf == NULL) {
            if (local_ident != NULL) { sec_release(local_ident); }
            aspf_c32_priv_tls_unref(ctx);
            return ASPF_C32_TLS_ERR_INVALID;
        }
    }

    ctx->queue = dispatch_queue_create("com.portfactory.c32.tls", DISPATCH_QUEUE_SERIAL);
    if (ctx->queue == NULL) {
        if (local_ident != NULL) { sec_release(local_ident); }
        aspf_c32_priv_tls_unref(ctx);
        return ASPF_C32_TLS_ERR_NOMEM;
    }

    nw_parameters_t params = tls_build_parameters(
        ctx, min_v, max_v, sni_buf, alpn_wire, alpn_wire_len, local_ident
    );
    if (local_ident != NULL) {
        sec_release(local_ident);
    }
    if (params == NULL) {
        aspf_c32_priv_tls_unref(ctx);
        return ASPF_C32_TLS_ERR_NOMEM;
    }

    int32_t rc = is_server
        ? tls_start_server_loopback(ctx, params)
        : tls_start_client_loopback(ctx, params);
    nw_release(params);
    if (rc != ASPF_C32_TLS_OK) {
        tls_cancel_async(ctx, C32_TLS_DESTROY_WAIT_MS);
        aspf_c32_priv_tls_unref(ctx);
        return rc;
    }

    rc = tls_insert_ctx(ctx, out_handle);
    if (rc != ASPF_C32_TLS_OK) {
        tls_cancel_async(ctx, C32_TLS_DESTROY_WAIT_MS);
        aspf_c32_priv_tls_unref(ctx);
    }
    return rc;
}

int32_t aspf_c32_tls_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t manual_verify,
    uint64_t *out_handle
) {
    uint32_t flags = (manual_verify != 0u) ? ASPF_C32_TLS_FLAG_MANUAL_VERIFY : 0u;
    return aspf_c32_tls_create_ex(
        server_name, server_name_len, min_ver, max_ver, flags,
        NULL, 0u, NULL, 0u, NULL, 0u, NULL, 0u, NULL, 0u, out_handle
    );
}

int32_t aspf_c32_tls_destroy(uint64_t handle) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!tls_decode_handle(handle, &idx, &gen)) {
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    pthread_mutex_lock(&g_tls_mu);
    if (idx >= g_tls_cap || g_tls_slots[idx].gen != gen || g_tls_slots[idx].ptr == NULL) {
        pthread_mutex_unlock(&g_tls_mu);
        return ASPF_C32_TLS_ERR_HANDLE;
    }
    c32_tls_t *ctx = g_tls_slots[idx].ptr;
    g_tls_slots[idx].ptr = NULL;
    if (g_tls_slots[idx].gen >= C32_TLS_GEN_MAX) {
        g_tls_slots[idx].gen = C32_TLS_GEN_RETIRED;
    } else {
        g_tls_slots[idx].gen += 1u;
        g_tls_slots[idx].next_free = g_tls_free_head;
        g_tls_free_head = idx;
    }
    if (g_tls_live > 0u) {
        g_tls_live -= 1u;
    }
    ctx->destroyed = 1u;
    pthread_mutex_unlock(&g_tls_mu);

    tls_cancel_async(ctx, C32_TLS_DESTROY_WAIT_MS);
    aspf_c32_priv_tls_unref(ctx);
    return ASPF_C32_TLS_OK;
}

uint32_t aspf_c32_tls_live_count(void) {
    pthread_mutex_lock(&g_tls_mu);
    uint32_t n = g_tls_live;
    pthread_mutex_unlock(&g_tls_mu);
    return n;
}

__attribute__((destructor))
static void c32_tls_atexit_cleanup(void) {
    pthread_mutex_lock(&g_tls_mu);
    c32_tls_slot_t *slots = g_tls_slots;
    uint32_t cap = g_tls_cap;
    g_tls_slots = NULL;
    g_tls_cap = 0u;
    g_tls_free_head = C32_TLS_FREE_END;
    g_tls_live = 0u;
    pthread_mutex_unlock(&g_tls_mu);

    for (uint32_t i = 0u; i < cap; i++) {
        if (slots[i].ptr != NULL) {
            c32_tls_t *ctx = slots[i].ptr;
            tls_cancel_async(ctx, 20);
            aspf_c32_priv_tls_unref(ctx);
        }
    }
    free(slots);
}

#else /* !defined(__APPLE__) || defined(ASPF_C32_FORCE_STUB) */

int32_t aspf_c32_tls_create(
    const char *server_name, uint32_t server_name_len,
    uint32_t min_ver, uint32_t max_ver, uint32_t manual_verify, uint64_t *out_handle
) {
    (void)server_name; (void)server_name_len; (void)min_ver; (void)max_ver; (void)manual_verify;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_create_ex(
    const char *server_name, uint32_t server_name_len,
    uint32_t min_ver, uint32_t max_ver, uint32_t flags,
    const uint8_t *alpn_wire, uint32_t alpn_wire_len,
    const uint8_t *anchors_blob, uint32_t anchors_blob_len,
    const uint32_t *anchor_lens, uint32_t anchor_count,
    const uint8_t *identity_pfx, uint32_t identity_pfx_len,
    const uint8_t *identity_pass, uint32_t identity_pass_len,
    uint64_t *out_handle
) {
    (void)server_name; (void)server_name_len; (void)min_ver; (void)max_ver; (void)flags;
    (void)alpn_wire; (void)alpn_wire_len; (void)anchors_blob; (void)anchors_blob_len;
    (void)anchor_lens; (void)anchor_count; (void)identity_pfx; (void)identity_pfx_len;
    (void)identity_pass; (void)identity_pass_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

int32_t aspf_c32_tls_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

uint32_t aspf_c32_tls_live_count(void) {
    return 0u;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
