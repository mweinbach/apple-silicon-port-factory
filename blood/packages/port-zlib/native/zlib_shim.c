#define ZLIB_CONST
#include "zlib_shim.h"

#include <limits.h>
#include <pthread.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

enum {
    ASPF_Z_MAGIC_INFLATE = 0x5A494E46u,
    ASPF_Z_MAGIC_DEFLATE = 0x5A444546u
};

#define ASPF_Z_FREE_END UINT32_MAX

typedef struct {
    uint32_t magic;
    pthread_mutex_t mu;
    uint32_t refs;
    uint8_t ended;
    z_stream strm;
    gz_header gz;
    Bytef *gz_name;
    Bytef *gz_comment;
} aspf_z_stream_t;

typedef struct {
    aspf_z_stream_t *ptr;
    uint32_t gen;
    uint32_t next_free;
} aspf_z_slot_t;

static const uint8_t aspf_z_empty_byte = 0;

/*
 * Generational handle table mapping non-zero `(gen << 32) | idx` (`gen != 0`,
 * `idx < UINT32_MAX`) to heap-allocated `aspf_z_stream_t *`. Forged, stale,
 * misaligned, or already-freed handles are rejected without ever dereferencing
 * raw user integers or relying on dead-store-eliminated magic wipes.
 *
 * Lock ordering: `g_z_table_mu` (protects table metadata and `s->refs`) and
 * `s->mu` (serializes operations on one stream) are never held simultaneously.
 */
static pthread_mutex_t g_z_table_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_z_slot_t *g_z_slots = NULL;
static size_t g_z_cap = 0;
static uint32_t g_z_free_head = ASPF_Z_FREE_END;

static uint64_t aspf_z_table_insert(aspf_z_stream_t *s) {
    pthread_mutex_lock(&g_z_table_mu);
    if (g_z_free_head == ASPF_Z_FREE_END) {
        if (g_z_cap >= (size_t)UINT32_MAX) {
            pthread_mutex_unlock(&g_z_table_mu);
            return 0u;
        }
        size_t new_cap = (g_z_cap == 0u)
            ? 16u
            : ((g_z_cap > (size_t)UINT32_MAX / 2u) ? (size_t)UINT32_MAX : g_z_cap * 2u);
        if (new_cap > SIZE_MAX / sizeof(aspf_z_slot_t)) {
            pthread_mutex_unlock(&g_z_table_mu);
            return 0u;
        }
        aspf_z_slot_t *grown = (aspf_z_slot_t *)realloc(g_z_slots, new_cap * sizeof(aspf_z_slot_t));
        if (grown == NULL) {
            pthread_mutex_unlock(&g_z_table_mu);
            return 0u;
        }
        for (size_t i = g_z_cap; i < new_cap; ++i) {
            grown[i].ptr = NULL;
            grown[i].gen = 1u;
            grown[i].next_free = (i + 1u < new_cap) ? (uint32_t)(i + 1u) : ASPF_Z_FREE_END;
        }
        g_z_slots = grown;
        g_z_free_head = (uint32_t)g_z_cap;
        g_z_cap = new_cap;
    }
    uint32_t idx = g_z_free_head;
    g_z_free_head = g_z_slots[idx].next_free;
    g_z_slots[idx].next_free = ASPF_Z_FREE_END;
    g_z_slots[idx].ptr = s;
    uint32_t gen = g_z_slots[idx].gen;
    if (gen == 0u) {
        gen = 1u;
        g_z_slots[idx].gen = gen;
    }
    pthread_mutex_unlock(&g_z_table_mu);
    return ((uint64_t)gen << 32) | (uint64_t)idx;
}

static void aspf_z_unref(aspf_z_stream_t *s) {
    pthread_mutex_lock(&g_z_table_mu);
    uint32_t rem = --s->refs;
    pthread_mutex_unlock(&g_z_table_mu);
    if (rem == 0u) {
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
    }
}

