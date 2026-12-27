// SPDX-License-Identifier: MIT OR Apache-2.0
// Public C11 ABI for the tiny Apple CryptoKit / Security.framework Swift bridge
// (`libaspf_cryptokit.a`). Uses strictly public Apple SDK APIs (`CryptoKit`,
// `Security.framework`) with zero private SPI and zero hand-rolled primitives.
#ifndef ASPF_CRYPTOKIT_H
#define ASPF_CRYPTOKIT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Status codes returned by ChaCha20-Poly1305 AEAD functions. */
enum {
    ASPF_CK_OK = 0,
    ASPF_CK_ERR_INVALID = -1,
    ASPF_CK_ERR_AUTH = -2,
    ASPF_CK_ERR_BUFFER_TOO_SMALL = -3,
    ASPF_CK_ERR_NOMEM = -4,
    ASPF_CK_ERR_UNAVAILABLE = -5,
    ASPF_CK_ERR_INTERNAL = -6
};

/* Strong archive-anchor symbol referenced by `port-runner` / `port-ios-host`. */
int32_t aspf_ck_link_anchor(void);

/* Returns `1` when the real Apple CryptoKit bridge is linked, `0` for the weak stub. */
int32_t aspf_ck_available(void);

/*
 * RFC 8439 ChaCha20-Poly1305 seal via `CryptoKit.ChaChaPoly.seal`.
 * Writes `ciphertext || tag` (exact length `plain_len + 16`) into `out`.
 * Requires `key_len == 32`, `nonce_len == 12`, and `out_len != NULL`.
 */
int32_t aspf_ck_chachapoly_seal(
    const uint8_t *key,
    uint32_t key_len,
    const uint8_t *nonce,
    uint32_t nonce_len,
    const uint8_t *aad,
    uint32_t aad_len,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * RFC 8439 ChaCha20-Poly1305 open via `CryptoKit.ChaChaPoly.open`.
 * Returns `ASPF_CK_ERR_AUTH` on authentication failure without writing plaintext.
 * Requires `key_len == 32`, `nonce_len == 12`, `tag_len == 16`, and `out_len != NULL`.
 */
int32_t aspf_ck_chachapoly_open(
    const uint8_t *key,
    uint32_t key_len,
    const uint8_t *nonce,
    uint32_t nonce_len,
    const uint8_t *aad,
    uint32_t aad_len,
    const uint8_t *ct,
    uint32_t ct_len,
    const uint8_t *tag,
    uint32_t tag_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * RFC 8446 TLS 1.3 memory-BIO server (Ed25519 leaf identity) and client
 * (supporting Ed25519 via CryptoKit plus ECDSA/RSA-PSS via SecKeyVerifySignature
 * and chain evaluation via SecTrustEvaluateWithError).
 *
 * Status codes mirror `ASPF_C32_TLS_*` (`0` OK, `1` CONTINUE, `2` INCOMPLETE,
 * `3` EXPIRED, `-1` INVALID, `-2` HANDLE, `-3` BUFFER, `-4` NOMEM,
 * `-5` UNSUPPORTED, `-6` TOKEN, `-7` UNTRUSTED, `-8` EXPIRED_CERT,
 * `-9` HOSTNAME, `-10` HANDSHAKE, `-11` ALGO, `-12` DECRYPT).
 */
int32_t aspf_ck_tls_server_create(
    const uint8_t *certs_blob,
    uint32_t certs_blob_len,
    const uint32_t *cert_lens,
    uint32_t cert_count,
    const uint8_t *ed25519_seed,
    uint32_t seed_len,
    const uint8_t *alpn_wire,
    uint32_t alpn_wire_len,
    uint64_t *out_handle
);

int32_t aspf_ck_tls_client_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t manual_verify,
    const uint8_t *alpn_wire,
    uint32_t alpn_wire_len,
    const uint8_t *anchors_blob,
    uint32_t anchors_blob_len,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    uint32_t anchors_only,
    uint64_t *out_handle
);

int32_t aspf_ck_tls_destroy(uint64_t handle);
uint32_t aspf_ck_tls_live_count(void);

int32_t aspf_ck_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

int32_t aspf_ck_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

int32_t aspf_ck_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

int32_t aspf_ck_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

int32_t aspf_ck_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
);

/* Mirror `ASPF_C32_{OK,ERR_INVALID,ERR_BUFFER_TOO_SMALL,ERR_NOT_FOUND}`. */
int32_t aspf_ck_tls_get_alpn(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

int32_t aspf_ck_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_CRYPTOKIT_H */
