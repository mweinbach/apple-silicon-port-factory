#ifndef ASPF_CRYPT32_APPLE_H
#define ASPF_CRYPT32_APPLE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ABI contract version returned by `aspf_c32_abi_version`. */
#define ASPF_C32_ABI_VERSION 1u

/* Bounded limits guarding DER, CMS, PFX, hash, ALPN, and chain/anchor flattening. */
#define ASPF_C32_MAX_DER_LEN (1024u * 1024u)
#define ASPF_C32_MAX_CMS_LEN (16u * 1024u * 1024u)
#define ASPF_C32_MAX_PFX_LEN (16u * 1024u * 1024u)
#define ASPF_C32_MAX_HASH_LEN (16u * 1024u * 1024u)
#define ASPF_C32_MAX_CHAIN 64u
#define ASPF_C32_MAX_ANCHORS 256u
#define ASPF_C32_MAX_HOSTNAME 1024u
#define ASPF_C32_MAX_ALPN_LEN 4096u
#define ASPF_C32_MAX_ALPN_PROTOS 64u
#define ASPF_C32_MAX_TLS_RECORD_PAYLOAD 16384u
#define ASPF_C32_MAX_TLS_RECORD_WIRE (16384u + 2048u)
#define ASPF_C32_MAX_TLS_BUF (4u * 1024u * 1024u)
#define ASPF_C32_DPAPI_KEY_LEN 32u
#define ASPF_C32_MAX_KEYCHAIN_ACCOUNT 256u
#define ASPF_C32_KEYCHAIN_DPAPI_SERVICE "com.portfactory.dpapi"

/* Status codes returned by certificate/hash/CMS/PFX `aspf_c32_*` helpers. */
enum {
    ASPF_C32_OK = 0,
    ASPF_C32_ERR_INVALID = -1,
    ASPF_C32_ERR_BUFFER_TOO_SMALL = -2,
    ASPF_C32_ERR_NOMEM = -3,
    ASPF_C32_ERR_INTERNAL = -4,
    ASPF_C32_ERR_UNSUPPORTED = -5,
    ASPF_C32_ERR_AUTH = -6,
    ASPF_C32_ERR_NOT_FOUND = -7
};

/* Verification flags accepted by `aspf_c32_verify_chain_flat`. */
enum {
    ASPF_C32_VERIFY_SSL = 1u << 0,
    ASPF_C32_VERIFY_ALLOW_NETWORK = 1u << 1,
    ASPF_C32_VERIFY_CODESIGN = 1u << 2,
    ASPF_C32_VERIFY_TIMESTAMP = 1u << 3
};

/* One-shot digest algorithm selectors for `aspf_c32_hash` and ECDSA verify. */
enum {
    ASPF_C32_HASH_MD5 = 1u,
    ASPF_C32_HASH_SHA1 = 2u,
    ASPF_C32_HASH_SHA256 = 3u,
    ASPF_C32_HASH_SHA384 = 4u,
    ASPF_C32_HASH_SHA512 = 5u
};

/* Status codes returned by `aspf_c32_tls_*` synchronous memory-BIO TLS helpers. */
enum {
    ASPF_C32_TLS_OK = 0,
    ASPF_C32_TLS_CONTINUE = 1,
    ASPF_C32_TLS_INCOMPLETE = 2,
    ASPF_C32_TLS_EXPIRED = 3,
    ASPF_C32_TLS_RENEGOTIATE = 4,
    ASPF_C32_TLS_ERR_INVALID = -1,
    ASPF_C32_TLS_ERR_HANDLE = -2,
    ASPF_C32_TLS_ERR_BUFFER = -3,
    ASPF_C32_TLS_ERR_NOMEM = -4,
    ASPF_C32_TLS_ERR_UNSUPPORTED = -5,
    ASPF_C32_TLS_ERR_TOKEN = -6,
    ASPF_C32_TLS_ERR_UNTRUSTED = -7,
    ASPF_C32_TLS_ERR_EXPIRED_CERT = -8,
    ASPF_C32_TLS_ERR_HOSTNAME = -9,
    ASPF_C32_TLS_ERR_HANDSHAKE = -10,
    ASPF_C32_TLS_ERR_ALGO = -11,
    ASPF_C32_TLS_ERR_DECRYPT = -12
};

/* Flags accepted by `aspf_c32_tls_create_ex`. */
enum {
    ASPF_C32_TLS_FLAG_MANUAL_VERIFY = 1u << 0,
    ASPF_C32_TLS_FLAG_SERVER = 1u << 1,
    ASPF_C32_TLS_FLAG_ANCHORS_ONLY = 1u << 2,
    ASPF_C32_TLS_FLAG_REQUIRE_CLIENT_CERT = 1u << 3
};

/* Return `ASPF_C32_ABI_VERSION` (`1`). */
uint32_t aspf_c32_abi_version(void);

