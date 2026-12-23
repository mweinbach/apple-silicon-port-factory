/*
 * Clean-room MIT/Apache-2.0 C11 cryptographic shim for `win32_bcrypt`.
 *
 * Backs every primitive directly with Apple's OS-provided `libSystem` APIs:
 * `arc4random_buf`, `<CommonCrypto/CommonDigest.h>`, `<CommonCrypto/CommonHMAC.h>`,
 * `<CommonCrypto/CommonCryptor.h>`, `<CommonCrypto/CommonKeyDerivation.h>`,
 * `memset_s`, and `timingsafe_bcmp`.
 *
 * Private CommonCrypto AEAD SPIs and hand-rolled cipher/AEAD/hash
 * implementations are intentionally excluded.
 */

#define __STDC_WANT_LIB_EXT1__ 1
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#endif

#include "bcrypt_apple.h"

#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef __APPLE__
#include <CommonCrypto/CommonCryptor.h>
#include <CommonCrypto/CommonDigest.h>
#include <CommonCrypto/CommonHMAC.h>
#include <CommonCrypto/CommonKeyDerivation.h>
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#include <pthread.h>
#endif

uint32_t aspf_bc_abi_version(void) {
    return ASPF_BC_ABI_VERSION;
}

#ifdef __APPLE__

static const uint8_t g_empty_byte = 0u;

static void bc_secure_zero(void *ptr, size_t len) {
    if (ptr == NULL || len == 0u) {
        return;
    }
    uint8_t *p = (uint8_t *)ptr;
    size_t rem = len;
    while (rem > 0u) {
        size_t chunk = (rem > (size_t)RSIZE_MAX) ? (size_t)RSIZE_MAX : rem;
        (void)memset_s(p, chunk, 0, chunk);
        p += chunk;
        rem -= chunk;
    }
}

void aspf_bc_zero(uint8_t *buf, uint32_t len) {
    bc_secure_zero(buf, (size_t)len);
}

int32_t aspf_bc_random(uint8_t *buf, uint32_t len) {
    if (len == 0u) {
        return ASPF_BC_OK;
    }
    if (buf == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    arc4random_buf(buf, (size_t)len);
    return ASPF_BC_OK;
}

int32_t aspf_bc_consttime_eq(const uint8_t *a, const uint8_t *b, uint32_t len) {
    if (len == 0u) {
        return 1;
    }
    if (a == NULL || b == NULL) {
        return 0;
    }
    return (timingsafe_bcmp(a, b, (size_t)len) == 0) ? 1 : 0;
}

/* -------------------------------------------------------------------------
 * Mutex-protected generational handle tables with permanent slot retirement
 *
 * Handle layout (64 bits):
 *   bits 60..63: table tag (`BC_TAG_HASH` = 1, `BC_TAG_CIPHER` = 2)
 *   bits 28..59: 32-bit generation counter in `[1, BC_GEN_MAX]`
 *   bits  2..27: `(slot_index + 1)`
 *   bits  0.. 1: always `0` (4-byte aligned; disjoint from 0, UINT64_MAX,
 *                and Windows CNG odd pseudo-handles)
 *
 * Raw heap pointers are never cast to or from `u64` handles.
 * When a slot is freed at `BC_GEN_MAX`, its generation becomes `BC_GEN_RETIRED`
 * and the slot is never returned to the free list.
 * ------------------------------------------------------------------------- */

#define BC_FREE_END    UINT32_MAX
#define BC_TAG_MASK    (0xFULL << 60)
#define BC_TAG_HASH    (0x1ULL << 60)
#define BC_TAG_CIPHER  (0x2ULL << 60)
#define BC_TAG_RSA     (0x3ULL << 60)
#define BC_GEN_SHIFT   28u
#define BC_GEN_MASK    0xFFFFFFFFULL
#define BC_LOW_MASK    0x0FFFFFFFULL
#define BC_MAX_SLOTS   0x03FFFFFEu
#define BC_GEN_MAX     0xFFFFFFFEu
#define BC_GEN_RETIRED 0xFFFFFFFFu

#define BC_AES_BLOCK_SIZE 16u
#define BC_AES_MAX_KEY    32u

typedef struct {
    void *ptr;
    uint32_t gen;
    uint32_t next_free;
} bc_slot_t;

typedef struct {
    bc_slot_t *slots;
    size_t cap;
    uint32_t free_head;
    uint64_t tag;
} bc_tbl_t;

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs; /* protected by g_bc_mu */
    int32_t alg;
    uint8_t is_hmac;
    uint8_t reusable;
    uint8_t finished;
    uint8_t pad0;
    uint8_t *hmac_key; /* retained only when is_hmac != 0 && reusable != 0 */
    size_t hmac_key_len;
    union {
        CC_MD5_CTX md5;
        CC_SHA1_CTX sha1;
        CC_SHA256_CTX sha256;
        CC_SHA512_CTX sha512;
        CCHmacContext hmac;
    } ctx;
} bc_hash_t;

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs; /* protected by g_bc_mu */
    int32_t alg;
    int32_t mode;
    uint32_t key_len;
    uint8_t key[BC_AES_MAX_KEY];
} bc_cipher_t;

typedef struct {
    uint32_t refs; /* protected by g_bc_mu */
    uint32_t key_bits;
    SecKeyRef key;
} bc_rsa_t;

/* Lock ordering: `g_bc_mu` protects only `g_hash_tbl`, `g_cipher_tbl`,
 * `g_rsa_tbl`, and object `refs` counters. It is never held while locking an
 * object mutex or invoking CommonCrypto / Security.framework routines. */
static pthread_mutex_t g_bc_mu = PTHREAD_MUTEX_INITIALIZER;
static bc_tbl_t g_hash_tbl   = { NULL, 0u, BC_FREE_END, BC_TAG_HASH };
static bc_tbl_t g_cipher_tbl = { NULL, 0u, BC_FREE_END, BC_TAG_CIPHER };
static bc_tbl_t g_rsa_tbl    = { NULL, 0u, BC_FREE_END, BC_TAG_RSA };

