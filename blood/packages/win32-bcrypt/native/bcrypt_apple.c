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
#define BC_TAG_RC4     (0x4ULL << 60)
#define BC_GEN_SHIFT   28u
#define BC_GEN_MASK    0xFFFFFFFFULL
#define BC_LOW_MASK    0x0FFFFFFFULL
#define BC_MAX_SLOTS   0x03FFFFFEu
#define BC_GEN_MAX     0xFFFFFFFEu
#define BC_GEN_RETIRED 0xFFFFFFFFu

#define BC_AES_BLOCK_SIZE 16u
#define BC_MAX_KEY        512u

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
        CC_MD4_CTX md4;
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
    uint8_t key[BC_MAX_KEY];
} bc_cipher_t;

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs; /* protected by g_bc_mu */
    CCCryptorRef ref;
} bc_rc4_t;

typedef struct {
    uint32_t refs; /* protected by g_bc_mu */
    uint32_t key_bits;
    uint8_t is_private;
    uint8_t is_ec;
    uint8_t pad0;
    uint8_t pad1;
    SecKeyRef key;
} bc_rsa_t;

/* Lock ordering: `g_bc_mu` protects only `g_hash_tbl`, `g_cipher_tbl`,
 * `g_rsa_tbl`, `g_rc4_tbl`, and object `refs` counters. It is never held while
 * locking an object mutex or invoking CommonCrypto / Security.framework routines. */
