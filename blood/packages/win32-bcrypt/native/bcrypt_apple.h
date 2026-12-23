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
    ASPF_BC_HASH_SHA512 = 5
};

/* RSA signature padding identifiers. */
enum {
    ASPF_BC_PAD_PKCS1 = 1,
    ASPF_BC_PAD_PSS   = 2
};

/* Symmetric cipher identifiers. */
enum {
    ASPF_BC_CIPHER_AES = 1
};

/* Symmetric chaining mode identifiers.
 * GCM and CCM return ASPF_BC_ERR_UNSUPPORTED because public CommonCrypto headers
 * do not expose authenticated GCM/CCM APIs. */
enum {
    ASPF_BC_MODE_ECB = 1,
    ASPF_BC_MODE_CBC = 2,
    ASPF_BC_MODE_CTR = 3,
    ASPF_BC_MODE_GCM = 4,
    ASPF_BC_MODE_CCM = 5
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

/* Releases a live RSA public key handle. */
int32_t aspf_bc_rsa_destroy(uint64_t handle);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_BCRYPT_APPLE_H */