static uint64_t bc_tbl_insert_locked(bc_tbl_t *tbl, void *ptr) {
    if (tbl->free_head == BC_FREE_END) {
        if (tbl->cap >= BC_MAX_SLOTS) {
            return 0u;
        }
        size_t next_cap = (tbl->cap == 0u) ? 16u : (tbl->cap * 2u);
        if (next_cap > BC_MAX_SLOTS) {
            next_cap = BC_MAX_SLOTS;
        }
        if (next_cap > SIZE_MAX / sizeof(bc_slot_t)) {
            return 0u;
        }
        bc_slot_t *grown = (bc_slot_t *)realloc(tbl->slots, next_cap * sizeof(bc_slot_t));
        if (grown == NULL) {
            return 0u;
        }
        for (size_t k = tbl->cap; k < next_cap; ++k) {
            grown[k].ptr = NULL;
            grown[k].gen = 1u;
            grown[k].next_free = (k + 1u < next_cap) ? (uint32_t)(k + 1u) : BC_FREE_END;
        }
        tbl->slots = grown;
        tbl->free_head = (uint32_t)tbl->cap;
        tbl->cap = next_cap;
    }
    uint32_t idx = tbl->free_head;
    tbl->free_head = tbl->slots[idx].next_free;
    tbl->slots[idx].next_free = BC_FREE_END;
    tbl->slots[idx].ptr = ptr;
    uint32_t gen = tbl->slots[idx].gen;
    return tbl->tag | ((uint64_t)gen << BC_GEN_SHIFT) | ((uint64_t)(idx + 1u) << 2);
}

static bc_slot_t *bc_tbl_find_locked(bc_tbl_t *tbl, uint64_t handle, uint32_t *out_idx) {
    if ((handle & BC_TAG_MASK) != tbl->tag || (handle & 3ULL) != 0ULL) {
        return NULL;
    }
    uint32_t low = (uint32_t)(handle & BC_LOW_MASK);
    if (low < 4u) {
        return NULL;
    }
    uint32_t idx = (low >> 2) - 1u;
    if ((size_t)idx >= tbl->cap) {
        return NULL;
    }
    uint32_t gen = (uint32_t)((handle >> BC_GEN_SHIFT) & BC_GEN_MASK);
    if (gen == 0u || gen > BC_GEN_MAX) {
        return NULL;
    }
    bc_slot_t *slot = &tbl->slots[idx];
    if (slot->ptr == NULL || slot->gen != gen) {
        return NULL;
    }
    if (out_idx != NULL) {
        *out_idx = idx;
    }
    return slot;
}

static void *bc_tbl_remove_locked(bc_tbl_t *tbl, uint64_t handle) {
    uint32_t idx = 0u;
    bc_slot_t *slot = bc_tbl_find_locked(tbl, handle, &idx);
    if (slot == NULL) {
        return NULL;
    }
    void *ptr = slot->ptr;
    slot->ptr = NULL;
    if (slot->gen < BC_GEN_MAX) {
        slot->gen += 1u;
        slot->next_free = tbl->free_head;
        tbl->free_head = idx;
    } else {
        /* Permanently retire slot upon generation exhaustion to prevent ABA. */
        slot->gen = BC_GEN_RETIRED;
        slot->next_free = BC_FREE_END;
    }
    return ptr;
}

/* -------------------------------------------------------------------------
 * Hash & HMAC helpers (CommonDigest / CommonHMAC)
 * ------------------------------------------------------------------------- */

static uint32_t bc_digest_len(int32_t alg) {
    switch (alg) {
        case ASPF_BC_HASH_MD5:    return (uint32_t)CC_MD5_DIGEST_LENGTH;
        case ASPF_BC_HASH_SHA1:   return (uint32_t)CC_SHA1_DIGEST_LENGTH;
        case ASPF_BC_HASH_SHA256: return (uint32_t)CC_SHA256_DIGEST_LENGTH;
        case ASPF_BC_HASH_SHA384: return (uint32_t)CC_SHA384_DIGEST_LENGTH;
        case ASPF_BC_HASH_SHA512: return (uint32_t)CC_SHA512_DIGEST_LENGTH;
        default:                  return 0u;
    }
}

static int bc_hmac_alg(int32_t alg, CCHmacAlgorithm *out) {
    switch (alg) {
        case ASPF_BC_HASH_MD5:    *out = kCCHmacAlgMD5;    return 1;
        case ASPF_BC_HASH_SHA1:   *out = kCCHmacAlgSHA1;   return 1;
        case ASPF_BC_HASH_SHA256: *out = kCCHmacAlgSHA256; return 1;
        case ASPF_BC_HASH_SHA384: *out = kCCHmacAlgSHA384; return 1;
        case ASPF_BC_HASH_SHA512: *out = kCCHmacAlgSHA512; return 1;
        default:                  return 0;
    }
}

static void bc_hash_init_ctx(bc_hash_t *h, const uint8_t *key, size_t key_len) {
    bc_secure_zero(&h->ctx, sizeof(h->ctx));
    if (h->is_hmac != 0u) {
        CCHmacAlgorithm hmac_alg = kCCHmacAlgSHA256;
        (void)bc_hmac_alg(h->alg, &hmac_alg);
        const void *kptr = (key_len > 0u && key != NULL) ? (const void *)key : (const void *)&g_empty_byte;
        CCHmacInit(&h->ctx.hmac, hmac_alg, kptr, key_len);
        return;
    }
    switch (h->alg) {
        case ASPF_BC_HASH_MD5:
            /* MD5 is retained strictly for legacy Windows binary compatibility. */
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
            (void)CC_MD5_Init(&h->ctx.md5);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
            break;
        case ASPF_BC_HASH_SHA1:
            (void)CC_SHA1_Init(&h->ctx.sha1);
            break;
        case ASPF_BC_HASH_SHA256:
            (void)CC_SHA256_Init(&h->ctx.sha256);
            break;
        case ASPF_BC_HASH_SHA384:
            (void)CC_SHA384_Init(&h->ctx.sha512);
            break;
        case ASPF_BC_HASH_SHA512:
            (void)CC_SHA512_Init(&h->ctx.sha512);
            break;
        default:
            break;
    }
}

static void bc_hash_free(bc_hash_t *h) {
    if (h == NULL) {
        return;
    }
    if (h->hmac_key != NULL) {
        bc_secure_zero(h->hmac_key, h->hmac_key_len);
        free(h->hmac_key);
    }
    (void)pthread_mutex_destroy(&h->mu);
    bc_secure_zero(h, sizeof(*h));
    free(h);
}