static aspf_z_stream_t *aspf_z_acquire(uint64_t handle, uint32_t expected_magic) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_z_table_mu);
    aspf_z_stream_t *s = NULL;
    if ((size_t)idx < g_z_cap
        && g_z_slots[idx].gen == gen
        && g_z_slots[idx].ptr != NULL) {
        aspf_z_stream_t *cand = g_z_slots[idx].ptr;
        if ((expected_magic == 0u || cand->magic == expected_magic) && cand->refs < UINT32_MAX) {
            cand->refs += 1u;
            s = cand;
        }
    }
    pthread_mutex_unlock(&g_z_table_mu);
    if (s == NULL) {
        return NULL;
    }
    pthread_mutex_lock(&s->mu);
    if (s->ended != 0u) {
        pthread_mutex_unlock(&s->mu);
        aspf_z_unref(s);
        return NULL;
    }
    return s;
}

static aspf_z_stream_t *aspf_z_detach(uint64_t handle, uint32_t expected_magic) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_z_table_mu);
    aspf_z_stream_t *s = NULL;
    if ((size_t)idx < g_z_cap
        && g_z_slots[idx].gen == gen
        && g_z_slots[idx].ptr != NULL
        && (expected_magic == 0u || g_z_slots[idx].ptr->magic == expected_magic)) {
        s = g_z_slots[idx].ptr;
        g_z_slots[idx].ptr = NULL;
        uint32_t next_gen = g_z_slots[idx].gen + 1u;
        if (next_gen == 0u) {
            next_gen = 1u;
        }
        g_z_slots[idx].gen = next_gen;
        g_z_slots[idx].next_free = g_z_free_head;
        g_z_free_head = idx;
    }
    pthread_mutex_unlock(&g_z_table_mu);
    if (s == NULL) {
        return NULL;
    }
    pthread_mutex_lock(&s->mu);
    return s;
}

static void aspf_z_release(aspf_z_stream_t *s) {
    pthread_mutex_unlock(&s->mu);
    aspf_z_unref(s);
}

static int aspf_z_dup_cstr(const char *src, Bytef **out_copy) {
    *out_copy = NULL;
    if (src == NULL) {
        return 1;
    }
    size_t n = strlen(src) + 1u;
    Bytef *copy = (Bytef *)malloc(n);
    if (copy == NULL) {
        return 0;
    }
    memcpy(copy, src, n);
    *out_copy = copy;
    return 1;
}

static void aspf_z_clear_gz_owned(aspf_z_stream_t *s) {
    free(s->gz_name);
    free(s->gz_comment);
    s->gz_name = NULL;
    s->gz_comment = NULL;
    memset(&s->gz, 0, sizeof(s->gz));
}

uint64_t aspf_z_compress_bound(uint64_t src_len) {
    if (src_len > (uint64_t)ULONG_MAX) {
        return 0;
    }
    uLong bound = compressBound((uLong)src_len);
    if (bound < (uLong)src_len) {
        return 0;
    }
    return (uint64_t)bound;
}

int32_t aspf_z_compress2(
    uint8_t *dst, uint64_t *out_len,
    const uint8_t *src, uint64_t src_len,
    int32_t level
) {
    if (out_len == NULL) {
        return Z_STREAM_ERROR;
    }
    if (*out_len > (uint64_t)ULONG_MAX || src_len > (uint64_t)ULONG_MAX) {
        return Z_BUF_ERROR;
    }
    if ((*out_len > 0 && dst == NULL) || (src_len > 0 && src == NULL)) {
        return Z_STREAM_ERROR;
    }
    uint8_t dummy_out = 0;
    Bytef *dst_ptr = (*out_len == 0) ? (Bytef *)&dummy_out : (Bytef *)dst;
    const Bytef *src_ptr = (src_len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)src;
    uLongf dest_len = (uLongf)(*out_len);
    int rc = compress2(dst_ptr, &dest_len, src_ptr, (uLong)src_len, (int)level);
    *out_len = (uint64_t)dest_len;
    return (int32_t)rc;
}