/*
 * Validate a single DER-encoded X.509 certificate with Apple
 * `SecCertificateCreateWithData` and optionally extract its UTF-8 subject
 * summary (without trailing NUL) and big-endian serial number bytes.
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
 * Verify an ASN.1 DER X9.62 ECDSA signature over a precomputed digest using
 * the public key of `cert_der` (`SecCertificateCopyKey` +
 * `SecKeyVerifySignature`). `hash_alg` must be `ASPF_C32_HASH_SHA1`..`SHA512`.
 * Returns `ASPF_C32_OK` when valid, `ASPF_C32_ERR_AUTH` on mismatch,
 * `ASPF_C32_ERR_UNSUPPORTED` for incompatible key/algorithm, or
 * `ASPF_C32_ERR_INVALID` for malformed inputs.
 */
int32_t aspf_c32_cert_verify_ecdsa(
    const uint8_t *cert_der,
    uint32_t cert_len,
    uint32_t hash_alg,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
);

/*
 * Evaluate a DER-encoded X.509 certificate chain (`ders[0]` = leaf, optional
 * intermediates in `ders[1..count)`) via Apple `SecTrustEvaluateWithError`.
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
 * arrays across the Blood FFI boundary. `flags` may combine one policy selector
 * (`ASPF_C32_VERIFY_SSL`, `ASPF_C32_VERIFY_CODESIGN`, or
 * `ASPF_C32_VERIFY_TIMESTAMP`; none selects Basic X.509; code-signing and
 * timestamping also evaluate under `SecPolicyCreateBasicX509()` so Windows
 * Authenticode chains are not rejected by Apple's proprietary policies, with
 * EKU and `keyUsage` enforced in Blood) with `ASPF_C32_VERIFY_ALLOW_NETWORK`.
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

/*
 * Identical to `aspf_c32_verify_chain_flat`, optionally pinning `SecTrust`'s
 * verification date via `SecTrustSetVerifyDate` to `verify_unix_secs` (UTC
 * seconds since 1970-01-01) when `has_verify_time != 0`.
 */
int32_t aspf_c32_verify_chain_flat_at(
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
    uint32_t has_verify_time,
    int64_t verify_unix_secs,
    uint32_t *out_trusted,
    int32_t *out_osstatus
);

/*
 * Compute a one-shot digest (`ASPF_C32_HASH_MD5`..`SHA512`) via Apple
 * `CommonCrypto` (`<CommonCrypto/CommonDigest.h>`).
 */