static pthread_mutex_t g_bc_mu = PTHREAD_MUTEX_INITIALIZER;
static bc_tbl_t g_hash_tbl   = { NULL, 0u, BC_FREE_END, BC_TAG_HASH };
static bc_tbl_t g_cipher_tbl = { NULL, 0u, BC_FREE_END, BC_TAG_CIPHER };
static bc_tbl_t g_rsa_tbl    = { NULL, 0u, BC_FREE_END, BC_TAG_RSA };
static bc_tbl_t g_rc4_tbl    = { NULL, 0u, BC_FREE_END, BC_TAG_RC4 };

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
        case ASPF_BC_HASH_MD4:    return (uint32_t)CC_MD4_DIGEST_LENGTH;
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
        case ASPF_BC_HASH_MD4:
            /* MD4 is retained strictly for legacy Windows binary compatibility. */
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
            (void)CC_MD4_Init(&h->ctx.md4);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
            break;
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
    if (is_hmac != 0) {
        CCHmacAlgorithm hmac_check = kCCHmacAlgSHA256;
        if (!bc_hmac_alg(alg, &hmac_check)) {
            return ASPF_BC_ERR_UNSUPPORTED;
        }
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
                case ASPF_BC_HASH_MD4:
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
                    (void)CC_MD4_Update(&h->ctx.md4, data, (CC_LONG)len);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
                    break;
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
                case ASPF_BC_HASH_MD4:
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
#endif
                    (void)CC_MD4_Final(out, &h->ctx.md4);
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
                    break;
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

static int bc_cipher_alg_info(int32_t alg, CCAlgorithm *out_cc, uint32_t *out_block_size) {
    switch (alg) {
        case ASPF_BC_CIPHER_AES:  *out_cc = kCCAlgorithmAES;  *out_block_size = 16u; return 1;
        case ASPF_BC_CIPHER_DES:  *out_cc = kCCAlgorithmDES;  *out_block_size = 8u;  return 1;
        case ASPF_BC_CIPHER_3DES: *out_cc = kCCAlgorithm3DES; *out_block_size = 8u;  return 1;
        case ASPF_BC_CIPHER_RC2:  *out_cc = kCCAlgorithmRC2;  *out_block_size = 8u;  return 1;
        case ASPF_BC_CIPHER_RC4:  *out_cc = kCCAlgorithmRC4;  *out_block_size = 0u;  return 1;
        default: return 0;
    }
}

static int bc_cipher_mode_valid(int32_t alg, int32_t mode, CCMode *out_mode, CCModeOptions *out_opts) {
    *out_mode = kCCModeCBC;
    *out_opts = 0u;
    if (alg == ASPF_BC_CIPHER_RC4) {
        return (mode == ASPF_BC_MODE_STREAM || mode == ASPF_BC_MODE_ECB);
    }
    switch (mode) {
        case ASPF_BC_MODE_ECB:
            *out_mode = kCCModeECB;
            return 1;
        case ASPF_BC_MODE_CBC:
            *out_mode = kCCModeCBC;
            return 1;
        case ASPF_BC_MODE_CTR:
            if (alg != ASPF_BC_CIPHER_AES) { return 0; }
            *out_mode = kCCModeCTR;
            *out_opts = kCCModeOptionCTR_BE;
            return 1;
        default:
            return 0;
    }
}

static int bc_cipher_key_len_valid(int32_t alg, uint32_t key_len) {
    switch (alg) {
        case ASPF_BC_CIPHER_AES:
            return key_len == (uint32_t)kCCKeySizeAES128 ||
                   key_len == (uint32_t)kCCKeySizeAES192 ||
                   key_len == (uint32_t)kCCKeySizeAES256;
        case ASPF_BC_CIPHER_DES:
            return key_len == (uint32_t)kCCKeySizeDES;
        case ASPF_BC_CIPHER_3DES:
            return key_len == 16u || key_len == (uint32_t)kCCKeySize3DES;
        case ASPF_BC_CIPHER_RC2:
            return key_len >= (uint32_t)kCCKeySizeMinRC2 && key_len <= (uint32_t)kCCKeySizeMaxRC2;
        case ASPF_BC_CIPHER_RC4:
            return key_len >= (uint32_t)kCCKeySizeMinRC4 && key_len <= (uint32_t)kCCKeySizeMaxRC4;
        default:
            return 0;
    }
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

/* Constant-time PKCS#7 padding validation for a final block of `block_size` (8 or 16) bytes. */
static int bc_pkcs7_unpad_ct(const uint8_t *block, uint32_t block_size, uint32_t *out_plain_len) {
    uint32_t pad = (uint32_t)block[block_size - 1u];
    uint32_t is_zero = ((pad | (uint32_t)(0u - pad)) >> 31) ^ 1u;
    uint32_t too_big = (uint32_t)(block_size - pad) >> 31;
    uint32_t valid = (is_zero ^ 1u) & (too_big ^ 1u);
    uint32_t pad_eff = pad & (uint32_t)(0u - valid);
    uint32_t start = block_size - pad_eff;
    uint32_t diff = 0u;
    for (uint32_t i = 0u; i < block_size; ++i) {
        uint32_t in_pad = ((uint32_t)((int32_t)i - (int32_t)start) >> 31) ^ 1u;
        uint32_t mask = (uint32_t)(0u - in_pad);
        diff |= mask & ((uint32_t)block[i] ^ pad);
    }
    uint32_t diff_zero = ((diff | (uint32_t)(0u - diff)) >> 31) ^ 1u;
    valid &= diff_zero;
    *out_plain_len = (block_size - pad_eff) & (uint32_t)(0u - valid);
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
    CCAlgorithm cc_alg = kCCAlgorithmAES;
    uint32_t block_size = 16u;
    if (!bc_cipher_alg_info(alg, &cc_alg, &block_size)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    if (!bc_cipher_mode_valid(alg, mode, &cc_mode, &cc_opts)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    if (key == NULL || !bc_cipher_key_len_valid(alg, key_len) || key_len > BC_MAX_KEY) {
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
    bc_cipher_t *c = bc_cipher_acquire(handle);
    if (c == NULL) {
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    int32_t status = ASPF_BC_OK;
    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    (void)pthread_mutex_lock(&c->mu);
    if (!bc_cipher_mode_valid(c->alg, mode, &cc_mode, &cc_opts)) {
        status = ASPF_BC_ERR_UNSUPPORTED;
    } else {
        c->mode = mode;
    }
    (void)pthread_mutex_unlock(&c->mu);
    bc_cipher_release(c);
    return status;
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
    uint8_t key_copy[BC_MAX_KEY];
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

    int32_t alg = 0;
    int32_t mode = 0;
    uint32_t key_len = 0u;
    uint8_t key_copy[BC_MAX_KEY];
    uint8_t iv_work[BC_AES_BLOCK_SIZE];
    uint8_t tail_buf[BC_AES_BLOCK_SIZE];
    memset(key_copy, 0, sizeof(key_copy));
    memset(iv_work, 0, sizeof(iv_work));
    memset(tail_buf, 0, sizeof(tail_buf));

    (void)pthread_mutex_lock(&c->mu);
    alg = c->alg;
    mode = c->mode;
    key_len = c->key_len;
    memcpy(key_copy, c->key, (size_t)key_len);
    (void)pthread_mutex_unlock(&c->mu);
    bc_cipher_release(c);

    int32_t status = ASPF_BC_OK;
    CCCryptorRef ref = NULL;

    CCAlgorithm cc_alg = kCCAlgorithmAES;
    uint32_t block_size = BC_AES_BLOCK_SIZE;
    if (!bc_cipher_alg_info(alg, &cc_alg, &block_size)) {
        status = ASPF_BC_ERR_UNSUPPORTED;
        goto cleanup;
    }
    int is_rc4 = (alg == ASPF_BC_CIPHER_RC4);
    CCMode cc_mode = kCCModeCBC;
    CCModeOptions cc_opts = 0u;
    if (!bc_cipher_mode_valid(alg, mode, &cc_mode, &cc_opts)) {
        status = ASPF_BC_ERR_UNSUPPORTED;
        goto cleanup;
    }
    if (mode == ASPF_BC_MODE_CTR && pkcs7 != 0) {
        status = ASPF_BC_ERR_INVALID_PARAM;
        goto cleanup;
    }

    uint32_t eff_key_len = key_len;
    if (alg == ASPF_BC_CIPHER_3DES && key_len == 16u) {
        memcpy(key_copy + 16u, key_copy, 8u);
        eff_key_len = 24u;
    }

    /* Validate input sizing and compute required output length / upper bound. */
    uint32_t needed = 0u;
    if (is_rc4 || mode == ASPF_BC_MODE_CTR) {
        needed = in_len;
    } else if (is_encrypt != 0) {
        if (pkcs7 != 0) {
            if (in_len > UINT32_MAX - block_size) {
                status = ASPF_BC_ERR_INVALID_PARAM;
                goto cleanup;
            }
            needed = ((in_len / block_size) + 1u) * block_size;
        } else {
            if ((in_len % block_size) != 0u) {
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
            if ((in_len % block_size) != 0u) {
                status = ASPF_BC_ERR_ALIGNMENT;
                goto cleanup;
            }
            needed = in_len;
        } else {
            if ((in_len % block_size) != 0u) {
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
    if (!is_rc4 && (mode == ASPF_BC_MODE_CBC || mode == ASPF_BC_MODE_CTR)) {
        if (iv_len == 0u) {
            iv_ptr = iv_work;
        } else if (iv_len == block_size && iv != NULL) {
            memcpy(iv_work, iv, (size_t)block_size);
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

    int decrypt_pkcs7 = (!is_rc4 && is_encrypt == 0 && pkcs7 != 0 && mode != ASPF_BC_MODE_CTR);
    uint32_t min_update_cap = decrypt_pkcs7 ? (in_len - block_size) : needed;
    if ((min_update_cap > 0u && out == NULL) || out_cap < min_update_cap) {
        *out_len = needed;
        status = ASPF_BC_ERR_BUFFER_TOO_SMALL;
        goto cleanup;
    }

    CCOperation cc_op = (is_encrypt != 0) ? kCCEncrypt : kCCDecrypt;
    CCCryptorStatus cc_st = kCCSuccess;
    if (is_rc4) {
        cc_st = CCCryptorCreate(cc_op, kCCAlgorithmRC4, 0u, key_copy, (size_t)eff_key_len, NULL, &ref);
    } else {
        CCPadding cc_pad = (is_encrypt != 0 && pkcs7 != 0 && mode != ASPF_BC_MODE_CTR)
            ? ccPKCS7Padding
            : ccNoPadding;
        cc_st = CCCryptorCreateWithMode(
            cc_op, cc_mode, cc_alg, cc_pad, iv_ptr,
            key_copy, (size_t)eff_key_len, NULL, 0u, 0, cc_opts, &ref
        );
    }
    if (cc_st != kCCSuccess) {
        status = bc_cc_status_to_err(cc_st);
        goto cleanup;
    }

    size_t moved1 = 0u;
    size_t moved2 = 0u;
    const void *in_ptr = (in_len > 0u) ? (const void *)in : (const void *)&g_empty_byte;

    if (decrypt_pkcs7) {
        size_t prefix_len = (size_t)(in_len - block_size);
        if (prefix_len > 0u) {
            cc_st = CCCryptorUpdate(ref, in_ptr, prefix_len, out, (size_t)out_cap, &moved1);
            if (cc_st != kCCSuccess || moved1 != prefix_len) {
                bc_secure_zero(out, (size_t)out_cap);
                status = (cc_st != kCCSuccess) ? bc_cc_status_to_err(cc_st) : ASPF_BC_ERR_DATA_ERROR;
                goto cleanup;
            }
        }
        cc_st = CCCryptorUpdate(
            ref, in + prefix_len, (size_t)block_size, tail_buf, (size_t)block_size, &moved2
        );
        if (cc_st != kCCSuccess || moved2 != (size_t)block_size) {
            if (out != NULL && moved1 > 0u) { bc_secure_zero(out, moved1); }
            status = (cc_st != kCCSuccess) ? bc_cc_status_to_err(cc_st) : ASPF_BC_ERR_DATA_ERROR;
            goto cleanup;
        }
        uint32_t tail_plain = 0u;
        if (!bc_pkcs7_unpad_ct(tail_buf, block_size, &tail_plain)) {
            if (out != NULL && moved1 > 0u) { bc_secure_zero(out, moved1); }
            status = ASPF_BC_ERR_DATA_ERROR;
            goto cleanup;
        }
        uint32_t total = (uint32_t)moved1 + tail_plain;
        if (total > out_cap || (tail_plain > 0u && out == NULL)) {
            if (out != NULL && moved1 > 0u) { bc_secure_zero(out, moved1); }
            *out_len = total;
            status = ASPF_BC_ERR_BUFFER_TOO_SMALL;
            goto cleanup;
        }
        if (tail_plain > 0u) { memcpy(out + moved1, tail_buf, (size_t)tail_plain); }
        *out_len = total;
    } else {
        if (in_len > 0u) {
            cc_st = CCCryptorUpdate(ref, in_ptr, (size_t)in_len, out, (size_t)out_cap, &moved1);
            if (cc_st != kCCSuccess) {
                bc_secure_zero(out, (size_t)out_cap);
                status = bc_cc_status_to_err(cc_st);
                if (status == ASPF_BC_ERR_BUFFER_TOO_SMALL) { *out_len = needed; }
                goto cleanup;
            }
        }
        if (!is_rc4 && mode != ASPF_BC_MODE_CTR) {
            cc_st = CCCryptorFinal(ref, out + moved1, (size_t)out_cap - moved1, &moved2);
            if (cc_st != kCCSuccess) {
                bc_secure_zero(out, (size_t)out_cap);
                status = bc_cc_status_to_err(cc_st);
                if (status == ASPF_BC_ERR_BUFFER_TOO_SMALL) { *out_len = needed; }
                goto cleanup;
            }
            *out_len = (uint32_t)(moved1 + moved2);
        } else {
            *out_len = (uint32_t)moved1;
        }
    }

    if (!is_rc4 && iv != NULL && iv_len == block_size) {
        if (mode == ASPF_BC_MODE_CBC) {
            if (is_encrypt != 0 && *out_len >= block_size) {
                memcpy(iv, out + (*out_len - block_size), (size_t)block_size);
            } else if (is_encrypt == 0 && in_len >= block_size) {
                memcpy(iv, in + (in_len - block_size), (size_t)block_size);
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
 * Stateful legacy RC4 stream helpers (CommonCrypto kCCAlgorithmRC4)
 * ------------------------------------------------------------------------- */

static void bc_rc4_free(bc_rc4_t *r) {
    if (r == NULL) { return; }
    if (r->ref != NULL) { (void)CCCryptorRelease(r->ref); }
    (void)pthread_mutex_destroy(&r->mu);
    bc_secure_zero(r, sizeof(*r));
    free(r);
}

static bc_rc4_t *bc_rc4_acquire(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_slot_t *slot = bc_tbl_find_locked(&g_rc4_tbl, handle, NULL);
    bc_rc4_t *r = NULL;
    if (slot != NULL) {
        r = (bc_rc4_t *)slot->ptr;
        if (r->refs < UINT32_MAX) { r->refs += 1u; } else { r = NULL; }
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    return r;
}

static void bc_rc4_release(bc_rc4_t *r) {
    int should_free = 0;
    (void)pthread_mutex_lock(&g_bc_mu);
    if (r->refs > 0u) {
        r->refs -= 1u;
        should_free = (r->refs == 0u);
    }
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (should_free) { bc_rc4_free(r); }
}

int32_t aspf_bc_rc4_create(const uint8_t *key, uint32_t key_len, uint64_t *out_handle) {
    if (out_handle == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_handle = 0u;
    if (key == NULL || !bc_cipher_key_len_valid(ASPF_BC_CIPHER_RC4, key_len)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    CCCryptorRef ref = NULL;
    CCCryptorStatus st = CCCryptorCreate(kCCEncrypt, kCCAlgorithmRC4, 0u, key, (size_t)key_len, NULL, &ref);
    if (st != kCCSuccess || ref == NULL) {
        return bc_cc_status_to_err(st);
    }
    bc_rc4_t *r = (bc_rc4_t *)calloc(1u, sizeof(bc_rc4_t));
    if (r == NULL) {
        (void)CCCryptorRelease(ref);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    if (pthread_mutex_init(&r->mu, NULL) != 0) {
        (void)CCCryptorRelease(ref);
        free(r);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    r->refs = 1u;
    r->ref = ref;
    (void)pthread_mutex_lock(&g_bc_mu);
    uint64_t h = bc_tbl_insert_locked(&g_rc4_tbl, r);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (h == 0u) {
        bc_rc4_free(r);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    *out_handle = h;
    return ASPF_BC_OK;
}

int32_t aspf_bc_rc4_update(uint64_t handle, const uint8_t *in, uint32_t len, uint8_t *out) {
    if (len > 0u && (in == NULL || out == NULL)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_rc4_t *r = bc_rc4_acquire(handle);
    if (r == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    int32_t status = ASPF_BC_OK;
    if (len > 0u) {
        size_t moved = 0u;
        (void)pthread_mutex_lock(&r->mu);
        CCCryptorStatus st = CCCryptorUpdate(r->ref, in, (size_t)len, out, (size_t)len, &moved);
        (void)pthread_mutex_unlock(&r->mu);
        if (st != kCCSuccess || moved != (size_t)len) {
            status = (st != kCCSuccess) ? bc_cc_status_to_err(st) : ASPF_BC_ERR_DATA_ERROR;
        }
    }
    bc_rc4_release(r);
    return status;
}

int32_t aspf_bc_rc4_destroy(uint64_t handle) {
    (void)pthread_mutex_lock(&g_bc_mu);
    bc_rc4_t *r = (bc_rc4_t *)bc_tbl_remove_locked(&g_rc4_tbl, handle);
    (void)pthread_mutex_unlock(&g_bc_mu);
    if (r == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    bc_rc4_release(r);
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

static int32_t bc_key_insert(
    uint32_t key_bits,
    uint8_t is_private,
    uint8_t is_ec,
    SecKeyRef sec_key,
    uint64_t *out_handle
) {
    bc_rsa_t *obj = (bc_rsa_t *)calloc(1u, sizeof(bc_rsa_t));
    if (obj == NULL) {
        CFRelease(sec_key);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    obj->refs = 1u;
    obj->key_bits = key_bits;
    obj->is_private = is_private;
    obj->is_ec = is_ec;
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

static int32_t bc_copy_cfdata_out(CFDataRef data, uint8_t *out, uint32_t out_cap, uint32_t *out_len) {
    CFIndex n = CFDataGetLength(data);
    if (n < 0 || (uint64_t)n > UINT32_MAX) {
        return ASPF_BC_ERR_DATA_ERROR;
    }
    uint32_t len = (uint32_t)n;
    *out_len = len;
    if (len == 0u) {
        return ASPF_BC_OK;
    }
    if (out == NULL || out_cap < len) {
        return ASPF_BC_ERR_BUFFER_TOO_SMALL;
    }
    const uint8_t *ptr = CFDataGetBytePtr(data);
    if (ptr == NULL) {
        return ASPF_BC_ERR_DATA_ERROR;
    }
    memcpy(out, ptr, (size_t)len);
    return ASPF_BC_OK;
}

static int32_t bc_rsa_create_with_data(
    uint32_t key_bits,
    uint8_t is_private,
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
    if (key_data == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    int32_t bits_i32 = (int32_t)key_bits;
    CFNumberRef bits_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bits_i32);
    if (bits_num == NULL) {
        CFRelease(key_data);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    const void *keys[3] = { kSecAttrKeyType, kSecAttrKeyClass, kSecAttrKeySizeInBits };
    const void *vals[3] = {
        kSecAttrKeyTypeRSA,
        is_private ? kSecAttrKeyClassPrivate : kSecAttrKeyClassPublic,
        bits_num
    };
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, keys, vals, 3,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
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
    return bc_key_insert(key_bits, is_private, 0u, sec_key, out_handle);
}

int32_t aspf_bc_rsa_pub_create(
    uint32_t key_bits,
    const uint8_t *der,
    uint32_t der_len,
    uint64_t *out_handle
) {
    return bc_rsa_create_with_data(key_bits, 0u, der, der_len, out_handle);
}

int32_t aspf_bc_rsa_priv_create(
    uint32_t key_bits,
    const uint8_t *der,
    uint32_t der_len,
    uint64_t *out_handle
) {
    return bc_rsa_create_with_data(key_bits, 1u, der, der_len, out_handle);
}

int32_t aspf_bc_rsa_generate(uint32_t key_bits, uint64_t *out_handle) {
    if (out_handle == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_handle = 0u;
    if (key_bits < 1024u || key_bits > 4096u || (key_bits % 64u) != 0u) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    int32_t bits_i32 = (int32_t)key_bits;
    CFNumberRef bits_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bits_i32);
    if (bits_num == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    const void *keys[3] = { kSecAttrKeyType, kSecAttrKeySizeInBits, kSecAttrIsPermanent };
    const void *vals[3] = { kSecAttrKeyTypeRSA, bits_num, kCFBooleanFalse };
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, keys, vals, 3,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(bits_num);
    if (attrs == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    CFErrorRef err = NULL;
    SecKeyRef sec_key = SecKeyCreateRandomKey(attrs, &err);
    CFRelease(attrs);
    if (sec_key == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    return bc_key_insert(key_bits, 1u, 0u, sec_key, out_handle);
}

int32_t aspf_bc_rsa_duplicate(uint64_t src, uint64_t *out_dst) {
    if (out_dst == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_dst = 0u;
    bc_rsa_t *obj = bc_rsa_acquire(src);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    SecKeyRef retained = (SecKeyRef)CFRetain(obj->key);
    uint32_t bits = obj->key_bits;
    uint8_t is_priv = obj->is_private;
    uint8_t is_ec = obj->is_ec;
    bc_rsa_release(obj);
    return bc_key_insert(bits, is_priv, is_ec, retained, out_dst);
}

int32_t aspf_bc_rsa_export(
    uint64_t handle,
    int32_t want_private,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_len = 0u;
    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (want_private != 0 && obj->is_private == 0u) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    SecKeyRef target = obj->key;
    int release_target = 0;
    if (want_private == 0 && obj->is_private != 0u) {
        target = SecKeyCopyPublicKey(obj->key);
        if (target == NULL) {
            bc_rsa_release(obj);
            return ASPF_BC_ERR_INVALID_PARAM;
        }
        release_target = 1;
    }
    CFErrorRef err = NULL;
    CFDataRef data = SecKeyCopyExternalRepresentation(target, &err);
    if (release_target) { CFRelease(target); }
    bc_rsa_release(obj);
    if (data == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    int32_t rc = bc_copy_cfdata_out(data, out, out_cap, out_len);
    CFRelease(data);
    return rc;
}

static const uint8_t k_md5_digest_info_prefix[18] = {
    0x30u, 0x20u, 0x30u, 0x0cu, 0x06u, 0x08u, 0x2au, 0x86u, 0x48u,
    0x86u, 0xf7u, 0x0du, 0x02u, 0x05u, 0x05u, 0x00u, 0x04u, 0x10u
};

static int32_t bc_rsa_sig_alg(
    int32_t pad_mode,
    int32_t hash_alg,
    uint32_t salt_len,
    const uint8_t *digest,
    uint32_t digest_len,
    uint8_t md5_di_buf[34],
    SecKeyAlgorithm *out_alg,
    const uint8_t **out_ptr,
    uint32_t *out_len
) {
    *out_ptr = digest;
    *out_len = digest_len;
    if (pad_mode == ASPF_BC_PAD_PKCS1) {
        switch (hash_alg) {
            case ASPF_BC_HASH_NONE:
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15Raw;
                return ASPF_BC_OK;
            case ASPF_BC_HASH_MD5:
                if (digest_len != 16u) { return ASPF_BC_ERR_INVALID_PARAM; }
                memcpy(md5_di_buf, k_md5_digest_info_prefix, 18u);
                memcpy(md5_di_buf + 18u, digest, 16u);
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15Raw;
                *out_ptr = md5_di_buf;
                *out_len = 34u;
                return ASPF_BC_OK;
            case ASPF_BC_HASH_SHA1:
                if (digest_len != 20u) { return ASPF_BC_ERR_INVALID_PARAM; }
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA1;
                return ASPF_BC_OK;
            case ASPF_BC_HASH_SHA256:
                if (digest_len != 32u) { return ASPF_BC_ERR_INVALID_PARAM; }
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256;
                return ASPF_BC_OK;
            case ASPF_BC_HASH_SHA384:
                if (digest_len != 48u) { return ASPF_BC_ERR_INVALID_PARAM; }
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA384;
                return ASPF_BC_OK;
            case ASPF_BC_HASH_SHA512:
                if (digest_len != 64u) { return ASPF_BC_ERR_INVALID_PARAM; }
                *out_alg = kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA512;
                return ASPF_BC_OK;
            default:
                return ASPF_BC_ERR_UNSUPPORTED;
        }
    }
    if (pad_mode == ASPF_BC_PAD_PSS) {
        uint32_t expected_salt = 0u;
        switch (hash_alg) {
            case ASPF_BC_HASH_SHA1:   *out_alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA1;   expected_salt = 20u; break;
            case ASPF_BC_HASH_SHA256: *out_alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA256; expected_salt = 32u; break;
            case ASPF_BC_HASH_SHA384: *out_alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA384; expected_salt = 48u; break;
            case ASPF_BC_HASH_SHA512: *out_alg = kSecKeyAlgorithmRSASignatureDigestPSSSHA512; expected_salt = 64u; break;
            default:                  return ASPF_BC_ERR_UNSUPPORTED;
        }
        if (digest_len != expected_salt) { return ASPF_BC_ERR_INVALID_PARAM; }
        if (salt_len != expected_salt) { return ASPF_BC_ERR_UNSUPPORTED; }
        return ASPF_BC_OK;
    }
    return ASPF_BC_ERR_INVALID_PARAM;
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
    uint8_t md5_di[34];
    SecKeyAlgorithm alg = NULL;
    const uint8_t *use_ptr = NULL;
    uint32_t use_len = 0u;
    int32_t prep = bc_rsa_sig_alg(pad_mode, hash_alg, salt_len, digest, digest_len, md5_di, &alg, &use_ptr, &use_len);
    if (prep != ASPF_BC_OK) { return prep; }

    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (obj->is_ec != 0u) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    SecKeyRef pub = obj->key;
    int release_pub = 0;
    if (obj->is_private != 0u) {
        pub = SecKeyCopyPublicKey(obj->key);
        if (pub == NULL) {
            bc_rsa_release(obj);
            return ASPF_BC_ERR_INVALID_PARAM;
        }
        release_pub = 1;
    }
    CFDataRef digest_cf = CFDataCreate(kCFAllocatorDefault, use_ptr, (CFIndex)use_len);
    CFDataRef sig_cf = CFDataCreate(kCFAllocatorDefault, sig, (CFIndex)sig_len);
    if (digest_cf == NULL || sig_cf == NULL) {
        if (digest_cf != NULL) { CFRelease(digest_cf); }
        if (sig_cf != NULL) { CFRelease(sig_cf); }
        if (release_pub) { CFRelease(pub); }
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    Boolean ok = SecKeyVerifySignature(pub, alg, digest_cf, sig_cf, &err);
    CFRelease(sig_cf);
    CFRelease(digest_cf);
    if (release_pub) { CFRelease(pub); }
    bc_rsa_release(obj);
    if (err != NULL) { CFRelease(err); }
    return ok ? ASPF_BC_OK : ASPF_BC_ERR_INVALID_SIGNATURE;
}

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
) {
    if (out_len == NULL || digest == NULL || digest_len == 0u) {
        if (out_len != NULL) { *out_len = 0u; }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_len = 0u;
    uint8_t md5_di[34];
    SecKeyAlgorithm alg = NULL;
    const uint8_t *use_ptr = NULL;
    uint32_t use_len = 0u;
    int32_t prep = bc_rsa_sig_alg(pad_mode, hash_alg, salt_len, digest, digest_len, md5_di, &alg, &use_ptr, &use_len);
    if (prep != ASPF_BC_OK) { return prep; }

    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (obj->is_ec != 0u || obj->is_private == 0u) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    uint32_t sig_size = (obj->key_bits + 7u) / 8u;
    if (out == NULL || out_cap < sig_size) {
        *out_len = sig_size;
        bc_rsa_release(obj);
        return ASPF_BC_ERR_BUFFER_TOO_SMALL;
    }
    CFDataRef digest_cf = CFDataCreate(kCFAllocatorDefault, use_ptr, (CFIndex)use_len);
    if (digest_cf == NULL) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    CFDataRef sig_cf = SecKeyCreateSignature(obj->key, alg, digest_cf, &err);
    CFRelease(digest_cf);
    bc_rsa_release(obj);
    if (sig_cf == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_DATA_ERROR;
    }
    int32_t rc = bc_copy_cfdata_out(sig_cf, out, out_cap, out_len);
    CFRelease(sig_cf);
    return rc;
}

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
) {
    if (out_len == NULL || (in_len > 0u && in == NULL)) {
        if (out_len != NULL) { *out_len = 0u; }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_len = 0u;
    SecKeyAlgorithm alg = NULL;
    if (pad_mode == ASPF_BC_PAD_NONE) {
        alg = kSecKeyAlgorithmRSAEncryptionRaw;
    } else if (pad_mode == ASPF_BC_PAD_PKCS1) {
        alg = kSecKeyAlgorithmRSAEncryptionPKCS1;
    } else if (pad_mode == ASPF_BC_PAD_OAEP) {
        switch (hash_alg) {
            case ASPF_BC_HASH_NONE:
            case ASPF_BC_HASH_SHA1:   alg = kSecKeyAlgorithmRSAEncryptionOAEPSHA1;   break;
            case ASPF_BC_HASH_SHA256: alg = kSecKeyAlgorithmRSAEncryptionOAEPSHA256; break;
            case ASPF_BC_HASH_SHA384: alg = kSecKeyAlgorithmRSAEncryptionOAEPSHA384; break;
            case ASPF_BC_HASH_SHA512: alg = kSecKeyAlgorithmRSAEncryptionOAEPSHA512; break;
            default:                  return ASPF_BC_ERR_UNSUPPORTED;
        }
    } else {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (obj->is_ec != 0u || (is_encrypt == 0 && obj->is_private == 0u)) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    uint32_t mod_size = (obj->key_bits + 7u) / 8u;
    if (is_encrypt != 0 && (out == NULL || out_cap < mod_size)) {
        *out_len = mod_size;
        bc_rsa_release(obj);
        return ASPF_BC_ERR_BUFFER_TOO_SMALL;
    }
    SecKeyRef target = obj->key;
    int release_target = 0;
    if (is_encrypt != 0 && obj->is_private != 0u) {
        target = SecKeyCopyPublicKey(obj->key);
        if (target == NULL) {
            bc_rsa_release(obj);
            return ASPF_BC_ERR_INVALID_PARAM;
        }
        release_target = 1;
    }
    const uint8_t *in_ptr = (in_len > 0u) ? in : &g_empty_byte;
    CFDataRef in_cf = CFDataCreate(kCFAllocatorDefault, in_ptr, (CFIndex)in_len);
    if (in_cf == NULL) {
        if (release_target) { CFRelease(target); }
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    CFDataRef res_cf = (is_encrypt != 0)
        ? SecKeyCreateEncryptedData(target, alg, in_cf, &err)
        : SecKeyCreateDecryptedData(target, alg, in_cf, &err);
    CFRelease(in_cf);
    if (release_target) { CFRelease(target); }
    bc_rsa_release(obj);
    if (res_cf == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_DATA_ERROR;
    }
    int32_t rc = bc_copy_cfdata_out(res_cf, out, out_cap, out_len);
    CFRelease(res_cf);
    return rc;
}

static uint32_t bc_ec_coord_len(uint32_t curve_bits) {
    switch (curve_bits) {
        case 256u: return 32u;
        case 384u: return 48u;
        case 521u: return 66u;
        default:   return 0u;
    }
}

int32_t aspf_bc_ec_generate(uint32_t curve_bits, uint64_t *out_handle) {
    if (out_handle == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_handle = 0u;
    if (bc_ec_coord_len(curve_bits) == 0u) { return ASPF_BC_ERR_UNSUPPORTED; }
    int32_t bits_i32 = (int32_t)curve_bits;
    CFNumberRef bits_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bits_i32);
    if (bits_num == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    const void *keys[3] = { kSecAttrKeyType, kSecAttrKeySizeInBits, kSecAttrIsPermanent };
    const void *vals[3] = { kSecAttrKeyTypeECSECPrimeRandom, bits_num, kCFBooleanFalse };
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, keys, vals, 3,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(bits_num);
    if (attrs == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    CFErrorRef err = NULL;
    SecKeyRef sec_key = SecKeyCreateRandomKey(attrs, &err);
    CFRelease(attrs);
    if (sec_key == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    return bc_key_insert(curve_bits, 1u, 1u, sec_key, out_handle);
}

int32_t aspf_bc_ec_create(
    uint32_t curve_bits,
    int32_t is_private,
    const uint8_t *raw,
    uint32_t raw_len,
    uint64_t *out_handle
) {
    if (out_handle == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_handle = 0u;
    uint32_t coord = bc_ec_coord_len(curve_bits);
    if (coord == 0u) { return ASPF_BC_ERR_UNSUPPORTED; }
    uint32_t expected = 1u + (is_private != 0 ? 3u : 2u) * coord;
    if (raw == NULL || raw_len != expected || raw[0] != 0x04u) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    CFDataRef key_data = CFDataCreate(kCFAllocatorDefault, raw, (CFIndex)raw_len);
    if (key_data == NULL) { return ASPF_BC_ERR_NO_MEMORY; }
    int32_t bits_i32 = (int32_t)curve_bits;
    CFNumberRef bits_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bits_i32);
    if (bits_num == NULL) {
        CFRelease(key_data);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    const void *keys[3] = { kSecAttrKeyType, kSecAttrKeyClass, kSecAttrKeySizeInBits };
    const void *vals[3] = {
        kSecAttrKeyTypeECSECPrimeRandom,
        (is_private != 0) ? kSecAttrKeyClassPrivate : kSecAttrKeyClassPublic,
        bits_num
    };
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, keys, vals, 3,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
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
    return bc_key_insert(curve_bits, (is_private != 0) ? 1u : 0u, 1u, sec_key, out_handle);
}

int32_t aspf_bc_ec_sign(
    uint64_t handle,
    int32_t raw_p1363,
    const uint8_t *digest,
    uint32_t digest_len,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL || digest == NULL || digest_len == 0u) {
        if (out_len != NULL) { *out_len = 0u; }
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    *out_len = 0u;
    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (obj->is_ec == 0u || obj->is_private == 0u) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    if (raw_p1363 != 0) {
        uint32_t sig_size = 2u * bc_ec_coord_len(obj->key_bits);
        if (out == NULL || out_cap < sig_size) {
            *out_len = sig_size;
            bc_rsa_release(obj);
            return ASPF_BC_ERR_BUFFER_TOO_SMALL;
        }
    }
    SecKeyAlgorithm alg = (raw_p1363 != 0)
        ? kSecKeyAlgorithmECDSASignatureDigestRFC4754
        : kSecKeyAlgorithmECDSASignatureDigestX962;
    CFDataRef digest_cf = CFDataCreate(kCFAllocatorDefault, digest, (CFIndex)digest_len);
    if (digest_cf == NULL) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    CFDataRef sig_cf = SecKeyCreateSignature(obj->key, alg, digest_cf, &err);
    CFRelease(digest_cf);
    bc_rsa_release(obj);
    if (sig_cf == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_DATA_ERROR;
    }
    int32_t rc = bc_copy_cfdata_out(sig_cf, out, out_cap, out_len);
    CFRelease(sig_cf);
    return rc;
}

int32_t aspf_bc_ec_verify(
    uint64_t handle,
    int32_t raw_p1363,
    const uint8_t *digest,
    uint32_t digest_len,
    const uint8_t *sig,
    uint32_t sig_len
) {
    if (digest == NULL || digest_len == 0u || sig == NULL || sig_len == 0u) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    bc_rsa_t *obj = bc_rsa_acquire(handle);
    if (obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    if (obj->is_ec == 0u) {
        bc_rsa_release(obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    SecKeyRef pub = obj->key;
    int release_pub = 0;
    if (obj->is_private != 0u) {
        pub = SecKeyCopyPublicKey(obj->key);
        if (pub == NULL) {
            bc_rsa_release(obj);
            return ASPF_BC_ERR_INVALID_PARAM;
        }
        release_pub = 1;
    }
    SecKeyAlgorithm alg = (raw_p1363 != 0)
        ? kSecKeyAlgorithmECDSASignatureDigestRFC4754
        : kSecKeyAlgorithmECDSASignatureDigestX962;
    CFDataRef digest_cf = CFDataCreate(kCFAllocatorDefault, digest, (CFIndex)digest_len);
    CFDataRef sig_cf = CFDataCreate(kCFAllocatorDefault, sig, (CFIndex)sig_len);
    if (digest_cf == NULL || sig_cf == NULL) {
        if (digest_cf != NULL) { CFRelease(digest_cf); }
        if (sig_cf != NULL) { CFRelease(sig_cf); }
        if (release_pub) { CFRelease(pub); }
        bc_rsa_release(obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    Boolean ok = SecKeyVerifySignature(pub, alg, digest_cf, sig_cf, &err);
    CFRelease(sig_cf);
    CFRelease(digest_cf);
    if (release_pub) { CFRelease(pub); }
    bc_rsa_release(obj);
    if (err != NULL) { CFRelease(err); }
    return ok ? ASPF_BC_OK : ASPF_BC_ERR_INVALID_SIGNATURE;
}

int32_t aspf_bc_ecdh_agree(
    uint64_t priv_handle,
    uint64_t pub_handle,
    uint8_t *out,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len == NULL) { return ASPF_BC_ERR_INVALID_PARAM; }
    *out_len = 0u;
    bc_rsa_t *priv_obj = bc_rsa_acquire(priv_handle);
    if (priv_obj == NULL) { return ASPF_BC_ERR_INVALID_HANDLE; }
    bc_rsa_t *pub_obj = bc_rsa_acquire(pub_handle);
    if (pub_obj == NULL) {
        bc_rsa_release(priv_obj);
        return ASPF_BC_ERR_INVALID_HANDLE;
    }
    if (priv_obj->is_ec == 0u || priv_obj->is_private == 0u ||
        pub_obj->is_ec == 0u || priv_obj->key_bits != pub_obj->key_bits) {
        bc_rsa_release(pub_obj);
        bc_rsa_release(priv_obj);
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    uint32_t coord = bc_ec_coord_len(priv_obj->key_bits);
    if (out == NULL || out_cap < coord) {
        *out_len = coord;
        bc_rsa_release(pub_obj);
        bc_rsa_release(priv_obj);
        return ASPF_BC_ERR_BUFFER_TOO_SMALL;
    }
    SecKeyRef pub = pub_obj->key;
    int release_pub = 0;
    if (pub_obj->is_private != 0u) {
        pub = SecKeyCopyPublicKey(pub_obj->key);
        if (pub == NULL) {
            bc_rsa_release(pub_obj);
            bc_rsa_release(priv_obj);
            return ASPF_BC_ERR_INVALID_PARAM;
        }
        release_pub = 1;
    }
    CFDictionaryRef params = CFDictionaryCreate(
        kCFAllocatorDefault, NULL, NULL, 0,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    if (params == NULL) {
        if (release_pub) { CFRelease(pub); }
        bc_rsa_release(pub_obj);
        bc_rsa_release(priv_obj);
        return ASPF_BC_ERR_NO_MEMORY;
    }
    CFErrorRef err = NULL;
    CFDataRef secret_cf = SecKeyCopyKeyExchangeResult(
        priv_obj->key, kSecKeyAlgorithmECDHKeyExchangeStandard, pub, params, &err
    );
    CFRelease(params);
    if (release_pub) { CFRelease(pub); }
    bc_rsa_release(pub_obj);
    bc_rsa_release(priv_obj);
    if (secret_cf == NULL) {
        if (err != NULL) { CFRelease(err); }
        return ASPF_BC_ERR_DATA_ERROR;
    }
    int32_t rc = bc_copy_cfdata_out(secret_cf, out, out_cap, out_len);
    CFRelease(secret_cf);
    return rc;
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

int32_t aspf_bc_digest_sha256(const uint8_t *data, uint64_t len, uint8_t *out) {
    if (out == NULL || (len > 0u && data == NULL)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    CC_SHA256_CTX ctx;
    (void)CC_SHA256_Init(&ctx);
    uint64_t off = 0u;
    while (off < len) {
        uint64_t rem = len - off;
        CC_LONG chunk = (rem > (uint64_t)UINT32_MAX) ? (CC_LONG)UINT32_MAX : (CC_LONG)rem;
        (void)CC_SHA256_Update(&ctx, data + off, chunk);
        off += (uint64_t)chunk;
    }
    (void)CC_SHA256_Final(out, &ctx);
    bc_secure_zero(&ctx, sizeof(ctx));
    return ASPF_BC_OK;
}

int32_t aspf_bc_digest_sha1(const uint8_t *data, uint64_t len, uint8_t *out) {
    if (out == NULL || (len > 0u && data == NULL)) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    CC_SHA1_CTX ctx;
    (void)CC_SHA1_Init(&ctx);
    uint64_t off = 0u;
    while (off < len) {
        uint64_t rem = len - off;
        CC_LONG chunk = (rem > (uint64_t)UINT32_MAX) ? (CC_LONG)UINT32_MAX : (CC_LONG)rem;
        (void)CC_SHA1_Update(&ctx, data + off, chunk);
        off += (uint64_t)chunk;
    }
    (void)CC_SHA1_Final(out, &ctx);
    bc_secure_zero(&ctx, sizeof(ctx));
    return ASPF_BC_OK;
}

typedef struct {
    uint8_t tag;
    size_t raw_start;
    size_t val_start;
    size_t val_end;
} bc_der_tlv_t;

static int bc_der_read_tlv(const uint8_t *buf, size_t pos, size_t end, bc_der_tlv_t *out) {
    if (pos >= end || end - pos < 2u) {
        return 0;
    }
    uint8_t tag = buf[pos];
    uint8_t lb = buf[pos + 1u];
    size_t vs = pos + 2u;
    size_t vlen = 0u;
    if ((lb & 0x80u) == 0u) {
        vlen = (size_t)lb;
    } else {
        size_t nb = (size_t)(lb & 0x7Fu);
        if (nb == 0u || nb > 4u || end - vs < nb) {
            return 0;
        }
        /* Reject non-minimal DER length encodings. */
        if (buf[vs] == 0u) {
            return 0;
        }
        for (size_t i = 0u; i < nb; ++i) {
            vlen = (vlen << 8) | (size_t)buf[vs + i];
        }
        if (vlen < 128u) {
            return 0;
        }
        vs += nb;
    }
    if (vlen > end - vs) {
        return 0;
    }
    out->tag = tag;
    out->raw_start = pos;
    out->val_start = vs;
    out->val_end = vs + vlen;
    return 1;
}

static size_t bc_der_len_size(size_t n) {
    if (n < 128u) { return 1u; }
    if (n <= 0xFFu) { return 2u; }
    if (n <= 0xFFFFu) { return 3u; }
    if (n <= 0xFFFFFFu) { return 4u; }
    return 5u;
}

static size_t bc_der_write_tl(uint8_t *dst, uint8_t tag, size_t n) {
    dst[0] = tag;
    if (n < 128u) {
        dst[1] = (uint8_t)n;
        return 2u;
    }
    size_t nb = bc_der_len_size(n) - 1u;
    dst[1] = (uint8_t)(0x80u | nb);
    for (size_t i = 0u; i < nb; ++i) {
        dst[2u + i] = (uint8_t)((n >> ((nb - 1u - i) * 8u)) & 0xFFu);
    }
    return 2u + nb;
}

static int bc_parse_digits(const uint8_t *p, size_t n, int *out) {
    int v = 0;
    for (size_t i = 0u; i < n; ++i) {
        if (p[i] < (uint8_t)'0' || p[i] > (uint8_t)'9') {
            return 0;
        }
        v = v * 10 + (int)(p[i] - (uint8_t)'0');
    }
    *out = v;
    return 1;
}

static int bc_der_parse_time_cf(const uint8_t *buf, const bc_der_tlv_t *tlv, CFAbsoluteTime *out) {
    size_t n = tlv->val_end - tlv->val_start;
    const uint8_t *p = buf + tlv->val_start;
    int year = 0, mon = 0, day = 0, hour = 0, min = 0, sec = 0;
    size_t off = 0u;
    if (tlv->tag == 0x17u) { /* UTCTime: YYMMDDHHMMSSZ */
        if (n != 13u || p[12] != (uint8_t)'Z') { return 0; }
        int yy = 0;
        if (!bc_parse_digits(p, 2u, &yy)) { return 0; }
        year = (yy >= 50) ? (1900 + yy) : (2000 + yy);
        off = 2u;
    } else if (tlv->tag == 0x18u) { /* GeneralizedTime: YYYYMMDDHHMMSSZ */
        if (n != 15u || p[14] != (uint8_t)'Z') { return 0; }
        if (!bc_parse_digits(p, 4u, &year)) { return 0; }
        off = 4u;
    } else {
        return 0;
    }
    if (!bc_parse_digits(p + off, 2u, &mon) ||
        !bc_parse_digits(p + off + 2u, 2u, &day) ||
        !bc_parse_digits(p + off + 4u, 2u, &hour) ||
        !bc_parse_digits(p + off + 6u, 2u, &min) ||
        !bc_parse_digits(p + off + 8u, 2u, &sec)) {
        return 0;
    }
    if (mon < 1 || mon > 12 || day < 1 || day > 31 || hour > 23 || min > 59 || sec > 59) {
        return 0;
    }
    int64_t y = (int64_t)year - (mon <= 2 ? 1 : 0);
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    int64_t yoe = y - era * 400;
    int64_t doy = (153 * (mon + (mon > 2 ? -3 : 9)) + 2) / 5 + (int64_t)day - 1;
    int64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    int64_t days = era * 146097 + doe - 719468; /* days since 1970-01-01 */
    double unix_secs = (double)days * 86400.0 + (double)(hour * 3600 + min * 60 + sec);
    *out = (CFAbsoluteTime)(unix_secs - kCFAbsoluteTimeIntervalSince1970);
    return 1;
}

int32_t aspf_bc_ed25519_verify_x509(
    const uint8_t *pub32,
    uint32_t pub_len,
    const uint8_t *tbs,
    uint32_t tbs_len,
    const uint8_t *sig64,
    uint32_t sig_len
) {
    static const uint8_t k_ed25519_alg[] = { 0x30u, 0x05u, 0x06u, 0x03u, 0x2Bu, 0x65u, 0x70u };
    static const uint8_t k_ed25519_oid[] = { 0x2Bu, 0x65u, 0x70u };
    static const uint8_t k_oid_aki[]     = { 0x55u, 0x1Du, 0x23u };
    static const uint8_t k_v3_ver[]      = { 0xA0u, 0x03u, 0x02u, 0x01u, 0x02u };
    static const uint8_t k_ext_bc[]      = {
        0x30u, 0x0Fu, 0x06u, 0x03u, 0x55u, 0x1Du, 0x13u,
        0x01u, 0x01u, 0xFFu, 0x04u, 0x05u, 0x30u, 0x03u, 0x01u, 0x01u, 0xFFu
    };
    static const uint8_t k_ext_ku[]      = {
        0x30u, 0x0Eu, 0x06u, 0x03u, 0x55u, 0x1Du, 0x0Fu,
        0x01u, 0x01u, 0xFFu, 0x04u, 0x04u, 0x03u, 0x02u, 0x01u, 0x06u
    };

    if (pub32 == NULL || pub_len != 32u || tbs == NULL || tbs_len == 0u ||
        tbs_len > 1048576u || sig64 == NULL) {
        return ASPF_BC_ERR_INVALID_PARAM;
    }
    if (sig_len != 64u) {
        return ASPF_BC_ERR_INVALID_SIGNATURE;
    }

    bc_der_tlv_t outer;
    if (!bc_der_read_tlv(tbs, 0u, (size_t)tbs_len, &outer) ||
        outer.tag != 0x30u || outer.val_end != (size_t)tbs_len) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    size_t cur = outer.val_start;
    bc_der_tlv_t fld;
    if (!bc_der_read_tlv(tbs, cur, outer.val_end, &fld)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    if (fld.tag == 0xA0u) {
        cur = fld.val_end;
        if (!bc_der_read_tlv(tbs, cur, outer.val_end, &fld)) {
            return ASPF_BC_ERR_UNSUPPORTED;
        }
    }
    bc_der_tlv_t serial = fld;
    bc_der_tlv_t sig_alg, issuer, validity, subject, spki;
    if (serial.tag != 0x02u ||
        !bc_der_read_tlv(tbs, serial.val_end, outer.val_end, &sig_alg) || sig_alg.tag != 0x30u ||
        !bc_der_read_tlv(tbs, sig_alg.val_end, outer.val_end, &issuer) || issuer.tag != 0x30u ||
        !bc_der_read_tlv(tbs, issuer.val_end, outer.val_end, &validity) || validity.tag != 0x30u ||
        !bc_der_read_tlv(tbs, validity.val_end, outer.val_end, &subject) || subject.tag != 0x30u ||
        !bc_der_read_tlv(tbs, subject.val_end, outer.val_end, &spki) || spki.tag != 0x30u) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    bc_der_tlv_t sa_oid;
    if (!bc_der_read_tlv(tbs, sig_alg.val_start, sig_alg.val_end, &sa_oid) ||
        sa_oid.tag != 0x06u || sa_oid.val_end != sig_alg.val_end ||
        (sa_oid.val_end - sa_oid.val_start) != sizeof(k_ed25519_oid) ||
        memcmp(tbs + sa_oid.val_start, k_ed25519_oid, sizeof(k_ed25519_oid)) != 0) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }
    bc_der_tlv_t not_before, not_after;
    CFAbsoluteTime verify_at = 0.0;
    if (!bc_der_read_tlv(tbs, validity.val_start, validity.val_end, &not_before) ||
        !bc_der_read_tlv(tbs, not_before.val_end, validity.val_end, &not_after) ||
        not_after.val_end != validity.val_end ||
        !bc_der_parse_time_cf(tbs, &not_before, &verify_at)) {
        return ASPF_BC_ERR_UNSUPPORTED;
    }

    const uint8_t *aki_kid = NULL;
    size_t aki_kid_len = 0u;
    const uint8_t *aki_ser = NULL;
    size_t aki_ser_len = 0u;
    cur = spki.val_end;
    while (cur < outer.val_end) {
        bc_der_tlv_t opt;
        if (!bc_der_read_tlv(tbs, cur, outer.val_end, &opt)) {
            return ASPF_BC_ERR_UNSUPPORTED;
        }
        cur = opt.val_end;
        if (opt.tag == 0xA3u) {
            bc_der_tlv_t exts;
            if (!bc_der_read_tlv(tbs, opt.val_start, opt.val_end, &exts) ||
                exts.tag != 0x30u || exts.val_end != opt.val_end) {
                return ASPF_BC_ERR_UNSUPPORTED;
            }
            size_t ep = exts.val_start;
            while (ep < exts.val_end) {
                bc_der_tlv_t ext, eoid, eval;
                if (!bc_der_read_tlv(tbs, ep, exts.val_end, &ext) || ext.tag != 0x30u ||
                    !bc_der_read_tlv(tbs, ext.val_start, ext.val_end, &eoid) || eoid.tag != 0x06u) {
                    return ASPF_BC_ERR_UNSUPPORTED;
                }
                ep = ext.val_end;
                size_t vp = eoid.val_end;
                if (!bc_der_read_tlv(tbs, vp, ext.val_end, &eval)) {
                    return ASPF_BC_ERR_UNSUPPORTED;
                }
                if (eval.tag == 0x01u) {
                    if (!bc_der_read_tlv(tbs, eval.val_end, ext.val_end, &eval)) {
                        return ASPF_BC_ERR_UNSUPPORTED;
                    }
                }
                if (eval.tag == 0x04u &&
                    (eoid.val_end - eoid.val_start) == sizeof(k_oid_aki) &&
                    memcmp(tbs + eoid.val_start, k_oid_aki, sizeof(k_oid_aki)) == 0) {
                    bc_der_tlv_t aki_seq;
                    if (bc_der_read_tlv(tbs, eval.val_start, eval.val_end, &aki_seq) &&
                        aki_seq.tag == 0x30u) {
                        size_t ap = aki_seq.val_start;
                        while (ap < aki_seq.val_end) {
                            bc_der_tlv_t af;
                            if (!bc_der_read_tlv(tbs, ap, aki_seq.val_end, &af)) { break; }
                            ap = af.val_end;
                            size_t alen = af.val_end - af.val_start;
                            if (af.tag == 0x80u && alen > 0u && alen <= 256u) {
                                aki_kid = tbs + af.val_start;
                                aki_kid_len = alen;
                            } else if (af.tag == 0x82u && alen > 0u && alen <= 20u) {
                                aki_ser = tbs + af.val_start;
                                aki_ser_len = alen;
                            }
                        }
                    }
                }
            }
        }
    }

    /* Choose an anchor serial strictly distinct from `leaf.serial` unless AKI names
     * the exact issuer serial (still distinct in full DER bytes below). */
    uint8_t anc_ser_buf[21];
    size_t anc_ser_len = 8u;
    static const uint8_t k_def_ser[8] = { 0x7Au, 0x11u, 0x22u, 0x33u, 0x44u, 0x55u, 0x66u, 0x01u };
    size_t leaf_ser_len = serial.val_end - serial.val_start;
    if (aki_ser != NULL &&
        (aki_ser_len != leaf_ser_len || memcmp(aki_ser, tbs + serial.val_start, leaf_ser_len) != 0)) {
        if ((aki_ser[0] & 0x80u) != 0u) {
            anc_ser_buf[0] = 0x00u;
            memcpy(anc_ser_buf + 1u, aki_ser, aki_ser_len);
            anc_ser_len = aki_ser_len + 1u;
        } else {
            memcpy(anc_ser_buf, aki_ser, aki_ser_len);
            anc_ser_len = aki_ser_len;
        }
    } else {
        memcpy(anc_ser_buf, k_def_ser, 8u);
        if (leaf_ser_len == 8u && memcmp(tbs + serial.val_start, anc_ser_buf, 8u) == 0) {
            anc_ser_buf[7] ^= 0x01u;
        }
    }

    size_t issuer_raw_len = issuer.val_end - issuer.raw_start;
    size_t val_raw_len = validity.val_end - validity.raw_start;

    /* Optional SKI extension mirroring AKI.keyIdentifier. */
    size_t ski_oct_inner = 1u + bc_der_len_size(aki_kid_len) + aki_kid_len;
    size_t ski_ext_val = 1u + bc_der_len_size(ski_oct_inner) + ski_oct_inner;
    size_t ski_ext_inner = 5u + ski_ext_val; /* 06 03 55 1D 0E + extnValue */
    size_t ski_ext_total = (aki_kid != NULL) ? (1u + bc_der_len_size(ski_ext_inner) + ski_ext_inner) : 0u;

    size_t exts_seq_inner = sizeof(k_ext_bc) + sizeof(k_ext_ku) + ski_ext_total;
    size_t exts_seq_total = 1u + bc_der_len_size(exts_seq_inner) + exts_seq_inner;
    size_t exts_a3_total = 1u + bc_der_len_size(exts_seq_total) + exts_seq_total;

    size_t ser_tlv_total = 1u + bc_der_len_size(anc_ser_len) + anc_ser_len;
    size_t anc_tbs_inner = sizeof(k_v3_ver) + ser_tlv_total + sizeof(k_ed25519_alg) +
        issuer_raw_len + val_raw_len + issuer_raw_len + 44u + exts_a3_total;
    size_t anc_tbs_total = 1u + bc_der_len_size(anc_tbs_inner) + anc_tbs_inner;
    size_t anc_cert_inner = anc_tbs_total + sizeof(k_ed25519_alg) + 67u;
    size_t anc_cert_total = 1u + bc_der_len_size(anc_cert_inner) + anc_cert_inner;

    size_t leaf_cert_inner = (size_t)tbs_len + sizeof(k_ed25519_alg) + 67u;
    size_t leaf_cert_total = 1u + bc_der_len_size(leaf_cert_inner) + leaf_cert_inner;

    uint8_t *leaf_der = (uint8_t *)malloc(leaf_cert_total);
    uint8_t *anc_der = (uint8_t *)malloc(anc_cert_total);
    if (leaf_der == NULL || anc_der == NULL) {
        free(leaf_der);
        free(anc_der);
        return ASPF_BC_ERR_NO_MEMORY;
    }

    size_t lp = 0u;
    lp += bc_der_write_tl(leaf_der + lp, 0x30u, leaf_cert_inner);
    memcpy(leaf_der + lp, tbs, (size_t)tbs_len); lp += (size_t)tbs_len;
    memcpy(leaf_der + lp, k_ed25519_alg, sizeof(k_ed25519_alg)); lp += sizeof(k_ed25519_alg);
    leaf_der[lp++] = 0x03u; leaf_der[lp++] = 0x41u; leaf_der[lp++] = 0x00u;
    memcpy(leaf_der + lp, sig64, 64u); lp += 64u;

    size_t ap = 0u;
    ap += bc_der_write_tl(anc_der + ap, 0x30u, anc_cert_inner);
    ap += bc_der_write_tl(anc_der + ap, 0x30u, anc_tbs_inner);
    memcpy(anc_der + ap, k_v3_ver, sizeof(k_v3_ver)); ap += sizeof(k_v3_ver);
    ap += bc_der_write_tl(anc_der + ap, 0x02u, anc_ser_len);
    memcpy(anc_der + ap, anc_ser_buf, anc_ser_len); ap += anc_ser_len;
    memcpy(anc_der + ap, k_ed25519_alg, sizeof(k_ed25519_alg)); ap += sizeof(k_ed25519_alg);
    memcpy(anc_der + ap, tbs + issuer.raw_start, issuer_raw_len); ap += issuer_raw_len;
    memcpy(anc_der + ap, tbs + validity.raw_start, val_raw_len); ap += val_raw_len;
    memcpy(anc_der + ap, tbs + issuer.raw_start, issuer_raw_len); ap += issuer_raw_len;
    /* SPKI: SEQUENCE { SEQUENCE { OID 1.3.101.112 }, BIT STRING (0, pub32) } (44 bytes). */
    anc_der[ap++] = 0x30u; anc_der[ap++] = 0x2Au;
    memcpy(anc_der + ap, k_ed25519_alg, sizeof(k_ed25519_alg)); ap += sizeof(k_ed25519_alg);
    anc_der[ap++] = 0x03u; anc_der[ap++] = 0x21u; anc_der[ap++] = 0x00u;
    memcpy(anc_der + ap, pub32, 32u); ap += 32u;
    ap += bc_der_write_tl(anc_der + ap, 0xA3u, exts_seq_total);
    ap += bc_der_write_tl(anc_der + ap, 0x30u, exts_seq_inner);
    memcpy(anc_der + ap, k_ext_bc, sizeof(k_ext_bc)); ap += sizeof(k_ext_bc);
    memcpy(anc_der + ap, k_ext_ku, sizeof(k_ext_ku)); ap += sizeof(k_ext_ku);
    if (aki_kid != NULL) {
        ap += bc_der_write_tl(anc_der + ap, 0x30u, ski_ext_inner);
        anc_der[ap++] = 0x06u; anc_der[ap++] = 0x03u;
        anc_der[ap++] = 0x55u; anc_der[ap++] = 0x1Du; anc_der[ap++] = 0x0Eu;
        ap += bc_der_write_tl(anc_der + ap, 0x04u, ski_oct_inner);
        ap += bc_der_write_tl(anc_der + ap, 0x04u, aki_kid_len);
        memcpy(anc_der + ap, aki_kid, aki_kid_len); ap += aki_kid_len;
    }
    memcpy(anc_der + ap, k_ed25519_alg, sizeof(k_ed25519_alg)); ap += sizeof(k_ed25519_alg);
    anc_der[ap++] = 0x03u; anc_der[ap++] = 0x41u; anc_der[ap++] = 0x00u;
    memset(anc_der + ap, 0, 64u); ap += 64u;
    if (ap == lp && memcmp(anc_der, leaf_der, lp) == 0) {
        anc_der[ap - 1u] ^= 0x01u;
    }

    int32_t rc = ASPF_BC_ERR_INVALID_SIGNATURE;
    CFDataRef leaf_cf = CFDataCreateWithBytesNoCopy(
        kCFAllocatorDefault, leaf_der, (CFIndex)lp, kCFAllocatorNull
    );
    CFDataRef anc_cf = CFDataCreateWithBytesNoCopy(
        kCFAllocatorDefault, anc_der, (CFIndex)ap, kCFAllocatorNull
    );
    SecCertificateRef leaf_cert = (leaf_cf != NULL) ? SecCertificateCreateWithData(NULL, leaf_cf) : NULL;
    SecCertificateRef anc_cert = (anc_cf != NULL) ? SecCertificateCreateWithData(NULL, anc_cf) : NULL;
    SecPolicyRef pol = NULL;
    CFArrayRef certs = NULL;
    CFArrayRef anchors = NULL;
    SecTrustRef trust = NULL;
    CFDateRef vdate = NULL;

    if (leaf_cert != NULL && anc_cert != NULL) {
        pol = SecPolicyCreateBasicX509();
        const void *cert_items[1] = { leaf_cert };
        const void *anc_items[1] = { anc_cert };
        certs = CFArrayCreate(kCFAllocatorDefault, cert_items, 1, &kCFTypeArrayCallBacks);
        anchors = CFArrayCreate(kCFAllocatorDefault, anc_items, 1, &kCFTypeArrayCallBacks);
        vdate = CFDateCreate(kCFAllocatorDefault, verify_at);
        if (pol != NULL && certs != NULL && anchors != NULL && vdate != NULL &&
            SecTrustCreateWithCertificates(certs, pol, &trust) == errSecSuccess &&
            trust != NULL &&
            SecTrustSetAnchorCertificates(trust, anchors) == errSecSuccess &&
            SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess &&
            SecTrustSetVerifyDate(trust, vdate) == errSecSuccess) {
            CFErrorRef err = NULL;
            Boolean ok = SecTrustEvaluateWithError(trust, &err);
            if (err != NULL) { CFRelease(err); }
            rc = ok ? ASPF_BC_OK : ASPF_BC_ERR_INVALID_SIGNATURE;
        }
    }

    if (vdate != NULL) { CFRelease(vdate); }
    if (trust != NULL) { CFRelease(trust); }
    if (anchors != NULL) { CFRelease(anchors); }
    if (certs != NULL) { CFRelease(certs); }
    if (pol != NULL) { CFRelease(pol); }
    if (anc_cert != NULL) { CFRelease(anc_cert); }
    if (leaf_cert != NULL) { CFRelease(leaf_cert); }
    if (anc_cf != NULL) { CFRelease(anc_cf); }
    if (leaf_cf != NULL) { CFRelease(leaf_cf); }
    free(anc_der);
    free(leaf_der);
    return rc;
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

int32_t aspf_bc_rc4_create(const uint8_t *key, uint32_t key_len, uint64_t *out_handle) {
    (void)key; (void)key_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rc4_update(uint64_t handle, const uint8_t *in, uint32_t len, uint8_t *out) {
    (void)handle; (void)in; (void)len; (void)out;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rc4_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_priv_create(
    uint32_t key_bits, const uint8_t *der, uint32_t der_len, uint64_t *out_handle
) {
    (void)key_bits; (void)der; (void)der_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_generate(uint32_t key_bits, uint64_t *out_handle) {
    (void)key_bits;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_duplicate(uint64_t src, uint64_t *out_dst) {
    (void)src;
    if (out_dst != NULL) { *out_dst = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_export(
    uint64_t handle, int32_t want_private, uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)want_private; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_sign(
    uint64_t handle, int32_t pad_mode, int32_t hash_alg, uint32_t salt_len,
    const uint8_t *digest, uint32_t digest_len, uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)pad_mode; (void)hash_alg; (void)salt_len;
    (void)digest; (void)digest_len; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_rsa_crypt(
    uint64_t handle, int32_t is_encrypt, int32_t pad_mode, int32_t hash_alg,
    const uint8_t *in, uint32_t in_len, uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)is_encrypt; (void)pad_mode; (void)hash_alg;
    (void)in; (void)in_len; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ec_generate(uint32_t curve_bits, uint64_t *out_handle) {
    (void)curve_bits;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ec_create(
    uint32_t curve_bits, int32_t is_private, const uint8_t *raw, uint32_t raw_len, uint64_t *out_handle
) {
    (void)curve_bits; (void)is_private; (void)raw; (void)raw_len;
    if (out_handle != NULL) { *out_handle = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ec_sign(
    uint64_t handle, int32_t raw_p1363, const uint8_t *digest, uint32_t digest_len,
    uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)handle; (void)raw_p1363; (void)digest; (void)digest_len; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ec_verify(
    uint64_t handle, int32_t raw_p1363, const uint8_t *digest, uint32_t digest_len,
    const uint8_t *sig, uint32_t sig_len
) {
    (void)handle; (void)raw_p1363; (void)digest; (void)digest_len; (void)sig; (void)sig_len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ecdh_agree(
    uint64_t priv_handle, uint64_t pub_handle, uint8_t *out, uint32_t out_cap, uint32_t *out_len
) {
    (void)priv_handle; (void)pub_handle; (void)out; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_digest_sha256(const uint8_t *data, uint64_t len, uint8_t *out) {
    (void)data; (void)len; (void)out;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_digest_sha1(const uint8_t *data, uint64_t len, uint8_t *out) {
    (void)data; (void)len; (void)out;
    return ASPF_BC_ERR_UNSUPPORTED;
}

int32_t aspf_bc_ed25519_verify_x509(
    const uint8_t *pub32, uint32_t pub_len,
    const uint8_t *tbs, uint32_t tbs_len,
    const uint8_t *sig64, uint32_t sig_len
) {
    (void)pub32; (void)pub_len; (void)tbs; (void)tbs_len; (void)sig64; (void)sig_len;
    return ASPF_BC_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