int32_t aspf_z_uncompress(
    uint8_t *dst, uint64_t *out_len,
    const uint8_t *src, uint64_t src_len
) {
    if (out_len == NULL) {
        return Z_STREAM_ERROR;
    }
    if (*out_len > (uint64_t)ULONG_MAX || src_len > (uint64_t)ULONG_MAX) {
        return Z_BUF_ERROR;
    }
    if ((*out_len > 0 && dst == NULL) || (src_len > 0 && src == NULL)) {
        return Z_STREAM_ERROR;
    }
    uint8_t dummy_out = 0;
    Bytef *dst_ptr = (*out_len == 0) ? (Bytef *)&dummy_out : (Bytef *)dst;
    const Bytef *src_ptr = (src_len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)src;
    uLongf dest_len = (uLongf)(*out_len);
    int rc = uncompress(dst_ptr, &dest_len, src_ptr, (uLong)src_len);
    *out_len = (uint64_t)dest_len;
    return (int32_t)rc;
}

uint32_t aspf_z_crc32(uint32_t crc, const uint8_t *buf, uint32_t len) {
    if (len == 0) {
        return crc;
    }
    if (buf == NULL) {
        return (uint32_t)crc32(0L, Z_NULL, 0);
    }
    return (uint32_t)crc32((uLong)crc, (const Bytef *)buf, (uInt)len);
}

uint32_t aspf_z_adler32(uint32_t adler, const uint8_t *buf, uint32_t len) {
    if (len == 0) {
        return adler;
    }
    if (buf == NULL) {
        return (uint32_t)adler32(0L, Z_NULL, 0);
    }
    return (uint32_t)adler32((uLong)adler, (const Bytef *)buf, (uInt)len);
}

const char *aspf_z_version(void) {
    return zlibVersion();
}

