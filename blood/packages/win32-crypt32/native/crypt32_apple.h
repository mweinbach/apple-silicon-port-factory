#ifndef ASPF_CRYPT32_APPLE_H
#define ASPF_CRYPT32_APPLE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ABI contract version returned by `aspf_c32_abi_version`. */
#define ASPF_C32_ABI_VERSION 1u

/* Bounded limits guarding DER parsing and chain/anchor flattening. */
#define ASPF_C32_MAX_DER_LEN (1024u * 1024u)
#define ASPF_C32_MAX_CHAIN 64u
#define ASPF_C32_MAX_ANCHORS 256u
#define ASPF_C32_MAX_HOSTNAME 1024u

/* Status codes returned by all `aspf_c32_*` helpers. */
enum {
    ASPF_C32_OK = 0,
    ASPF_C32_ERR_INVALID = -1,
    ASPF_C32_ERR_BUFFER_TOO_SMALL = -2,
    ASPF_C32_ERR_NOMEM = -3,
    ASPF_C32_ERR_INTERNAL = -4,
    ASPF_C32_ERR_UNSUPPORTED = -5
};

/* Verification flags accepted by `aspf_c32_verify_chain_flat`. */
enum {
    ASPF_C32_VERIFY_SSL = 1u << 0,
    ASPF_C32_VERIFY_ALLOW_NETWORK = 1u << 1
};

/* Return `ASPF_C32_ABI_VERSION` (`1`). */
uint32_t aspf_c32_abi_version(void);

/*
 * Validate a single DER-encoded X.509 certificate with Apple
 * `SecCertificateCreateWithData` and optionally extract its UTF-8 subject
 * summary (without trailing NUL) and big-endian serial number bytes.
 *
 * Passing `subj_len != NULL` with `subj_buf == NULL` (or `subj_cap` too small)
 * writes the required UTF-8 byte length into `*subj_len` and returns
 * `ASPF_C32_ERR_BUFFER_TOO_SMALL` (same for `serial_len`). Passing both pointer
 * and length output as `NULL` skips retrieving that field.
 */
int32_t aspf_c32_cert_validate_and_info(
    const uint8_t *der,
    uint32_t der_len,
    char *subj_buf,
    uint32_t subj_cap,
    uint32_t *subj_len,
    uint8_t *serial_buf,
    uint32_t serial_cap,
    uint32_t *serial_len
);

/*
 * Evaluate a DER-encoded X.509 certificate chain (`ders[0]` = leaf, optional
 * intermediates in `ders[1..count)`) via Apple `SecTrustEvaluateWithError`.
 *
 * Always disables network fetches (`SecTrustSetNetworkFetchAllowed(trust, false)`).
 * Uses `SecPolicyCreateSSL(true, hostname)` when `hostname_len > 0`, otherwise
 * `SecPolicyCreateBasicX509()`. When `anchors_only != 0`, only `anchors` (or an
 * empty anchor set when `anchor_count == 0`) are trusted. Sets `*out_trusted`
 * to `1` strictly when `SecTrustEvaluateWithError` returns `true`, else `0`.
 */
int32_t aspf_c32_verify_chain(
    const uint8_t *const *ders,
    const uint32_t *lens,
    uint32_t count,
    const uint8_t *const *anchors,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t *out_trusted
);

/*
 * Flat-buffer counterpart to `aspf_c32_verify_chain` avoiding nested pointer
 * arrays across the Blood FFI boundary. `certs_blob` holds `cert_count`
 * concatenated DER certificates whose exact lengths sum to `certs_blob_len`
 * (and likewise for `anchors_blob` / `anchor_lens` / `anchor_count`).
 *
 * `flags` is a bitmask of `ASPF_C32_VERIFY_*`. Network fetch stays disabled
 * unless `ASPF_C32_VERIFY_ALLOW_NETWORK` is explicitly set. When
 * `out_osstatus != NULL`, receives `0` on trust or the `CFErrorGetCode` value
 * reported by `SecTrustEvaluateWithError` on rejection.
 */
int32_t aspf_c32_verify_chain_flat(
    const uint8_t *certs_blob,
    uint32_t certs_blob_len,
    const uint32_t *cert_lens,
    uint32_t cert_count,
    const uint8_t *anchors_blob,
    uint32_t anchors_blob_len,
    const uint32_t *anchor_lens,
    uint32_t anchor_count,
    const char *hostname,
    uint32_t hostname_len,
    uint32_t anchors_only,
    uint32_t flags,
    uint32_t *out_trusted,
    int32_t *out_osstatus
);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_CRYPT32_APPLE_H */
