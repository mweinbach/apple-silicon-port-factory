#ifndef ASPF_ZLIB_SHIM_H
#define ASPF_ZLIB_SHIM_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// One-shot helpers (prefer std.compress.deflate and std.hash.crc32 in
// pure-Blood packages so they stay staticlib-friendly without -lz).
// Returns Z_OK (0) or a negative zlib error code; *out_len is updated.
uint64_t aspf_z_compress_bound(uint64_t src_len);
int32_t  aspf_z_compress2(uint8_t *dst, uint64_t *out_len, const uint8_t *src, uint64_t src_len, int32_t level);
int32_t  aspf_z_uncompress(uint8_t *dst, uint64_t *out_len, const uint8_t *src, uint64_t src_len);
uint32_t aspf_z_crc32(uint32_t crc, const uint8_t *buf, uint32_t len);
uint32_t aspf_z_adler32(uint32_t adler, const uint8_t *buf, uint32_t len);
const char *aspf_z_version(void);

// Opaque streaming handle (hides host z_stream ABI, incl. 64-bit uLong on LP64
// vs 32-bit uLong on Win64). Handle is 0 on allocation/init failure.
uint64_t aspf_z_inflate_new(int32_t window_bits, int32_t *out_rc);
int32_t  aspf_z_inflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len);
int32_t  aspf_z_inflate_reset(uint64_t strm, int32_t window_bits);
int32_t  aspf_z_inflate_reset_keep(uint64_t strm);
int32_t  aspf_z_inflate_step(
    uint64_t strm,
    const uint8_t *in_buf, uint32_t in_len, uint32_t *in_consumed,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written,
    int32_t flush, uint32_t *out_adler
);
int32_t  aspf_z_inflate_free(uint64_t strm);

uint64_t aspf_z_deflate_new(int32_t level, int32_t window_bits, int32_t mem_level, int32_t strategy, int32_t *out_rc);
int32_t  aspf_z_deflate_set_dict(uint64_t strm, const uint8_t *dict, uint32_t len);
int32_t  aspf_z_deflate_set_gzip_header(
    uint64_t strm, int32_t text, uint32_t mtime, int32_t os,
    const char *name_z, const char *comment_z
);
int32_t  aspf_z_deflate_clear_gzip_header(uint64_t strm);
int32_t  aspf_z_deflate_params(
    uint64_t strm, int32_t level, int32_t strategy,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written
);
int32_t  aspf_z_deflate_reset(uint64_t strm);
int32_t  aspf_z_deflate_step(
    uint64_t strm,
    const uint8_t *in_buf, uint32_t in_len, uint32_t *in_consumed,
    uint8_t *out_buf, uint32_t out_len, uint32_t *out_written,
    int32_t flush, uint32_t *out_adler
);
int32_t  aspf_z_deflate_free(uint64_t strm);

// Query running stream counters and checksum (inflate or deflate handle).
int32_t  aspf_z_stream_stats(uint64_t strm, uint64_t *out_total_in, uint64_t *out_total_out, uint32_t *out_adler);

#ifdef __cplusplus
}
#endif
#endif
