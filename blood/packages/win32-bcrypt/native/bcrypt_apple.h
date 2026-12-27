#ifndef ASPF_BCRYPT_APPLE_H
#define ASPF_BCRYPT_APPLE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* C-ABI contract version for `bcrypt_apple`. */
#define ASPF_BC_ABI_VERSION 1u

/* Status codes returned by `aspf_bc_*` entry points. */
enum {
    ASPF_BC_OK                   = 0,
    ASPF_BC_ERR_INVALID_PARAM    = 1,
    ASPF_BC_ERR_INVALID_HANDLE   = 2,
    ASPF_BC_ERR_BUFFER_TOO_SMALL = 3,
    ASPF_BC_ERR_NO_MEMORY        = 4,
    ASPF_BC_ERR_UNSUPPORTED      = 5,
    ASPF_BC_ERR_INVALID_STATE    = 6,
    ASPF_BC_ERR_DATA_ERROR       = 7,
    ASPF_BC_ERR_ALIGNMENT        = 8,
    ASPF_BC_ERR_INVALID_SIGNATURE = 9
};

/* Hash / HMAC digest identifiers.
 * MD5 and SHA-1 are retained strictly for legacy Windows binary compatibility;
 * neither is suitable for new security-sensitive contexts. */
enum {
    ASPF_BC_HASH_NONE   = 0,
    ASPF_BC_HASH_MD5    = 1,
    ASPF_BC_HASH_SHA1   = 2,
    ASPF_BC_HASH_SHA256 = 3,
    ASPF_BC_HASH_SHA384 = 4,
    ASPF_BC_HASH_SHA512 = 5,
    ASPF_BC_HASH_MD4    = 6
};

/* RSA signature / encryption padding identifiers. */
enum {
    ASPF_BC_PAD_PKCS1 = 1,
    ASPF_BC_PAD_PSS   = 2,
    ASPF_BC_PAD_OAEP  = 3,
    ASPF_BC_PAD_NONE  = 4
};

/* Symmetric cipher identifiers.
 * DES, 3DES, RC2, and RC4 are retained strictly for legacy Windows binary
 * compatibility; none is suitable for new security-sensitive contexts. */
enum {
    ASPF_BC_CIPHER_AES  = 1,
    ASPF_BC_CIPHER_DES  = 2,
    ASPF_BC_CIPHER_3DES = 3,
    ASPF_BC_CIPHER_RC2  = 4,
    ASPF_BC_CIPHER_RC4  = 5
};

/* Symmetric chaining mode identifiers.
 * GCM and CCM return ASPF_BC_ERR_UNSUPPORTED because public CommonCrypto headers
 * do not expose authenticated GCM/CCM APIs. */
enum {
    ASPF_BC_MODE_ECB    = 1,
    ASPF_BC_MODE_CBC    = 2,
    ASPF_BC_MODE_CTR    = 3,
    ASPF_BC_MODE_GCM    = 4,
    ASPF_BC_MODE_CCM    = 5,
    ASPF_BC_MODE_STREAM = 6
};

/* Returns ASPF_BC_ABI_VERSION (1). */
uint32_t aspf_bc_abi_version(void);

/* Fills `buf[0..len)` using `arc4random_buf`. Safe no-op when `len == 0`. */
int32_t aspf_bc_random(uint8_t *buf, uint32_t len);

/* Overwrites `buf[0..len)` with zeros using `memset_s` (not dead-store eliminated). */
void aspf_bc_zero(uint8_t *buf, uint32_t len);

/* Constant-time byte equality using `timingsafe_bcmp`.
 * Returns 1 if equal (including `len == 0`), 0 if unequal or if a pointer is NULL with `len > 0`. */
int32_t aspf_bc_consttime_eq(const uint8_t *a, const uint8_t *b, uint32_t len);

/* Creates a streaming hash or HMAC object backed by CommonCrypto.
 * Stores a non-zero generational handle in `*out_handle` on success. */
int32_t aspf_bc_hash_create(
    int32_t alg,
    int32_t is_hmac,
    int32_t reusable,
    const uint8_t *key,
    uint32_t key_len,
    uint64_t *out_handle
);

/* Clones an unfinished (or reusable) hash/HMAC state into a new independent handle. */
int32_t aspf_bc_hash_duplicate(uint64_t src, uint64_t *out_dst);

/* Feeds `data[0..len)` into a live, unfinished hash/HMAC handle. */
int32_t aspf_bc_hash_update(uint64_t handle, const uint8_t *data, uint32_t len);

