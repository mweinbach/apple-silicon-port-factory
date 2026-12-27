// SPDX-License-Identifier: MIT OR Apache-2.0
// Fail-closed `__attribute__((weak))` defaults for `aspf_ck_*` (so standalone
// `blood test packages/win32-crypt32` and `win32-crypt-extra` link cleanly
// without `libaspf_cryptokit.a`), `aspf_c32_*` forwarding wrappers, and strict
// RFC 7292 unencrypted MAC-less PKCS#12 v3 Ed25519 extraction for TLS 1.3.

#define __STDC_WANT_LIB_EXT1__ 1
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "crypt32_internal.h"
#include "crypt32_ck_bridge.h"

#include <stdlib.h>
#include <string.h>

#if defined(__GNUC__) || defined(__clang__)
#define ASPF_CK_WEAK __attribute__((weak))
#else
#define ASPF_CK_WEAK
#endif

ASPF_CK_WEAK int32_t aspf_ck_available(void) {
    return 0;
}

ASPF_CK_WEAK int32_t aspf_ck_chachapoly_seal(
    const uint8_t *key, uint32_t key_len,
    const uint8_t *nonce, uint32_t nonce_len,
    const uint8_t *aad, uint32_t aad_len,
    const uint8_t *plain, uint32_t plain_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)key; (void)key_len; (void)nonce; (void)nonce_len;
    (void)aad; (void)aad_len; (void)plain; (void)plain_len;
    (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_CK_ERR_UNAVAILABLE;
}

