#define ZLIB_CONST
#include "zlib_shim.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

enum {
    ASPF_Z_MAGIC_INFLATE = 0x5A494E46u,
    ASPF_Z_MAGIC_DEFLATE = 0x5A444546u
};

typedef struct {
    uint32_t magic;
    z_stream strm;
    gz_header gz;
    Bytef *gz_name;
    Bytef *gz_comment;
} aspf_z_stream_t;

static const uint8_t aspf_z_empty_byte = 0;

static aspf_z_stream_t *aspf_z_check(uint64_t handle, uint32_t expected_magic) {
    if (handle == 0) {
        return NULL;
    }
    aspf_z_stream_t *s = (aspf_z_stream_t *)(uintptr_t)handle;
    if (s->magic != expected_magic) {
        return NULL;
    }
    return s;
}

static aspf_z_stream_t *aspf_z_check_any(uint64_t handle) {
    if (handle == 0) {
        return NULL;
    }
    aspf_z_stream_t *s = (aspf_z_stream_t *)(uintptr_t)handle;
    if (s->magic != ASPF_Z_MAGIC_INFLATE && s->magic != ASPF_Z_MAGIC_DEFLATE) {
        return NULL;
    }
    return s;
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
    return (uint64_t)compressBound((uLong)src_len);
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
    if (buf == NULL) {
        return (uint32_t)crc32(0L, Z_NULL, 0);
    }
    if (len == 0) {
        return crc;
    }
    return (uint32_t)crc32((uLong)crc, (const Bytef *)buf, (uInt)len);
}

uint32_t aspf_z_adler32(uint32_t adler, const uint8_t *buf, uint32_t len) {
    if (buf == NULL) {
        return (uint32_t)adler32(0L, Z_NULL, 0);
    }
    if (len == 0) {
        return adler;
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
    int rc = inflateInit2(&s->strm, (int)window_bits);
    if (out_rc != NULL) {
        *out_rc = (int32_t)rc;
    }
    if (rc != Z_OK) {
        free(s);
        return 0;
    }
    s->magic = ASPF_Z_MAGIC_INFLATE;
    return (uint64_t)(uintptr_t)s;
}

int32_t aspf_z_inflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if (len > 0 && dict == NULL) {
        return Z_STREAM_ERROR;
    }
    const Bytef *ptr = (len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)dict;
    return (int32_t)inflateSetDictionary(&s->strm, ptr, (uInt)len);
}

int32_t aspf_z_inflate_reset(uint64_t strm, int32_t window_bits) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    return (int32_t)inflateReset2(&s->strm, (int)window_bits);
}

int32_t aspf_z_inflate_reset_keep(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    return (int32_t)inflateReset(&s->strm);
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
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if ((in_len > 0 && in_buf == NULL) || (out_len > 0 && out_buf == NULL)) {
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
    return (int32_t)rc;
}

int32_t aspf_z_inflate_free(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_INFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = inflateEnd(&s->strm);
    s->magic = 0;
    free(s);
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
    int rc = deflateInit2(
        &s->strm, (int)level, Z_DEFLATED,
        (int)window_bits, (int)mem_level, (int)strategy
    );
    if (out_rc != NULL) {
        *out_rc = (int32_t)rc;
    }
    if (rc != Z_OK) {
        free(s);
        return 0;
    }
    s->magic = ASPF_Z_MAGIC_DEFLATE;
    return (uint64_t)(uintptr_t)s;
}

int32_t aspf_z_deflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if (len > 0 && dict == NULL) {
        return Z_STREAM_ERROR;
    }
    const Bytef *ptr = (len == 0) ? (const Bytef *)&aspf_z_empty_byte : (const Bytef *)dict;
    return (int32_t)deflateSetDictionary(&s->strm, ptr, (uInt)len);
}

int32_t aspf_z_deflate_set_gzip_header(
    uint64_t strm, int32_t text, uint32_t mtime, int32_t os,
    const char *name_z, const char *comment_z
) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    Bytef *new_name = NULL;
    Bytef *new_comment = NULL;
    if (!aspf_z_dup_cstr(name_z, &new_name) || !aspf_z_dup_cstr(comment_z, &new_comment)) {
        free(new_name);
        free(new_comment);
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
        return (int32_t)rc;
    }
    free(s->gz_name);
    free(s->gz_comment);
    s->gz_name = new_name;
    s->gz_comment = new_comment;
    return Z_OK;
}

int32_t aspf_z_deflate_clear_gzip_header(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = deflateSetHeader(&s->strm, Z_NULL);
    if (rc == Z_OK) {
        aspf_z_clear_gz_owned(s);
    }
    return (int32_t)rc;
}

int32_t aspf_z_deflate_params(
    uint64_t strm, int32_t level, int32_t strategy,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written
) {
    if (out_written != NULL) {
        *out_written = 0;
    }
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if (out_len > 0 && out_buf == NULL) {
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
    return (int32_t)rc;
}

int32_t aspf_z_deflate_reset(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    int rc = deflateReset(&s->strm);
    if (rc == Z_OK) {
        aspf_z_clear_gz_owned(s);
    }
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
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    if ((in_len > 0 && in_buf == NULL) || (out_len > 0 && out_buf == NULL)) {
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
    return (int32_t)rc;
}

int32_t aspf_z_deflate_free(uint64_t strm) {
    aspf_z_stream_t *s = aspf_z_check(strm, ASPF_Z_MAGIC_DEFLATE);
    if (s == NULL) {
        return Z_STREAM_ERROR;
    }
    // deflateEnd releases all internal state even when returning Z_DATA_ERROR
    // (for example, when freeing a stream before Z_STREAM_END).
    int rc = deflateEnd(&s->strm);
    aspf_z_clear_gz_owned(s);
    s->magic = 0;
    free(s);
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
    aspf_z_stream_t *s = aspf_z_check_any(strm);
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
    return Z_OK;
}
