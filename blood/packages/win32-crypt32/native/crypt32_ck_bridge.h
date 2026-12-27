// SPDX-License-Identifier: MIT OR Apache-2.0
// Internal C11 declarations mirroring `blood/native/cryptokit/aspf_cryptokit.h`.
// Fail-closed `__attribute__((weak))` definitions live in `crypt32_ck_stub.c`;
// real builds (`port-runner`, `port-ios-host`) override them with strong
// `@_cdecl` definitions compiled from `blood/native/cryptokit/*.swift`.
#ifndef ASPF_CRYPT32_CK_BRIDGE_H
#define ASPF_CRYPT32_CK_BRIDGE_H

#include <stdint.h>

enum {
    ASPF_CK_OK = 0,
    ASPF_CK_ERR_INVALID = -1,
    ASPF_CK_ERR_AUTH = -2,
    ASPF_CK_ERR_BUFFER_TOO_SMALL = -3,
    ASPF_CK_ERR_NOMEM = -4,
    ASPF_CK_ERR_UNAVAILABLE = -5,
    ASPF_CK_ERR_INTERNAL = -6
};

int32_t aspf_ck_available(void);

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

#endif /* ASPF_CRYPT32_CK_BRIDGE_H */