static bc_hash_t *bc_hash_acquire(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_slot_t *slot = bc_tbl_find_locked(&g_hash_tbl, handle, NULL);
    bc_hash_t *h = NULL;
    if (slot != NULL) {
        h = (bc_hash_t *)slot->ptr;
        if (h->refs < UINT32_MAX) {
            h->refs += 1u;
        } else {
            h = NULL;
        }
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    return h;
}

static void bc_hash_release(bc_hash_t *h) {
    int should_free = 0;
    (void)pthread_mutex_lock(&g_bc_mu);
    if (h->refs > 0u) {
        h->refs -= 1u;
        should_free = (h->refs == 0u);
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (should_free) {
        bc_hash_free(h);
    }
}

int32_t aspf_bc_hash_create(
    int32_t alg,
    int32_t is_hmac,
    int32_t reusable,
    const uint8_t *key,
    uint32_t key_len,
    uint64_t *out_handle
) {
    if (out_handle == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_handle = 0u;
    if (bc_digest_len(alg) == 0u) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    if (key_len > 0u && key == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_hash_t *h = (bc_hash_t *)calloc(1u, sizeof(bc_hash_t));
    if (h == NULL) {
        return ASPF_BC_ERR_NO_MEMORY;
    }
    if (pthread_mutex_init(&h->mu, NULL) != 0) {
        free(h);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    h->refs = 1u;
    h->alg = alg;
    h->is_hmac = (is_hmac != 0) ? 1u : 0u;
    h->reusable = (reusable != 0) ? 1u : 0u;
    h->finished = 0u;
    if (h->is_hmac != 0u && h->reusable != 0u && key_len > 0u) {
        h->hmac_key = (uint8_t *)malloc((size_t)key_len);
        if (h->hmac_key == NULL) {
            bc_hash_free(h);
            return ASPF_BC_ERR_NO_MEMORY;
        }
        memcpy(h->hmac_key, key, (size_t)key_len);
        h->hmac_key_len = (size_t)key_len;
    }
    bc_hash_init_ctx(h, key, (size_t)key_len);

    (void)pthread_mutex_lock(&g_bc_mu);
    uint64_t handle = bc_tbl_insert_locked(&g_hash_tbl, h);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (handle == 0u) {
        bc_hash_free(h);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    *out_handle = handle;
    return ASPF_BC_OK;
}

int32_t aspf_bc_hash_duplicate(uint64_t src, uint64_t *out_dst) {
    if (out_dst == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_dst = 0u;
    bc_hash_t *s = bc_hash_acquire(src);
    if (s == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    bc_hash_t *d = (bc_hash_t *)calloc(1u, sizeof(bc_hash_t));
    if (d == NULL) {
        bc_hash_release(s);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    if (pthread_mutex_init(&d->mu, NULL) != 0) {
        free(d);
        bc_hash_release(s);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    int32_t status = ASPF_BC_OK;
    (void)pthread_mutex_lock(&s->mu);
    if (s->finished != 0u) {
        status = ASPF_BC_ERR_INVALID_STATE;
    } else {
        d->refs = 1u;
        d->alg = s->alg;
        d->is_hmac = s->is_hmac;
        d->reusable = s->reusable;
        d->finished = 0u;
        if (s->hmac_key != NULL && s->hmac_key_len > 0u) {
            d->hmac_key = (uint8_t *)malloc(s->hmac_key_len);
            if (d->hmac_key == NULL) {
                status = ASPF_BC_ERR_NO_MEMORY;
            } else {
                memcpy(d->hmac_key, s->hmac_key, s->hmac_key_len);
                d->hmac_key_len = s->hmac_key_len;
            }
        }
        if (status == ASPF_BC_OK) {
            /* All CommonDigest CC_*_CTX types and CCHmacContext are self-contained
             * value contexts with no heap ownership or self-referential pointers. */
            memcpy(&d->ctx, &s->ctx, sizeof(d->ctx));
        }
    }
    (void)pthread_mutex_unlock(&s->mu);
    bc_hash_release(s);

    if (status != ASPF_BC_OK) {
        bc_hash_free(d);
        return status;
    }
    (void)pthread_mutex_lock(&g_bc_mu);
    uint64_t handle = bc_tbl_insert_locked(&g_hash_tbl, d);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (handle == 0u) {
        bc_hash_free(d);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    *out_dst = handle;
    return ASPF_BC_OK;
}

int32_t aspf_bc_hash_update(uint64_t handle, const uint8_t *data, uint32_t len) {
    if (len > 0u && data == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_hash_t *h = bc_hash_acquire(handle);
    if (h == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    int32_t status = ASPF_BC_OK;
    (void)pthread_mutex_lock(&h->mu);
    if (h->finished != 0u) {
        status = ASPF_BC_ERR_INVALID_STATE;
    } else if (len > 0u) {
        if (h->is_hmac != 0u) {
            CCHmacUpdate(&h->ctx.hmac, data, (size_t)len);
        } else {
            switch (h->alg) {
                case ASPF_BC_HASH_MD5:
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
                    (void)CC_MD5_Update(&h->ctx.md5, data, (CC_LONG)len);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
                    break;
                case ASPF_BC_HASH_SHA1:
                    (void)CC_SHA1_Update(&h->ctx.sha1, data, (CC_LONG)len);
                    break;
                case ASPF_BC_HASH_SHA256:
                    (void)CC_SHA256_Update(&h->ctx.sha256, data, (CC_LONG)len);
                    break;
                case ASPF_BC_HASH_SHA384:
                    (void)CC_SHA384_Update(&h->ctx.sha512, data, (CC_LONG)len);
                    break;
                case ASPF_BC_HASH_SHA512:
                    (void)CC_SHA512_Update(&h->ctx.sha512, data, (CC_LONG)len);
                    break;
                default:
                    status = ASPF_BC_ERR_UNSUPPORTED;
                    break;
            }
        }
    }
    (void)pthread_mutex_unlock(&h->mu);
    bc_hash_release(h);
    return status;
}

int32_t aspf_bc_hash_finish(uint64_t handle, uint8_t *out, uint32_t out_len) {
    if (out == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_hash_t *h = bc_hash_acquire(handle);
    if (h == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    int32_t status = ASPF_BC_OK;
    (void)pthread_mutex_lock(&h->mu);
    uint32_t expected = bc_digest_len(h->alg);
    if (h->finished != 0u) {
        status = ASPF_BC_ERR_INVALID_STATE;
    } else if (expected == 0u) {
        status = ASPF_BC_ERR_UNSUPPORTED;
    } else if (out_len != expected) {
        status = ASPF_BC_ERR_INVALID_PARAM;
    } else {
        if (h->is_hmac != 0u) {
            CCHmacFinal(&h->ctx.hmac, out);
        } else {
            switch (h->alg) {
                case ASPF_BC_HASH_MD5:
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
                    (void)CC_MD5_Final(out, &h->ctx.md5);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
                    break;
                case ASPF_BC_HASH_SHA1:
                    (void)CC_SHA1_Final(out, &h->ctx.sha1);
                    break;
                case ASPF_BC_HASH_SHA256:
                    (void)CC_SHA256_Final(out, &h->ctx.sha256);
                    break;
                case ASPF_BC_HASH_SHA384:
                    (void)CC_SHA384_Final(out, &h->ctx.sha512);
                    break;
                case ASPF_BC_HASH_SHA512:
                    (void)CC_SHA512_Final(out, &h->ctx.sha512);
                    break;
                default:
                    status = ASPF_BC_ERR_UNSUPPORTED;
                    break;
            }
        }
        if (status == ASPF_BC_OK) {
            if (h->reusable != 0u) {
                bc_hash_init_ctx(h, h->hmac_key, h->hmac_key_len);
                h->finished = 0u;
            } else {
                bc_secure_zero(&h->ctx, sizeof(h->ctx));
                h->finished = 1u;
            }
        }
    }
    (void)pthread_mutex_unlock(&h->mu);
    bc_hash_release(h);
    return status;
}

int32_t aspf_bc_hash_destroy(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_hash_t *h = (bc_hash_t *)bc_tbl_remove_locked(&g_hash_tbl, handle);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (h == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    bc_hash_release(h);
    return ASPF_BC_OK;
}

/* -------------------------------------------------------------------------
 * Symmetric cipher helpers (CommonCryptor / CCCryptorCreateWithMode)
 * ------------------------------------------------------------------------- */

static int bc_cipher_mode_to_cc(int32_t mode, CCMode *out_mode, CCModeOptions *out_opts) {
    switch (mode) {
        case ASPF_BC_MODE_ECB:
            *out_mode = kCCModeECB;
            *out_opts = 0u;
            return 1;
        case ASPF_BC_MODE_CBC:
            *out_mode = kCCModeCBC;
            *out_opts = 0u;
            return 1;
        case ASPF_BC_MODE_CTR:
            *out_mode = kCCModeCTR;
            *out_opts = kCCModeOptionCTR_BE;
            return 1;
        default:
            return 0;
    }
}

static int bc_aes_key_len_valid(uint32_t key_len) {
    return key_len == (uint32_t)kCCKeySizeAES128 ||
           key_len == (uint32_t)kCCKeySizeAES192 ||
           key_len == (uint32_t)kCCKeySizeAES256;
}

static void bc_cipher_free(bc_cipher_t *c) {
    if (c == NULL) {
        return;
    }
    (void)pthread_mutex_destroy(&c->mu);
    bc_secure_zero(c, sizeof(*c));
    free(c);
}

static bc_cipher_t *bc_cipher_acquire(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_slot_t *slot = bc_tbl_find_locked(&g_cipher_tbl, handle, NULL);
    bc_cipher_t *c = NULL;
    if (slot != NULL) {
        c = (bc_cipher_t *)slot->ptr;
        if (c->refs < UINT32_MAX) {
            c->refs += 1u;
        } else {
            c = NULL;
        }
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    return c;
}

static void bc_cipher_release(bc_cipher_t *c) {
    int should_free = 0;
    (void)pthread_mutex_lock(&g_bc_mu);
    if (c->refs > 0u) {
        c->refs -= 1u;
        should_free = (c->refs == 0u);
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (should_free) {
        bc_cipher_free(c);
    }
}

/* Constant-time PKCS#7 padding validation for a final 16-byte AES block (RFC 5652).
 * Apple's CommonCrypto `ccPKCS7Padding` silently accepts out-of-range pad lengths
 * and corrupted inner padding bytes during decryption; decrypting with `ccNoPadding`
 * and verifying all `pad` trailing bytes here enforces Windows CNG `STATUS_DATA_ERROR`. */
static int bc_pkcs7_unpad_ct(const uint8_t block[BC_AES_BLOCK_SIZE], uint32_t *out_plain_len) {
    uint32_t pad = (uint32_t)block[BC_AES_BLOCK_SIZE - 1u];
    uint32_t is_zero = ((pad | (uint32_t)(0u - pad)) >> 31) ^ 1u;
    uint32_t too_big = (uint32_t)(BC_AES_BLOCK_SIZE - pad) >> 31;
    uint32_t valid = (is_zero ^ 1u) & (too_big ^ 1u);
    uint32_t pad_eff = pad & (uint32_t)(0u - valid);
    uint32_t start = BC_AES_BLOCK_SIZE - pad_eff;
    uint32_t diff = 0u;
    for (uint32_t i = 0u; i < BC_AES_BLOCK_SIZE; ++i) {
        uint32_t in_pad = ((uint32_t)((int32_t)i - (int32_t)start) >> 31) ^ 1u;
        uint32_t mask = (uint32_t)(0u - in_pad);
        diff |= mask & ((uint32_t)block[i] ^ pad);
    }
    uint32_t diff_zero = ((diff | (uint32_t)(0u - diff)) >> 31) ^ 1u;
    valid &= diff_zero;
    *out_plain_len = (BC_AES_BLOCK_SIZE - pad_eff) & (uint32_t)(0u - valid);
    return (int)valid;
}

static void bc_ctr_be_add_blocks(uint8_t iv[BC_AES_BLOCK_SIZE], uint64_t blocks) {
    uint64_t carry = blocks;
    for (int i = (int)BC_AES_BLOCK_SIZE - 1; i >= 0 && carry > 0u; --i) {
        uint64_t sum = (uint64_t)iv[i] + (carry & 0xFFu);
        iv[i] = (uint8_t)(sum & 0xFFu);
        carry = (carry >> 8) + (sum >> 8);
    }
}

static int32_t bc_cc_status_to_err(CCCryptorStatus st) {
    switch (st) {
        case kCCSuccess:        return ASPF_BC_OK;
        case kCCParamError:     return ASPF_BC_ERR_INVALID_PARAM;
        case kCCBufferTooSmall: return ASPF_BC_ERR_BUFFER_TOO_SMALL;
        case kCCMemoryFailure:  return ASPF_BC_ERR_NO_MEMORY;
        case kCCAlignmentError: return ASPF_BC_ERR_ALIGNMENT;
        case kCCDecodeError:    return ASPF_BC_ERR_DATA_ERROR;
        case kCCUnimplemented:  return ASPF_BC_ERR_UNSUPPORTED;
        case kCCOverflow:       return ASPF_BC_ERR_INVALID_PARAM;
        default:                return ASPF_BC_ERR_DATA_ERROR;
    }
}

int32_t aspf_bc_cipher_create(
    int32_t alg,
    int32_t mode,
    const uint8_t *key,
    uint32_t key_len,
    uint64_t *out_handle
) {
    if (out_handle == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_handle = 0u;
    if (alg != ASPF_BC_CIPHER_AES) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    if (!bc_cipher_mode_to_cc(mode, &cc_mode, &cc_opts)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    if (key == NULL || !bc_aes_key_len_valid(key_len)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_cipher_t *c = (bc_cipher_t *)calloc(1u, sizeof(bc_cipher_t));
    if (c == NULL) {
        return ASPF_BC_ERR_NO_MEMORY;
    }
    if (pthread_mutex_init(&c->mu, NULL) != 0) {
        free(c);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    c->refs = 1u;
    c->alg = alg;
    c->mode = mode;
    c->key_len = key_len;
    memcpy(c->key, key, (size_t)key_len);

    (void)pthread_mutex_lock(&g_bc_mu);
    uint64_t handle = bc_tbl_insert_locked(&g_cipher_tbl, c);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (handle == 0u) {
        bc_cipher_free(c);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    *out_handle = handle;
    return ASPF_BC_OK;
}

int32_t aspf_bc_cipher_set_mode(uint64_t handle, int32_t mode) {
    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    if (!bc_cipher_mode_to_cc(mode, &cc_mode, &cc_opts)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    bc_cipher_t *c = bc_cipher_acquire(handle);
    if (c == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    (void)pthread_mutex_lock(&c->mu);
    c->mode = mode;
    (void)pthread_mutex_unlock(&c->mu);
    bc_cipher_release(c);
    return ASPF_BC_OK;
}

int32_t aspf_bc_cipher_duplicate(uint64_t src, uint64_t *out_dst) {
    if (out_dst == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_dst = 0u;
    bc_cipher_t *s = bc_cipher_acquire(src);
    if (s == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    int32_t alg = 0;
    int32_t mode = 0;
    uint32_t key_len = 0u;
    uint8_t key_copy[BC_AES_MAX_KEY];
    memset(key_copy, 0, sizeof(key_copy));

    (void)pthread_mutex_lock(&s->mu);
    alg = s->alg;
    mode = s->mode;
    key_len = s->key_len;
    memcpy(key_copy, s->key, (size_t)key_len);
    (void)pthread_mutex_unlock(&s->mu);
    bc_cipher_release(s);

    int32_t rc = aspf_bc_cipher_create(alg, mode, key_copy, key_len, out_dst);
    bc_secure_zero(key_copy, sizeof(key_copy));
    return rc;
}

int32_t aspf_bc_cipher_export_raw(
    uint64_t handle,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_len = 0u;
    bc_cipher_t *c = bc_cipher_acquire(handle);
    if (c == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    int32_t status = ASPF_BC_OK;
    (void)pthread_mutex_lock(&c->mu);
    *out_len = c->key_len;
    if (out == NULL || out_cap < c->key_len) {
        status = ASPF_BC_ERR_BUFFER_TOO_SMALL;
    } else {
        memcpy(out, c->key, (size_t)c->key_len);
    }
    (void)pthread_mutex_unlock(&c->mu);
    bc_cipher_release(c);
    return status;
}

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
) {
    if (out_len == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_len = 0u;

    bc_cipher_t *c = bc_cipher_acquire(handle);
    if (c == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }

    int32_t mode = 0;
    uint32_t key_len = 0u;
    uint8_t key_copy[BC_AES_MAX_KEY];
    uint8_t iv_work[BC_AES_BLOCK_SIZE];
    uint8_t tail_buf[BC_AES_BLOCK_SIZE];
    memset(key_copy, 0, sizeof(key_copy));
    memset(iv_work, 0, sizeof(iv_work));
    memset(tail_buf, 0, sizeof(tail_buf));

    (void)pthread_mutex_lock(&c->mu);
    mode = c->mode;
    key_len = c->key_len;
    memcpy(key_copy, c->key, (size_t)key_len);
    (void)pthread_mutex_unlock(&c->mu);
    bc_cipher_release(c);

    int32_t status = ASPF_BC_OK;
    CCCryptorRef ref = NULL;

    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    if (!bc_cipher_mode_to_cc(mode, &cc_mode, &cc_opts)) {
        status = ASPF_BC_ERR_UNSUPPORTED;
        goto cleanup;
    }
    if (mode == ASPF_BC_MODE_CTR && pkcs7 != 0) {
        status = ASPF_BC_ERR_INVALID_PARAM;
        goto cleanup;
    }

    /* Validate input sizing and compute required output length / upper bound. */
    uint32_t needed = 0u;
    if (mode == ASPF_BC_MODE_CTR) {
        needed = in_len;
    } else if (is_encrypt != 0) {
        if (pkcs7 != 0) {
            if (in_len > UINT32_MAX - BC_AES_BLOCK_SIZE) {
                status = ASPF_BC_ERR_INVALID_PARAM;
                goto cleanup;
            }
            needed = ((in_len / BC_AES_BLOCK_SIZE) + 1u) * BC_AES_BLOCK_SIZE;
        } else {
            if ((in_len % BC_AES_BLOCK_SIZE) != 0u) {
                status = ASPF_BC_ERR_ALIGNMENT;
                goto cleanup;
            }
            needed = in_len;
        }
    } else {
        if (pkcs7 != 0) {
            if (in_len == 0u) {
                status = ASPF_BC_ERR_DATA_ERROR;
                goto cleanup;
            }
            if ((in_len % BC_AES_BLOCK_SIZE) != 0u) {
                status = ASPF_BC_ERR_ALIGNMENT;
                goto cleanup;
            }
            needed = in_len; /* upper bound prior to stripping PKCS7 padding */
        } else {
            if ((in_len % BC_AES_BLOCK_SIZE) != 0u) {
                status = ASPF_BC_ERR_ALIGNMENT;
                goto cleanup;
            }
            needed = in_len;
        }
    }

    if (query_only != 0) {
        *out_len = needed;
        status = ASPF_BC_OK;
        goto cleanup;
    }

    if (in_len > 0u && in == NULL) {
        status = ASPF_BC_ERR_INVALID_PARAM;
        goto cleanup;
    }
    if (out_cap > 0u && out == NULL) {
        status = ASPF_BC_ERR_INVALID_PARAM;
        goto cleanup;
    }
    if (in_len > 0u && out != NULL) {
        /* CommonCrypto forbids in-place and partially overlapping ECB/CBC buffers;
         * compare integer addresses to avoid UB on distinct objects and guard wraparound. */
        uintptr_t in_start = (uintptr_t)in;
        uintptr_t out_start = (uintptr_t)out;
        if ((uintptr_t)in_len > UINTPTR_MAX - in_start ||
            (uintptr_t)out_cap > UINTPTR_MAX - out_start) {
            status = ASPF_BC_ERR_INVALID_PARAM;
            goto cleanup;
        }
        uintptr_t in_end = in_start + (uintptr_t)in_len;
        uintptr_t out_end = out_start + (uintptr_t)out_cap;
        if (in_start == out_start ||
            (out_cap > 0u && in_start < out_end && out_start < in_end)) {
            status = ASPF_BC_ERR_INVALID_PARAM;
            goto cleanup;
        }
    }

    const void *iv_ptr = NULL;
    if (mode == ASPF_BC_MODE_CBC || mode == ASPF_BC_MODE_CTR) {
        if (iv_len == 0u) {
            iv_ptr = iv_work; /* all-zero default IV per CNG specification */
        } else if (iv_len == BC_AES_BLOCK_SIZE && iv != NULL) {
            memcpy(iv_work, iv, BC_AES_BLOCK_SIZE);
            iv_ptr = iv_work;
        } else {
            status = ASPF_BC_ERR_INVALID_PARAM;
            goto cleanup;
        }
    }

    if (needed == 0u) {
        *out_len = 0u;
        status = ASPF_BC_OK;
        goto cleanup;
    }

    int decrypt_pkcs7 = (is_encrypt == 0 && pkcs7 != 0 && mode != ASPF_BC_MODE_CTR);
    /* For PKCS7 decryption, allow `out_cap` equal to exact unpadded length (`>= in_len - 16`)
     * by decrypting the trailing block into `tail_buf` with `ccNoPadding` and running
     * constant-time PKCS#7 validation (`bc_pkcs7_unpad_ct`). */
    uint32_t min_update_cap = decrypt_pkcs7 ? (in_len - BC_AES_BLOCK_SIZE) : needed;
    if ((min_update_cap > 0u && out == NULL) || out_cap < min_update_cap) {
        *out_len = needed;
        status = ASPF_BC_ERR_BUFFER_TOO_SMALL;
        goto cleanup;
    }

    CCOperation cc_op = (is_encrypt != 0) ? kCCEncrypt : kCCDecrypt;
    CCPadding cc_pad = (is_encrypt != 0 && pkcs7 != 0 && mode != ASPF_BC_MODE_CTR)
        ? ccPKCS7Padding
        : ccNoPadding;
    CCCryptorStatus cc_st = CCCryptorCreateWithMode(
        cc_op,
        cc_mode,
        kCCAlgorithmAES,
        cc_pad,
        iv_ptr,
        key_copy,
        (size_t)key_len,
        NULL,
        0u,
        0,
        cc_opts,
        &ref
    );
    if (cc_st != kCCSuccess) {
        status = bc_cc_status_to_err(cc_st);
        goto cleanup;
    }

    size_t moved1 = 0u;
    size_t moved2 = 0u;
    const void *in_ptr = (in_len > 0u) ? (const void *)in : (const void *)&g_empty_byte;

    if (decrypt_pkcs7) {
        size_t prefix_len = (size_t)(in_len - BC_AES_BLOCK_SIZE);
        if (prefix_len > 0u) {
            cc_st = CCCryptorUpdate(ref, in_ptr, prefix_len, out, (size_t)out_cap, &moved1);
            if (cc_st != kCCSuccess || moved1 != prefix_len) {
                bc_secure_zero(out, (size_t)out_cap);
                status = (cc_st != kCCSuccess) ? bc_cc_status_to_err(cc_st) : ASPF_BC_ERR_DATA_ERROR;
                goto cleanup;
            }
        }
        cc_st = CCCryptorUpdate(
            ref, in + prefix_len, BC_AES_BLOCK_SIZE, tail_buf, sizeof(tail_buf), &moved2
        );
        if (cc_st != kCCSuccess || moved2 != BC_AES_BLOCK_SIZE) {
            if (out != NULL && moved1 > 0u) {
                bc_secure_zero(out, moved1);
            }
            status = (cc_st != kCCSuccess) ? bc_cc_status_to_err(cc_st) : ASPF_BC_ERR_DATA_ERROR;
            goto cleanup;
        }
        uint32_t tail_plain = 0u;
        if (!bc_pkcs7_unpad_ct(tail_buf, &tail_plain)) {
            if (out != NULL && moved1 > 0u) {
                bc_secure_zero(out, moved1);
            }
            status = ASPF_BC_ERR_DATA_ERROR;
            goto cleanup;
        }
        uint32_t total = (uint32_t)moved1 + tail_plain;
        if (total > out_cap || (tail_plain > 0u && out == NULL)) {
            if (out != NULL && moved1 > 0u) {
                bc_secure_zero(out, moved1);
            }
            *out_len = total;
            status = ASPF_BC_ERR_BUFFER_TOO_SMALL;
            goto cleanup;
        }
        if (tail_plain > 0u) {
            memcpy(out + moved1, tail_buf, (size_t)tail_plain);
        }
        *out_len = total;
    } else {
        if (in_len > 0u) {
            cc_st = CCCryptorUpdate(ref, in_ptr, (size_t)in_len, out, (size_t)out_cap, &moved1);
            if (cc_st != kCCSuccess) {
                bc_secure_zero(out, (size_t)out_cap);
                status = bc_cc_status_to_err(cc_st);
                if (status == ASPF_BC_ERR_BUFFER_TOO_SMALL) {
                    *out_len = needed;
                }
                goto cleanup;
            }
        }
        if (mode != ASPF_BC_MODE_CTR) {
            cc_st = CCCryptorFinal(ref, out + moved1, (size_t)out_cap - moved1, &moved2);
            if (cc_st != kCCSuccess) {
                bc_secure_zero(out, (size_t)out_cap);
                status = bc_cc_status_to_err(cc_st);
                if (status == ASPF_BC_ERR_BUFFER_TOO_SMALL) {
                    *out_len = needed;
                }
                goto cleanup;
            }
            *out_len = (uint32_t)(moved1 + moved2);
        } else {
            *out_len = (uint32_t)moved1;
        }
    }

    /* Update caller IV in place for CBC/CTR chaining on success. */
    if (iv != NULL && iv_len == BC_AES_BLOCK_SIZE) {
        if (mode == ASPF_BC_MODE_CBC) {
            if (is_encrypt != 0 && *out_len >= BC_AES_BLOCK_SIZE) {
                memcpy(iv, out + (*out_len - BC_AES_BLOCK_SIZE), BC_AES_BLOCK_SIZE);
            } else if (is_encrypt == 0 && in_len >= BC_AES_BLOCK_SIZE) {
                memcpy(iv, in + (in_len - BC_AES_BLOCK_SIZE), BC_AES_BLOCK_SIZE);
            }
        } else if (mode == ASPF_BC_MODE_CTR && in_len > 0u) {
            uint64_t blocks = ((uint64_t)in_len + (BC_AES_BLOCK_SIZE - 1u)) / BC_AES_BLOCK_SIZE;
            bc_ctr_be_add_blocks(iv_work, blocks);
            memcpy(iv, iv_work, BC_AES_BLOCK_SIZE);
        }
    }

    status = ASPF_BC_OK;

cleanup:
    if (ref != NULL) {
        (void)CCCryptorRelease(ref);
    }
    bc_secure_zero(key_copy, sizeof(key_copy));
    bc_secure_zero(iv_work, sizeof(iv_work));
    bc_secure_zero(tail_buf, sizeof(tail_buf));
    return status;
}

int32_t aspf_bc_cipher_destroy(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_cipher_t *c = (bc_cipher_t *)bc_tbl_remove_locked(&g_cipher_tbl, handle);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (c == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    bc_cipher_release(c);
    return ASPF_BC_OK;
}

/* -------------------------------------------------------------------------
 * PBKDF2-HMAC (CommonKeyDerivation / CCKeyDerivationPBKDF)
 * ------------------------------------------------------------------------- */

int32_t aspf_bc_pbkdf2(
    int32_t prf_alg,
    const uint8_t *password,
    uint32_t password_len,
    const uint8_t *salt,
    uint32_t salt_len,
    uint64_t iterations,
    uint8_t *out,
    uint32_t out_len
) {
    if (iterations == 0u || iterations > (uint64_t)UINT_MAX) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    if (out == NULL || out_len == 0u) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    if ((password_len > 0u && password == NULL) || (salt_len > 0u && salt == NULL)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }

    CCPseudoRandomAlgorithm prf = 0u;
    switch (prf_alg) {
        case ASPF_BC_HASH_SHA1:   prf = kCCPRFHmacAlgSHA1;   break;
        case ASPF_BC_HASH_SHA256: prf = kCCPRFHmacAlgSHA256; break;
        case ASPF_BC_HASH_SHA384: prf = kCCPRFHmacAlgSHA384; break;
        case ASPF_BC_HASH_SHA512: prf = kCCPRFHmacAlgSHA512; break;
        default:                  return ASPF_BC_ERR_UNSUPPORTED;
    }

    const char *pw_ptr = (password_len > 0u) ? (const char *)password : (const char *)&g_empty_byte;
    const uint8_t *salt_ptr = (salt_len > 0u) ? salt : &g_empty_byte;
    int rc = CCKeyDerivationPBKDF(
        kCCPBKDF2,
        pw_ptr,
        (size_t)password_len,
        salt_ptr,
        (size_t)salt_len,
        prf,
        (unsigned)iterations,
        out,
        (size_t)out_len
    );
    return (rc == kCCSuccess) ? ASPF_BC_OK : bc_cc_status_to_err((CCCryptorStatus)rc);
}

/* -------------------------------------------------------------------------
 * RSA public-key verification (Apple Security.framework / SecKey)
 * ------------------------------------------------------------------------- */

static bc_rsa_t *bc_rsa_acquire(uint64_t handle) {
    pthread_mutex_lock(&g_bc_mu);
    bc_slot_t *slot = bc_tbl_find_locked(&g_rsa_tbl, handle, NULL);
    bc_rsa_t *obj = (slot != NULL) ? (bc_rsa_t *)slot->ptr : NULL;
    if (obj != NULL) {
        if (obj->refs == UINT32_MAX) {
            obj = NULL;
        } else {
            obj->refs += 1u;
        }
    }
    pthread_mutex_unlock(&g_bc_mu);
    return obj;
}

static void bc_rsa_release(bc_rsa_t *obj) {
    if (obj == NULL) {
        return;
    }
    int should_free = 0;
    pthread_mutex_lock(&g_bc_mu);
    if (obj->refs > 0u) {
        obj->refs -= 1u;
        if (obj->refs == 0u) {
            should_free = 1;
        }
    }
    pthread_mutex_unlock(&g_bc_mu);
    if (should_free) {
        if (obj->key != NULL) {
            CFRelease(obj->key);
        }
        free(obj);
    }
}

int32_t aspf_bc_rsa_pub_create(
    uint32_t key_bits,
    const uint8_t *der,
    uint32_t der_len,
    uint64_t *out_handle
) {
    if (out_handle == NULL || der == NULL || der_len == 0u || key_bits < 512u || key_bits > 16384u) {
        if (out_handle != NULL) { *out_handle = 0u; }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_handle = 0u;

    CFDataRef key_data = CFDataCreate(kCFAllocatorDefault, der, (CFIndex)der_len);
    if (key_data == NULL) {
        return ASPF_BC_ERR_NO_MEMORY;
    }
    int32_t bits_i32 = (int32_t)key_bits;
    CFNumberRef bits_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bits_i32);
    if (bits_num == NULL) {
        CFRelease(key_data);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    const void *keys[3] = { kSecAttrKeyType, kSecAttrKeyClass, kSecAttrKeySizeInBits };
    const void *vals[3] = { kSecAttrKeyTypeRSA, kSecAttrKeyClassPublic, bits_num };
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault,
        keys,
        vals,
        3,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(bits_num);
    if (attrs == NULL) {
        CFRelease(key_data);
        return ASPF_BC_ERR_NO_MEMORY;
    }

    CFErrorRef err = NULL;
    SecKeyRef sec_key = SecKeyCreateWithData(key_data, attrs, &err);
    CFRelease(attrs);
    CFRelease(key_data);
    if (sec_key == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_INVALID_PARAM;
    }

    bc_rsa_t *obj = (bc_rsa_t *)calloc(1u, sizeof(bc_rsa_t));
    if (obj == NULL) {
        CFRelease(sec_key);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    obj->refs = 1u;
    obj->key_bits = key_bits;
    obj->key = sec_key;

    pthread_mutex_lock(&g_bc_mu);
    uint64_t handle = bc_tbl_insert_locked(&g_rsa_tbl, obj);
    pthread_mutex_unlock(&g_bc_mu);
    if (handle == 0u) {
        CFRelease(sec_key);
        free(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    *out_handle = handle;
    return ASPF_BC_OK;
}

int32_t aspf_bc_rsa_verify(
    uint64_t handle,
    int32_t pad_mode,
    int32_t hash_alg,
    uint32_t salt_len,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
) {
    if (digest == NULL || digest_len == 0u || sig == NULL || sig_len == 0u) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }

    SecKeyAlgorithm alg = NULL;
    if (pad_mode == ASPF_BC_PAD_PKCS1) {
        switch (hash_alg) {
            case ASPF_BC_HASH_NONE:   alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15Raw;    break;
            case ASPF_BC_HASH_SHA1:   alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA1;   break;
            case ASPF_BC_HASH_SHA256: alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256; break;
            case ASPF_BC_HASH_SHA384: alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA384; break;
            case ASPF_BC_HASH_SHA512: alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA512; break;
            default:                  return ASPF_BC_ERR_UNSUPPORTED;
        }
    } else if (pad_mode == ASPF_BC_PAD_PSS) {
        uint32_t expected_salt = 0u;
        switch (hash_alg) {
            case ASPF_BC_HASH_SHA1:   alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA1;   expected_salt = 20u; break;
            case ASPF_BC_HASH_SHA256: alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA256; expected_salt = 32u; break;
            case ASPF_BC_HASH_SHA384: alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA384; expected_salt = 48u; break;
            case ASPF_BC_HASH_SHA512: alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA512; expected_salt = 64u; break;
            default:                  return ASPF_BC_ERR_UNSUPPORTED;
        }
        if (salt_len != expected_salt) {
            return ASPF_BC_ERR_UNSUPPORTED;
        }
    } else {
        return ASPF_BC_ERR_INVALID_PARAM;
    }

    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }

    CFDataRef digest_cf = CFDataCreate(kCFAllocatorDefault, digest, (CFIndex)digest_len);
    CFDataRef sig_cf = CFDataCreate(kCFAllocatorDefault, sig, (CFIndex)sig_len);
    if (digest_cf == NULL || sig_cf == NULL) {
        if (digest_cf != NULL) { CFRelease(digest_cf); }
        if (sig_cf != NULL) { CFRelease(sig_cf); }
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }

    CFErrorRef err = NULL;
    Boolean ok = SecKeyVerifySignature(obj->key, alg, digest_cf, sig_cf, &err);
    CFRelease(sig_cf);
    CFRelease(digest_cf);
    bc_rsa_release(obj);
    if (err != NULL) {
        CFRelease(err);
    }
    return ok ? ASPF_BC_OK : ASPF_BC_ERR_INVALID_SIGNATURE;
}

int32_t aspf_bc_rsa_destroy(uint64_t handle) {
    pthread_mutex_lock(&g_bc_mu);
    bc_rsa_t *obj = (bc_rsa_t *)bc_tbl_remove_locked(&g_rsa_tbl, handle);
    pthread_mutex_unlock(&g_bc_mu);
    if (obj == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    bc_rsa_release(obj);
    return ASPF_BC_OK;
}

#else /* !__APPLE__ */

void aspf_bc_zero(uint8_t *buf, uint32_t len) {
    if (buf == NULL || len == 0u) {
        return;
    }
    volatile uint8_t *p = (volatile uint8_t *)buf;
    for (uint32_t i = 0u; i < len; ++i) {
        p[i] = 0u;
    }
}

int32_t aspf_bc_random(uint8_t *buf, uint32_t len) {
    (void)buf;
    return (len == 0u) ? ASPF_BC_OK : ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_consttime_eq(const uint8_t *a, const uint8_t *b, uint32_t len) {
    if (len == 0u) {
        return 1;
    }
    if (a == NULL || b == NULL) {
        return 0;
    }
    uint8_t diff = 0u;
    for (uint32_t i = 0u; i < len; ++i) {
        diff |= (uint8_t)(a[i] ^ b[i]);
    }
    return (diff == 0u) ? 1 : 0;
}

int32_t aspf_bc_hash_create(
    int32_t alg, int32_t is_hmac, int32_t reusable,
    const uint8_t *key, uint32_t key_len, uint64_t *out_handle
) {
    (void)alg; (void)is_hmac; (void)reusable; (void)key; (void)key_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_hash_duplicate(uint64_t src, uint64_t *out_dst) {
    (void)src;
    if (out_dst != NULL) { *out_dst = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_hash_update(uint64_t handle, const uint8_t *data, uint32_t len) {
    (void)handle; (void)data; (void)len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_hash_finish(uint64_t handle, uint8_t *out, uint32_t out_len) {
    (void)handle; (void)out; (void)out_len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_hash_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_create(
    int32_t alg, int32_t mode,
    const uint8_t *key, uint32_t key_len, uint64_t *out_handle
) {
    (void)alg; (void)mode; (void)key; (void)key_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_set_mode(uint64_t handle, int32_t mode) {
    (void)handle; (void)mode;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_duplicate(uint64_t src, uint64_t *out_dst) {
    (void)src;
    if (out_dst != NULL) { *out_dst = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_export_raw(
    uint64_t handle, uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_crypt(
    uint64_t handle, int32_t is_encrypt, int32_t pkcs7, int32_t query_only,
    uint8_t *iv, uint32_t iv_len, const uint8_t *in, uint32_t in_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)is_encrypt; (void)pkcs7; (void)query_only;
    (void)iv; (void)iv_len; (void)in; (void)in_len; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_cipher_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_pbkdf2(
    int32_t prf_alg, const uint8_t *password, uint32_t password_len,
    const uint8_t *salt, uint32_t salt_len, uint64_t iterations,
    uint8_t *out, uint32_t out_len
) {
    (void)prf_alg; (void)password; (void)password_len; (void)salt;
    (void)salt_len; (void)iterations; (void)out; (void)out_len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_pub_create(
    uint32_t key_bits, const uint8_t *der, uint32_t der_len, uint64_t *out_handle
) {
    (void)key_bits; (void)der; (void)der_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_verify(
    uint64_t handle, int32_t pad_mode, int32_t hash_alg, uint32_t salt_len,
    const uint8_t *digest, uint32_t digest_len, const uint8_t *sig, uint32_t sig_len
) {
    (void)handle; (void)pad_mode; (void)hash_alg; (void)salt_len;
    (void)digest; (void)digest_len; (void)sig; (void)sig_len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_BC_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