int32_t aspf_c32_hash(
    uint32_t alg,
    const uint8_t *data,
    uint32_t data_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * Validate and inspect a DER-encoded CMS/PKCS#7 message with Apple
 * `CMSDecoder` (stateless, in-memory, never touches the host Keychain; macOS).
 */
int32_t aspf_c32_cms_inspect(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t *out_num_signers,
    uint32_t *out_num_certs,
    uint32_t *out_has_content
);

/*
 * Extract the encapsulated content bytes of a DER CMS/PKCS#7 message via
 * Apple `CMSDecoder`. Returns `ASPF_C32_ERR_NOT_FOUND` for detached messages.
 */
int32_t aspf_c32_cms_copy_content(
    const uint8_t *der,
    uint32_t der_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * Extract the `cert_index`-th DER certificate from a CMS/PKCS#7 message via
 * Apple `CMSDecoderCopyAllCerts`.
 */
int32_t aspf_c32_cms_copy_cert(
    const uint8_t *der,
    uint32_t der_len,
    uint32_t cert_index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * Extract certificates from a DER PKCS#12/PFX blob strictly in memory using
 * `SecPKCS12Import` with `kSecImportToMemoryOnly = kCFBooleanTrue` (macOS 15+
 * / iOS 18+; never modifies or prompts the host Keychain). Returns
 * `ASPF_C32_ERR_UNSUPPORTED` on older OS releases and `ASPF_C32_ERR_AUTH` on
 * passphrase mismatch.
 */
int32_t aspf_c32_pfx_extract_certs(
    const uint8_t *pfx,
    uint32_t pfx_len,
    const uint8_t *pass_utf8,
    uint32_t pass_len,
    uint32_t has_pass,
    uint8_t *certs_blob,
    uint32_t certs_blob_cap,
    uint32_t *out_certs_blob_len,
    uint32_t *cert_lens,
    uint32_t cert_lens_cap,
    uint32_t *out_cert_count
);

/*
 * Create a synchronous memory-BIO TLS context backed by Apple
 * `Network.framework` (`nw_protocol_tls` + `sec_protocol_options_t`) on both
 * macOS and iOS via an in-process single-accept `127.0.0.1:0` TCP loopback
 * proxy (listener closed immediately after accept).
 *
 * Supports TLS 1.0 (`0x0301`) through TLS 1.3 (`0x0304`). Passing `0` for
 * `min_ver` defaults to `0x0303` (or `max_ver` if lower); passing `0` for
 * `max_ver` defaults to `0x0304` (or `min_ver` if higher).
 *
 * When `manual_verify == 0`, Apple `SecTrust` validates the peer chain against
 * system roots and rejects untrusted/expired/mismatched certificates. When
 * `manual_verify != 0`, chain validation is deferred to the caller while still
 * capturing the peer certificate chain for `aspf_c32_tls_copy_peer_cert`.
 */
int32_t aspf_c32_tls_create(
    const char *server_name,
    uint32_t server_name_len,
    uint32_t min_ver,
    uint32_t max_ver,
    uint32_t manual_verify,
    uint64_t *out_handle
);

/*
 * Extended TLS context constructor (additive; `aspf_c32_tls_create` remains
 * unchanged for backward compatibility).
 *
 * - `flags`: bitmask of `ASPF_C32_TLS_FLAG_*`.
 * - `alpn_wire`: TLS wire-format ALPN list (`<len:u8><bytes>` concatenated,
 *   no embedded NULs, up to `ASPF_C32_MAX_ALPN_PROTOS` entries).
 * - `anchors_blob` / `anchor_lens` / `anchor_count`: optional flat DER X.509
 *   custom root anchors (paired with `ASPF_C32_TLS_FLAG_ANCHORS_ONLY` to
 *   exclude system roots).
 * - `identity_pfx` / `identity_pfx_len` / `identity_pass` / `identity_pass_len`:
 *   optional in-memory PKCS#12/PFX local identity (client mTLS cert+key, or
 *   required server cert+key when `ASPF_C32_TLS_FLAG_SERVER` is set), loaded
 *   strictly in memory via `kSecImportToMemoryOnly` (macOS 15+ / iOS 18+).
 */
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
);

/* Destroy a TLS context handle, closing its proxy socket and wiping buffers. */
int32_t aspf_c32_tls_destroy(uint64_t handle);

/* Return the number of currently live TLS contexts (diagnostic/test). */
uint32_t aspf_c32_tls_live_count(void);

/*
 * Advance the TLS handshake synchronously. Only complete TLS records from
 * `in_buf[0..in_len)` are fed into `nw_protocol_tls`; any trailing partial
 * record is left unconsumed (`*out_consumed < in_len`). If `out_cap` is
 * smaller than pending outgoing handshake bytes, returns
 * `ASPF_C32_TLS_ERR_BUFFER` with required `*out_len` and preserves the queued
 * output for the next call.
 */
int32_t aspf_c32_tls_handshake(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Emit a TLS `close_notify` alert record (no-op if handshake not yet ready). */
int32_t aspf_c32_tls_shutdown(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Encrypt up to 16384 bytes of application data. */
int32_t aspf_c32_tls_encrypt(
    uint64_t handle,
    const uint8_t *plain,
    uint32_t plain_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Decrypt one complete TLS record from `in_buf[0..in_len)`. */
int32_t aspf_c32_tls_decrypt(
    uint64_t handle,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint32_t *out_consumed,
    uint32_t *out_missing,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Query negotiated TLS wire protocol (`0x0301..0x0304`), IANA cipher suite, and readiness. */
int32_t aspf_c32_tls_get_info(
    uint64_t handle,
    uint32_t *out_protocol,
    uint32_t *out_cipher_suite,
    uint32_t *out_ready
);

/*
 * Copy the negotiated ALPN protocol bytes (without trailing NUL) after
 * handshake completion. Returns `ASPF_C32_OK`, `ASPF_C32_ERR_NOT_FOUND`,
 * `ASPF_C32_ERR_BUFFER_TOO_SMALL`, or `ASPF_C32_ERR_INVALID`.
 */
int32_t aspf_c32_tls_get_alpn(
    uint64_t handle,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Copy the `index`-th DER certificate from the peer chain after handshake. */
int32_t aspf_c32_tls_copy_peer_cert(
    uint64_t handle,
    uint32_t index,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * Optional Apple Keychain helper: fetch (via `SecItemCopyMatching`) or create
 * (via `SecRandomCopyBytes` + `SecItemAdd`) a 32-byte (256-bit) generic-password
 * DPAPI master key stored under service `"com.portfactory.dpapi"` and the given
 * UTF-8 account name (`1..=256` bytes). Not called by default in unit tests so
 * tests never trigger Keychain authorization prompts.
 */
int32_t aspf_c32_keychain_get_or_create_dpapi_key(
    const uint8_t *account_utf8,
    uint32_t account_len,
    uint8_t *out_key,
    uint32_t out_cap,
    uint32_t *out_len
);

/*
 * Return `1` when the strong Apple `CryptoKit` bridge (`libaspf_cryptokit.a`)
 * is linked, or `0` when the fail-closed weak stub is active.
 */
int32_t aspf_c32_ck_available(void);

/* RFC 8439 ChaCha20-Poly1305 seal/open via `CryptoKit.ChaChaPoly` (fail-closed
 * `ASPF_C32_ERR_UNSUPPORTED` when `libaspf_cryptokit.a` is not linked). */
int32_t aspf_c32_chachapoly_seal(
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

int32_t aspf_c32_chachapoly_open(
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

#ifdef __cplusplus
}
#endif

#endif /* ASPF_CRYPT32_APPLE_H */