ASPF_CK_WEAK int32_t aspf_ck_chachapoly_open(
    const uint8_t *key, uint32_t key_len,
    const uint8_t *nonce, uint32_t nonce_len,
    const uint8_t *aad, uint32_t aad_len,
    const uint8_t *ct, uint32_t ct_len,
    const uint8_t *tag, uint32_t tag_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)key; (void)key_len; (void)nonce; (void)nonce_len;
    (void)aad; (void)aad_len; (void)ct; (void)ct_len;
    (void)tag; (void)tag_len; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_CK_ERR_UNAVAILABLE;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_server_create(
    const uint8_t *certs_blob, uint32_t certs_blob_len,
    const uint32_t *cert_lens, uint32_t cert_count,
    const uint8_t *ed25519_seed, uint32_t seed_len,
    const uint8_t *alpn_wire, uint32_t alpn_wire_len,
    uint64_t *out_handle
) {
    (void)certs_blob; (void)certs_blob_len; (void)cert_lens; (void)cert_count;
    (void)ed25519_seed; (void)seed_len; (void)alpn_wire; (void)alpn_wire_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_client_create(
    const char *server_name, uint32_t server_name_len,
    uint32_t manual_verify,
    const uint8_t *alpn_wire, uint32_t alpn_wire_len,
    const uint8_t *anchors_blob, uint32_t anchors_blob_len,
    const uint32_t *anchor_lens, uint32_t anchor_count,
    uint32_t anchors_only, uint64_t *out_handle
) {
    (void)server_name; (void)server_name_len; (void)manual_verify;
    (void)alpn_wire; (void)alpn_wire_len; (void)anchors_blob; (void)anchors_blob_len;
    (void)anchor_lens; (void)anchor_count; (void)anchors_only;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK uint32_t aspf_ck_tls_live_count(void) {
    return 0u;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_handshake(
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

ASPF_CK_WEAK int32_t aspf_ck_tls_shutdown(
    uint64_t handle, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_encrypt(
    uint64_t handle, const uint8_t *plain, uint32_t plain_len,
    uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)plain; (void)plain_len; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_decrypt(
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

ASPF_CK_WEAK int32_t aspf_ck_tls_get_info(
    uint64_t handle, uint32_t *out_protocol, uint32_t *out_cipher_suite, uint32_t *out_ready
) {
    (void)handle;
    if (out_protocol != NULL) { *out_protocol = 0u; }
    if (out_cipher_suite != NULL) { *out_cipher_suite = 0u; }
    if (out_ready != NULL) { *out_ready = 0u; }
    return ASPF_C32_TLS_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_get_alpn(
    uint64_t handle, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

ASPF_CK_WEAK int32_t aspf_ck_tls_copy_peer_cert(
    uint64_t handle, uint32_t index, uint8_t *out_buf, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)index; (void)out_buf; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_C32_ERR_UNSUPPORTED;
}

static int32_t map_ck_aead_rc(int32_t rc) {
    switch (rc) {
        case ASPF_CK_OK: return ASPF_C32_OK;
        case ASPF_CK_ERR_INVALID: return ASPF_C32_ERR_INVALID;
        case ASPF_CK_ERR_AUTH: return ASPF_C32_ERR_AUTH;
        case ASPF_CK_ERR_BUFFER_TOO_SMALL: return ASPF_C32_ERR_BUFFER_TOO_SMALL;
        case ASPF_CK_ERR_NOMEM: return ASPF_C32_ERR_NOMEM;
        case ASPF_CK_ERR_UNAVAILABLE: return ASPF_C32_ERR_UNSUPPORTED;
        default: return ASPF_C32_ERR_INTERNAL;
    }
}

int32_t aspf_c32_ck_available(void) {
    return aspf_ck_available();
}

int32_t aspf_c32_chachapoly_seal(
    const uint8_t *key, uint32_t key_len,
    const uint8_t *nonce, uint32_t nonce_len,
    const uint8_t *aad, uint32_t aad_len,
    const uint8_t *plain, uint32_t plain_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    return map_ck_aead_rc(aspf_ck_chachapoly_seal(
        key, key_len, nonce, nonce_len, aad, aad_len,
        plain, plain_len, out, out_cap, out_len
    ));
}

int32_t aspf_c32_chachapoly_open(
    const uint8_t *key, uint32_t key_len,
    const uint8_t *nonce, uint32_t nonce_len,
    const uint8_t *aad, uint32_t aad_len,
    const uint8_t *ct, uint32_t ct_len,
    const uint8_t *tag, uint32_t tag_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    return map_ck_aead_rc(aspf_ck_chachapoly_open(
        key, key_len, nonce, nonce_len, aad, aad_len,
        ct, ct_len, tag, tag_len, out, out_cap, out_len
    ));
}

#if defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB)

static bool der_tlv(
    const uint8_t *buf, size_t len, size_t *pos,
    uint8_t *out_tag, const uint8_t **out_val, size_t *out_vlen
) {
    if (*pos >= len) { return false; }
    uint8_t tag = buf[(*pos)++];
    if (*pos >= len) { return false; }
    uint8_t b0 = buf[(*pos)++];
    size_t vlen = 0u;
    if (b0 < 0x80u) {
        vlen = b0;
    } else {
        size_t nb = (size_t)(b0 & 0x7Fu);
        if (nb == 0u || nb > 4u || len - *pos < nb || buf[*pos] == 0u) { return false; }
        for (size_t i = 0u; i < nb; i++) {
            vlen = (vlen << 8u) | buf[(*pos)++];
        }
        if (vlen < 0x80u) { return false; }
    }
    if (len - *pos < vlen) { return false; }
    *out_tag = tag;
    *out_val = buf + *pos;
    *out_vlen = vlen;
    *pos += vlen;
    return true;
}

static bool bytes_eq(const uint8_t *a, size_t alen, const uint8_t *b, size_t blen) {
    return alen == blen && (alen == 0u || memcmp(a, b, alen) == 0);
}

static bool unwrap_data_content_info(
    const uint8_t *buf, size_t len, const uint8_t **out_val, size_t *out_len
) {
    static const uint8_t oid_data[] = { 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01 };
    size_t p = 0u;
    uint8_t t = 0u;
    const uint8_t *oid = NULL, *ctx0 = NULL, *oct = NULL;
    size_t oid_n = 0u, ctx0_n = 0u, oct_n = 0u;
    if (!der_tlv(buf, len, &p, &t, &oid, &oid_n) || t != 0x06u ||
        !bytes_eq(oid, oid_n, oid_data, sizeof(oid_data))) {
        return false;
    }
    if (!der_tlv(buf, len, &p, &t, &ctx0, &ctx0_n) || t != 0xA0u || p != len) {
        return false;
    }
    size_t cp = 0u;
    if (!der_tlv(ctx0, ctx0_n, &cp, &t, &oct, &oct_n) || t != 0x04u || cp != ctx0_n) {
        return false;
    }
    *out_val = oct;
    *out_len = oct_n;
    return true;
}

static bool parse_ed25519_pkcs8(const uint8_t *buf, size_t len, uint8_t out_seed[32]) {
    static const uint8_t oid_ed25519[] = { 0x2B, 0x65, 0x70 };
    size_t p = 0u;
    uint8_t t = 0u;
    const uint8_t *ver = NULL, *alg = NULL, *pk = NULL;
    size_t ver_n = 0u, alg_n = 0u, pk_n = 0u;
    if (!der_tlv(buf, len, &p, &t, &ver, &ver_n) || t != 0x02u || ver_n != 1u || ver[0] > 1u) {
        return false;
    }
    if (!der_tlv(buf, len, &p, &t, &alg, &alg_n) || t != 0x30u) { return false; }
    size_t ap = 0u;
    const uint8_t *oid = NULL;
    size_t oid_n = 0u;
    if (!der_tlv(alg, alg_n, &ap, &t, &oid, &oid_n) || t != 0x06u || ap != alg_n ||
        !bytes_eq(oid, oid_n, oid_ed25519, sizeof(oid_ed25519))) {
        return false;
    }
    if (!der_tlv(buf, len, &p, &t, &pk, &pk_n) || t != 0x04u) { return false; }
    size_t kp = 0u;
    const uint8_t *raw = NULL;
    size_t raw_n = 0u;
    if (!der_tlv(pk, pk_n, &kp, &t, &raw, &raw_n) || t != 0x04u || kp != pk_n || raw_n != 32u) {
        return false;
    }
    memcpy(out_seed, raw, 32u);
    return true;
}

ASPF_C32_HIDDEN bool aspf_c32_priv_parse_ed25519_pfx(
    const uint8_t *pfx,
    uint32_t pfx_len,
    uint8_t **out_certs_blob,
    uint32_t *out_certs_blob_len,
    uint32_t **out_cert_lens,
    uint32_t *out_cert_count,
    uint8_t out_seed[32]
) {
    static const uint8_t oid_key_bag[] = { 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x01 };
    static const uint8_t oid_cert_bag[] = { 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x03 };
    static const uint8_t oid_x509[] = { 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x16, 0x01 };

    *out_certs_blob = NULL;
    *out_certs_blob_len = 0u;
    *out_cert_lens = NULL;
    *out_cert_count = 0u;
    if (pfx == NULL || pfx_len == 0u || pfx_len > ASPF_C32_MAX_PFX_LEN) { return false; }

    size_t p = 0u;
    uint8_t t = 0u;
    const uint8_t *seq = NULL, *ver = NULL, *auth_ci = NULL, *as_oct = NULL, *as_seq = NULL;
    size_t seq_n = 0u, ver_n = 0u, auth_ci_n = 0u, as_oct_n = 0u, as_seq_n = 0u;
    if (!der_tlv(pfx, (size_t)pfx_len, &p, &t, &seq, &seq_n) || t != 0x30u || p != (size_t)pfx_len) {
        return false;
    }
    size_t sp = 0u;
    if (!der_tlv(seq, seq_n, &sp, &t, &ver, &ver_n) || t != 0x02u || ver_n != 1u || ver[0] != 3u) {
        return false;
    }
    if (!der_tlv(seq, seq_n, &sp, &t, &auth_ci, &auth_ci_n) || t != 0x30u || sp != seq_n) {
        return false; /* Require exact 2 fields (reject MAC-bearing PFX here). */
    }
    if (!unwrap_data_content_info(auth_ci, auth_ci_n, &as_oct, &as_oct_n)) { return false; }
    size_t ap = 0u;
    if (!der_tlv(as_oct, as_oct_n, &ap, &t, &as_seq, &as_seq_n) || t != 0x30u || ap != as_oct_n) {
        return false;
    }

    const uint8_t *cert_ptrs[ASPF_C32_MAX_CHAIN];
    uint32_t cert_lens[ASPF_C32_MAX_CHAIN];
    uint32_t n_certs = 0u;
    uint64_t total_cert_bytes = 0u;
    bool has_seed = false;
    uint8_t seed_tmp[32];
    memset(seed_tmp, 0, sizeof(seed_tmp));

    size_t ip = 0u;
    while (ip < as_seq_n) {
        const uint8_t *ci = NULL, *sc_oct = NULL, *sc_seq = NULL;
        size_t ci_n = 0u, sc_oct_n = 0u, sc_seq_n = 0u;
        if (!der_tlv(as_seq, as_seq_n, &ip, &t, &ci, &ci_n) || t != 0x30u) { goto fail; }
        if (!unwrap_data_content_info(ci, ci_n, &sc_oct, &sc_oct_n)) { goto fail; }
        size_t op = 0u;
        if (!der_tlv(sc_oct, sc_oct_n, &op, &t, &sc_seq, &sc_seq_n) || t != 0x30u || op != sc_oct_n) {
            goto fail;
        }
        size_t bp = 0u;
        while (bp < sc_seq_n) {
            const uint8_t *bag = NULL, *bid = NULL, *bval = NULL;
            size_t bag_n = 0u, bid_n = 0u, bval_n = 0u;
            if (!der_tlv(sc_seq, sc_seq_n, &bp, &t, &bag, &bag_n) || t != 0x30u) { goto fail; }
            size_t gp = 0u;
            if (!der_tlv(bag, bag_n, &gp, &t, &bid, &bid_n) || t != 0x06u) { goto fail; }
            if (!der_tlv(bag, bag_n, &gp, &t, &bval, &bval_n) || t != 0xA0u) { goto fail; }
            if (gp < bag_n) {
                const uint8_t *attrs = NULL;
                size_t attrs_n = 0u;
                if (!der_tlv(bag, bag_n, &gp, &t, &attrs, &attrs_n) || t != 0x31u || gp != bag_n) {
                    goto fail;
                }
            }
            if (bytes_eq(bid, bid_n, oid_key_bag, sizeof(oid_key_bag))) {
                const uint8_t *pki = NULL;
                size_t pki_n = 0u, vp = 0u;
                if (has_seed) { goto fail; }
                if (!der_tlv(bval, bval_n, &vp, &t, &pki, &pki_n) || t != 0x30u || vp != bval_n) {
                    goto fail;
                }
                if (!parse_ed25519_pkcs8(pki, pki_n, seed_tmp)) { goto fail; }
                has_seed = true;
            } else if (bytes_eq(bid, bid_n, oid_cert_bag, sizeof(oid_cert_bag))) {
                const uint8_t *cb = NULL, *cid = NULL, *c0 = NULL, *der = NULL;
                size_t cb_n = 0u, cid_n = 0u, c0_n = 0u, der_n = 0u, vp = 0u, qp = 0u, xp = 0u;
                if (n_certs >= ASPF_C32_MAX_CHAIN) { goto fail; }
                if (!der_tlv(bval, bval_n, &vp, &t, &cb, &cb_n) || t != 0x30u || vp != bval_n) {
                    goto fail;
                }
                if (!der_tlv(cb, cb_n, &qp, &t, &cid, &cid_n) || t != 0x06u ||
                    !bytes_eq(cid, cid_n, oid_x509, sizeof(oid_x509))) {
                    goto fail;
                }
                if (!der_tlv(cb, cb_n, &qp, &t, &c0, &c0_n) || t != 0xA0u || qp != cb_n) {
                    goto fail;
                }
                if (!der_tlv(c0, c0_n, &xp, &t, &der, &der_n) || t != 0x04u || xp != c0_n ||
                    der_n == 0u || der_n > ASPF_C32_MAX_DER_LEN) {
                    goto fail;
                }
                cert_ptrs[n_certs] = der;
                cert_lens[n_certs] = (uint32_t)der_n;
                n_certs += 1u;
                total_cert_bytes += (uint64_t)der_n;
                if (total_cert_bytes > (uint64_t)ASPF_C32_MAX_PFX_LEN) { goto fail; }
            }
        }
    }

    if (!has_seed || n_certs == 0u) { goto fail; }
    uint8_t *blob = (uint8_t *)malloc((size_t)total_cert_bytes);
    uint32_t *lens = (uint32_t *)malloc((size_t)n_certs * sizeof(uint32_t));
    if (blob == NULL || lens == NULL) {
        free(blob);
        free(lens);
        goto fail;
    }
    size_t off = 0u;
    for (uint32_t i = 0u; i < n_certs; i++) {
        memcpy(blob + off, cert_ptrs[i], (size_t)cert_lens[i]);
        off += (size_t)cert_lens[i];
        lens[i] = cert_lens[i];
    }
    memcpy(out_seed, seed_tmp, 32u);
    aspf_c32_priv_secure_zero(seed_tmp, sizeof(seed_tmp));
    *out_certs_blob = blob;
    *out_certs_blob_len = (uint32_t)total_cert_bytes;
    *out_cert_lens = lens;
    *out_cert_count = n_certs;
    return true;

fail:
    aspf_c32_priv_secure_zero(seed_tmp, sizeof(seed_tmp));
    return false;
}

#endif /* defined(__APPLE__) && !defined(ASPF_C32_FORCE_STUB) */