/* Finalizes a hash/HMAC handle into `out[0..out_len)`.
 * `out_len` must equal the algorithm's exact digest length in bytes.
 * Reusable handles are securely wiped and reset to their initial state;
 * non-reusable handles are wiped and reject subsequent update/finish/duplicate calls. */
int32_t aspf_bc_hash_finish(uint64_t handle, uint8_t *out, uint32_t out_len);

/* Invalidates `handle`, wipes sensitive context/key bytes via `memset_s`, and frees it. */
int32_t aspf_bc_hash_destroy(uint64_t handle);

/* Creates a symmetric cipher key object (AES-128/192/256; ECB/CBC/CTR).
 * Stores a non-zero generational handle in `*out_handle` on success. */
int32_t aspf_bc_cipher_create(
    int32_t alg,
    int32_t mode,
    const uint8_t *key,
    uint32_t key_len,
    uint64_t *out_handle
);

/* Updates the chaining mode of a live symmetric key handle. */
int32_t aspf_bc_cipher_set_mode(uint64_t handle, int32_t mode);

/* Clones a live symmetric key handle (key bytes and mode) into an independent handle. */
int32_t aspf_bc_cipher_duplicate(uint64_t src, uint64_t *out_dst);

/* Copies the raw symmetric key bytes into `out[0..out_cap)` and writes `*out_len`. */
int32_t aspf_bc_cipher_export_raw(
    uint64_t handle,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Encrypts (`is_encrypt != 0`) or decrypts (`is_encrypt == 0`) `in[0..in_len)`
 * into disjoint `out[0..out_cap)` using `CCCryptorCreateWithMode`.
 * When `query_only != 0`, computes the required upper-bound output byte count in
 * `*out_len` without touching `out` or `iv`.
 * When `query_only == 0`, `iv != NULL`, `iv_len == 16`, and the call succeeds,
 * updates `iv` in place with the chained CBC ciphertext block or advanced CTR counter. */
int32_t aspf_bc_cipher_crypt(
    uint64_t handle,
    int32_t is_encrypt,
    int32_t pkcs7,
    int32_t query_only,
    uint8_t *iv,
    uint32_t iv_len,
    const uint8_t *in,
    uint32_t in_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Invalidates `handle`, wipes key material via `memset_s`, and frees it. */
int32_t aspf_bc_cipher_destroy(uint64_t handle);

/* Creates a stateful legacy RC4 stream handle backed by CommonCrypto (`1..=512` byte key). */
int32_t aspf_bc_rc4_create(const uint8_t *key, uint32_t key_len, uint64_t *out_handle);

/* Applies a stateful legacy RC4 stream to `in[0..len)` into disjoint `out[0..len)`. */
int32_t aspf_bc_rc4_update(uint64_t handle, const uint8_t *in, uint32_t len, uint8_t *out);

/* Releases a live stateful legacy RC4 stream handle. */
int32_t aspf_bc_rc4_destroy(uint64_t handle);

/* Derives `out_len` bytes via PBKDF2-HMAC (`CCKeyDerivationPBKDF`).
 * Supports SHA-1, SHA-256, SHA-384, and SHA-512; rejects `iterations == 0`
 * and `iterations > UINT_MAX`. */
int32_t aspf_bc_pbkdf2(
    int32_t prf_alg,
    const uint8_t *password,
    uint32_t password_len,
    const uint8_t *salt,
    uint32_t salt_len,
    uint64_t iterations,
    uint8_t *out,
    uint32_t out_len
);

/* Imports a PKCS#1 ASN.1 DER `RSAPublicKey` (`SEQUENCE { INTEGER n, INTEGER e }`)
 * using Apple `Security.framework` (`SecKeyCreateWithData`). */
int32_t aspf_bc_rsa_pub_create(
    uint32_t key_bits,
    const uint8_t *der,
    uint32_t der_len,
    uint64_t *out_handle
);

/* Verifies an RSA signature over a precomputed digest using `SecKeyVerifySignature`.
 * For `ASPF_BC_PAD_PKCS1`, `hash_alg` may be `NONE` (raw), `MD5`, `SHA1`, `SHA256`,
 * `SHA384`, or `SHA512`. For `ASPF_BC_PAD_PSS`, `hash_alg` must be `SHA1..SHA512`
 * and `salt_len` must equal the digest length (matching Security.framework). */
int32_t aspf_bc_rsa_verify(
    uint64_t handle,
    int32_t pad_mode,
    int32_t hash_alg,
    uint32_t salt_len,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
);

/* Releases a live RSA or EC key handle. */
int32_t aspf_bc_rsa_destroy(uint64_t handle);

/* Imports a PKCS#1 ASN.1 DER `RSAPrivateKey` using `SecKeyCreateWithData`. */
int32_t aspf_bc_rsa_priv_create(
    uint32_t key_bits,
    const uint8_t *der,
    uint32_t der_len,
    uint64_t *out_handle
);

/* Generates an ephemeral RSA keypair (`1024..=4096`, multiple of 64) via `SecKeyCreateRandomKey`. */
int32_t aspf_bc_rsa_generate(uint32_t key_bits, uint64_t *out_handle);

/* Duplicates a live RSA or EC key handle (retains underlying immutable `SecKeyRef`). */
int32_t aspf_bc_rsa_duplicate(uint64_t src, uint64_t *out_dst);

/* Exports PKCS#1 DER (RSA) or ANSI X9.63 (EC) external representation via
 * `SecKeyCopyExternalRepresentation`. Queries size when `out == NULL`. */
int32_t aspf_bc_rsa_export(
    uint64_t handle,
    int32_t want_private,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Signs a precomputed digest with a private RSA key via `SecKeyCreateSignature` (big-endian). */
int32_t aspf_bc_rsa_sign(
    uint64_t handle,
    int32_t pad_mode,
    int32_t hash_alg,
    uint32_t salt_len,
    const uint8_t *digest,
    uint32_t digest_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Encrypts (`is_encrypt != 0`) or decrypts (`is_encrypt == 0`) with RSA (`PKCS1`/`OAEP`/`NONE`). */
int32_t aspf_bc_rsa_crypt(
    uint64_t handle,
    int32_t is_encrypt,
    int32_t pad_mode,
    int32_t hash_alg,
    const uint8_t *in,
    uint32_t in_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Generates an ephemeral NIST P-256/P-384/P-521 EC keypair via `SecKeyCreateRandomKey`. */
int32_t aspf_bc_ec_generate(uint32_t curve_bits, uint64_t *out_handle);

/* Imports a NIST P-256/P-384/P-521 EC key in ANSI X9.63 (`04||X||Y` or `04||X||Y||K`) form. */
int32_t aspf_bc_ec_create(
    uint32_t curve_bits,
    int32_t is_private,
    const uint8_t *raw,
    uint32_t raw_len,
    uint64_t *out_handle
);

/* Signs a precomputed digest with a private EC key (`raw_p1363 != 0` for `r||s`, `0` for DER X9.62). */
int32_t aspf_bc_ec_sign(
    uint64_t handle,
    int32_t raw_p1363,
    const uint8_t *digest,
    uint32_t digest_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Verifies an ECDSA signature over a precomputed digest (`raw_p1363 != 0` for `r||s`, `0` for DER X9.62). */
int32_t aspf_bc_ec_verify(
    uint64_t handle,
    int32_t raw_p1363,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
);

/* Computes ECDH standard shared secret (big-endian X-coordinate) via `SecKeyCopyKeyExchangeResult`. */
int32_t aspf_bc_ecdh_agree(
    uint64_t priv_handle,
    uint64_t pub_handle,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
);

/* Computes a one-shot SHA-256 digest (32 bytes) over `data[0..len)` via chunked
 * `CC_SHA256_{Init,Update,Final}`. Supports `len > UINT32_MAX` and `len == 0`. */
int32_t aspf_bc_digest_sha256(const uint8_t *data, uint64_t len, uint8_t *out);

/* Computes a one-shot SHA-1 digest (20 bytes) over `data[0..len)` via chunked
 * `CC_SHA1_{Init,Update,Final}`. Retained strictly for legacy digest compatibility
 * (e.g. certificate thumbprints in Apple provisioning profiles). */
int32_t aspf_bc_digest_sha1(const uint8_t *data, uint64_t len, uint8_t *out);

/* Verifies an Ed25519 (OID 1.3.101.112) X.509 `TBSCertificate` signature using
 * Apple's public `Security.framework` `SecTrustEvaluateWithError` against a
 * freshly synthesized minimal v3 anchor certificate (distinct serial & DER bytes
 * so identical-anchor short-circuiting cannot bypass signature verification).
 * Returns `ASPF_BC_OK` if valid, `ASPF_BC_ERR_INVALID_SIGNATURE` if invalid,
 * `ASPF_BC_ERR_UNSUPPORTED` if `tbs` is not a well-formed X.509 `TBSCertificate`
 * (or on non-Apple platforms), or `ASPF_BC_ERR_INVALID_PARAM` / `NO_MEMORY`. */
int32_t aspf_bc_ed25519_verify_x509(
    const uint8_t *pub32,
    uint32_t pub_len,
    const uint8_t *tbs,
    uint32_t tbs_len,
    const uint8_t *sig64,
    uint32_t sig_len
);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_BCRYPT_APPLE_H */