uint64_t aspf_z_inflate_new(int32_t window_bits, int32_t *out_rc) {
    if (out_rc != NULL) {
        *out_rc = Z_OK;
    }
    aspf_z_stream_t *s = (aspf_z_stream_t *)calloc(1, sizeof(aspf_z_stream_t));
    if (s == NULL) {
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    if (pthread_mutex_init(&s->mu, NULL) != 0) {
        free(s);
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    int rc = inflateInit2(&s->strm, (int)window_bits);
    if (rc != Z_OK) {
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
        if (out_rc != NULL) {
            *out_rc = (int32_t)rc;
        }
        return 0;
    }
    s->magic = ASPF_Z_MAGIC_INFLATE;
    s->refs = 1u;
    uint64_t handle = aspf_z_table_insert(s);
    if (handle == 0u) {
        (void)inflateEnd(&s->strm);
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    return handle;
}

int32_t aspf_z_inflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int32_t rc = Z_STREAM_ERROR;
    if (len == 0 || dict != NULL) {
        const Bytef *ptr = (len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)dict;
        rc = (int32_t)inflateSetDictionary(&s->strm, ptr, (uInt)len);
    }
    aspf_z_release(s);
    return rc;
}

int32_t aspf_z_inflate_reset(uint64_t strm, int32_t window_bits) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int32_t rc = (int32_t)inflateReset2(&s->strm, (int)window_bits);
    aspf_z_release(s);
    return rc;
}

int32_t aspf_z_inflate_reset_keep(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int32_t rc = (int32_t)inflateReset(&s->strm);
    aspf_z_release(s);
    return rc;
}

int32_t aspf_z_inflate_step(
    uint64_t strm,
    const uint8_t *in_buf, uint32_t in_len, uint32_t *in_consumed,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written,
    int32_t flush, uint32_t *out_adler
) {
    if (in_consumed != NULL) {
        *in_consumed = 0;
    }
    if (out_written != NULL) {
        *out_written = 0;
    }
    if (out_adler != NULL) {
        *out_adler = 0;
    }
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if ((in_len > 0 && in_buf == NULL) || (out_len > 0 && out_buf == NULL)) {
        aspf_z_release(s);
        return Z_STREAM_ERROR;
    }
    uint8_t dummy_out = 0;
    s->strm.next_in = (in_len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)in_buf;
    s->strm.avail_in = (uInt)in_len;
    s->strm.next_out = (out_len == 0) ? (Bytef *)&dummy_out : (Bytef *)out_buf;
    s->strm.avail_out = (uInt)out_len;

    int rc = inflate(&s->strm, (int)flush);

    if (in_consumed != NULL) {
        *in_consumed = in_len - (uint32_t)s->strm.avail_in;
    }
    if (out_written != NULL) {
        *out_written = out_len - (uint32_t)s->strm.avail_out;
    }
    if (out_adler != NULL) {
        *out_adler = (uint32_t)s->strm.adler;
    }
    s->strm.next_in = Z_NULL;
    s->strm.avail_in = 0;
    s->strm.next_out = Z_NULL;
    s->strm.avail_out = 0;
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_inflate_free(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_detach(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = inflateEnd(&s->strm);
    s->ended = 1u;
    aspf_z_release(s);
    return (int32_t)rc;
}

uint64_t aspf_z_deflate_new(
    int32_t level, int32_t window_bits, int32_t mem_level, int32_t strategy,
    int32_t *out_rc
) {
    if (out_rc != NULL) {
        *out_rc = Z_OK;
    }
    aspf_z_stream_t *s = (aspf_z_stream_t *)calloc(1, sizeof(aspf_z_stream_t));
    if (s == NULL) {
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    if (pthread_mutex_init(&s->mu, NULL) != 0) {
        free(s);
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    int rc = deflateInit2(
        &s->strm, (int)level, Z_DEFLATED,
        (int)window_bits, (int)mem_level, (int)strategy
    );
    if (rc != Z_OK) {
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
        if (out_rc != NULL) {
            *out_rc = (int32_t)rc;
        }
        return 0;
    }
    s->magic = ASPF_Z_MAGIC_DEFLATE;
    s->refs = 1u;
    uint64_t handle = aspf_z_table_insert(s);
    if (handle == 0u) {
        (void)deflateEnd(&s->strm);
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
        if (out_rc != NULL) {
            *out_rc = Z_MEM_ERROR;
        }
        return 0;
    }
    return handle;
}

int32_t aspf_z_deflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int32_t rc = Z_STREAM_ERROR;
    if (len == 0 || dict != NULL) {
        const Bytef *ptr = (len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)dict;
        rc = (int32_t)deflateSetDictionary(&s->strm, ptr, (uInt)len);
    }
    aspf_z_release(s);
    return rc;
}

int32_t aspf_z_deflate_set_gzip_header(
    uint64_t strm, int32_t text, uint32_t mtime, int32_t os,
    const char *name_z, const char *comment_z
) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    Bytef *new_name = NULL;
    Bytef *new_comment = NULL;
    if (!aspf_z_dup_cstr(name_z, &new_name) || !aspf_z_dup_cstr(comment_z, &new_comment)) {
        free(new_name);
        free(new_comment);
        aspf_z_release(s);
        return Z_MEM_ERROR;
    }

    gz_header prev_gz = s->gz;
    memset(&s->gz, 0, sizeof(s->gz));
    s->gz.text = text != 0 ? 1 : 0;
    s->gz.time = (uLong)mtime;
    s->gz.os = (int)os;
    s->gz.name = new_name;
    s->gz.comment = new_comment;

    int rc = deflateSetHeader(&s->strm, &s->gz);
    if (rc != Z_OK) {
        s->gz = prev_gz;
        free(new_name);
        free(new_comment);
        aspf_z_release(s);
        return (int32_t)rc;
    }
    free(s->gz_name);
    free(s->gz_comment);
    s->gz_name = new_name;
    s->gz_comment = new_comment;
    aspf_z_release(s);
    return Z_OK;
}

int32_t aspf_z_deflate_clear_gzip_header(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = deflateSetHeader(&s->strm, Z_NULL);
    if (rc == Z_OK) {
        aspf_z_clear_gz_owned(s);
    }
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_deflate_params(
    uint64_t strm, int32_t level, int32_t strategy,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written
) {
    if (out_written != NULL) {
        *out_written = 0;
    }
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if (out_len > 0 && out_buf == NULL) {
        aspf_z_release(s);
        return Z_STREAM_ERROR;
    }
    uint8_t dummy_out = 0;
    s->strm.next_in = (const Bytef *)&aspf_z_empty_byte;
    s->strm.avail_in = 0;
    s->strm.next_out = (out_len == 0) ? (Bytef *)&dummy_out : (Bytef *)out_buf;
    s->strm.avail_out = (uInt)out_len;

    int rc = deflateParams(&s->strm, (int)level, (int)strategy);

    if (out_written != NULL) {
        *out_written = out_len - (uint32_t)s->strm.avail_out;
    }
    s->strm.next_in = Z_NULL;
    s->strm.avail_in = 0;
    s->strm.next_out = Z_NULL;
    s->strm.avail_out = 0;
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_deflate_reset(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = deflateReset(&s->strm);
    if (rc == Z_OK) {
        aspf_z_clear_gz_owned(s);
    }
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_deflate_step(
    uint64_t strm,
    const uint8_t *in_buf, uint32_t in_len, uint32_t *in_consumed,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written,
    int32_t flush, uint32_t *out_adler
) {
    if (in_consumed != NULL) {
        *in_consumed = 0;
    }
    if (out_written != NULL) {
        *out_written = 0;
    }
    if (out_adler != NULL) {
        *out_adler = 0;
    }
    aspf_z_stream_t *s = aspf_z_acquire(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if ((in_len > 0 && in_buf == NULL) || (out_len > 0 && out_buf == NULL)) {
        aspf_z_release(s);
        return Z_STREAM_ERROR;
    }
    uint8_t dummy_out = 0;
    s->strm.next_in = (in_len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)in_buf;
    s->strm.avail_in = (uInt)in_len;
    s->strm.next_out = (out_len == 0) ? (Bytef *)&dummy_out : (Bytef *)out_buf;
    s->strm.avail_out = (uInt)out_len;

    int rc = deflate(&s->strm, (int)flush);

    if (in_consumed != NULL) {
        *in_consumed = in_len - (uint32_t)s->strm.avail_in;
    }
    if (out_written != NULL) {
        *out_written = out_len - (uint32_t)s->strm.avail_out;
    }
    if (out_adler != NULL) {
        *out_adler = (uint32_t)s->strm.adler;
    }
    s->strm.next_in = Z_NULL;
    s->strm.avail_in = 0;
    s->strm.next_out = Z_NULL;
    s->strm.avail_out = 0;
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_deflate_free(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_detach(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    // deflateEnd releases all internal state even when returning Z_DATA_ERROR
    // (for example, when freeing a stream before Z_STREAM_END).
    int rc = deflateEnd(&s->strm);
    aspf_z_clear_gz_owned(s);
    s->ended = 1u;
    aspf_z_release(s);
    return (int32_t)rc;
}

int32_t aspf_z_stream_stats(
    uint64_t strm,
    uint64_t *out_total_in,
    uint64_t *out_total_out,
    uint32_t *out_adler
) {
    if (out_total_in != NULL) {
        *out_total_in = 0;
    }
    if (out_total_out != NULL) {
        *out_total_out = 0;
    }
    if (out_adler != NULL) {
        *out_adler = 0;
    }
    aspf_z_stream_t *s = aspf_z_acquire(strm, 0u);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if (out_total_in != NULL) {
        *out_total_in = (uint64_t)s->strm.total_in;
    }
    if (out_total_out != NULL) {
        *out_total_out = (uint64_t)s->strm.total_out;
    }
    if (out_adler != NULL) {
        *out_adler = (uint32_t)s->strm.adler;
    }
    aspf_z_release(s);
    return Z_OK;
}
