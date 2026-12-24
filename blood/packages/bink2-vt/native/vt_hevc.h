#ifndef ASPF_VT_HEVC_H
#define ASPF_VT_HEVC_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Supported YUV420p sample ranges. Any other value fails with ASPF_VT_ERR_UNSUPPORTED_COLORSPACE. */
enum {
    ASPF_VT_COLOR_RANGE_VIDEO = 0u, /* kCVPixelFormatType_420YpCbCr8Planar ('y420') */
    ASPF_VT_COLOR_RANGE_FULL  = 1u  /* kCVPixelFormatType_420YpCbCr8PlanarFullRange ('f420') */
};

typedef enum {
    ASPF_VT_OK                         = 0,
    ASPF_VT_ERR_UNSUPPORTED_PLATFORM   = -1,
    ASPF_VT_ERR_INVALID_HANDLE         = -2,
    ASPF_VT_ERR_INVALID_STATE          = -3,
    ASPF_VT_ERR_INVALID_ARG            = -4,
    ASPF_VT_ERR_INVALID_DIMENSIONS     = -5,
    ASPF_VT_ERR_UNSUPPORTED_COLORSPACE = -6,
    ASPF_VT_ERR_INVALID_FRAME_SIZE     = -7,
    ASPF_VT_ERR_INVALID_PLANE_SIZE     = -8,
    ASPF_VT_ERR_OVERFLOW               = -9,
    ASPF_VT_ERR_OOM                    = -10,
    ASPF_VT_ERR_MUTEX_INIT             = -11,
    ASPF_VT_ERR_SESSION_CREATE         = -12,
    ASPF_VT_ERR_SET_PROPERTY           = -13,
    ASPF_VT_ERR_PREPARE_FAILED         = -14,
    ASPF_VT_ERR_PIXEL_BUFFER_CREATE    = -15,
    ASPF_VT_ERR_PIXEL_BUFFER_LOCK      = -16,
    ASPF_VT_ERR_PIXEL_BUFFER_LAYOUT    = -17,
    ASPF_VT_ERR_ENCODE_FRAME           = -18,
    ASPF_VT_ERR_COMPLETE_FAILED        = -19,
    ASPF_VT_ERR_ENCODE_CALLBACK        = -20,
    ASPF_VT_ERR_FRAME_DROPPED          = -21,
    ASPF_VT_ERR_MISSING_FORMAT_DESC    = -22,
    ASPF_VT_ERR_PARAM_SET_QUERY        = -23,
    ASPF_VT_ERR_INVALID_NAL_LENGTH     = -24,
    ASPF_VT_ERR_NULL_DATA_BUFFER       = -25,
    ASPF_VT_ERR_DATA_COPY_FAILED       = -26,
    ASPF_VT_ERR_MISSING_PARAM_SETS     = -27,
    ASPF_VT_ERR_EMPTY_STREAM           = -28,
    ASPF_VT_ERR_INDEX_OUT_OF_RANGE     = -29,
    ASPF_VT_ERR_BUFFER_SIZE_MISMATCH   = -30,
    ASPF_VT_ERR_FORMAT_DESC_CREATE     = -31,
    ASPF_VT_ERR_BLOCK_BUFFER           = -32,
    ASPF_VT_ERR_SAMPLE_BUFFER          = -33,
    ASPF_VT_ERR_DECODE_FRAME           = -34,
    ASPF_VT_ERR_DECODE_CALLBACK        = -35,
    ASPF_VT_ERR_FLUSH_FAILED           = -36
} aspf_vt_status_t;

/* Returns 1 when VideoToolbox HEVC encoding is compiled in for this platform, else 0. */
int32_t aspf_vt_is_available(void);

/*
 * Create a zero-B-frame HEVC VideoToolbox compression session that buffers all emitted
 * VPS/SPS/PPS parameter sets and HVCC 4-byte-length-prefixed access units entirely in C
 * (never re-entering the Blood runtime from VideoToolbox's async callback thread).
 *
 * Returns a non-zero opaque handle on success, or 0 on failure (writing *out_err and
 * optional *out_osstatus). Every non-zero handle must be freed via aspf_vt_hevc_destroy.
 */
uint64_t aspf_vt_hevc_create(
    uint32_t src_w,
    uint32_t src_h,
    uint32_t dst_w,
    uint32_t dst_h,
    uint32_t fps_num,
    uint32_t fps_den,
    uint32_t color_range,
    uint32_t bitrate_kbps,
    uint32_t gop_size,
    int32_t *out_err,
    int32_t *out_osstatus
);

/* Submit one tightly packed planar YUV420p frame (Y, Cb, Cr; src_w * src_h * 3 / 2 bytes). */
int32_t aspf_vt_hevc_encode_frame(
    uint64_t handle,
    const uint8_t *yuv420p,
    uint64_t yuv_len,
    int32_t *out_osstatus
);

/* Submit one planar YUV420p frame from three separate tightly packed Y, Cb, Cr buffers. */
int32_t aspf_vt_hevc_encode_planes(
    uint64_t handle,
    const uint8_t *y_plane,
    uint64_t y_len,
    const uint8_t *cb_plane,
    uint64_t cb_len,
    const uint8_t *cr_plane,
    uint64_t cr_len,
    int32_t *out_osstatus
);

/*
 * Flush, invalidate, and release the underlying VTCompressionSession, then report the
 * encoded frame count and raw VPS/SPS/PPS byte lengths. After this returns ASPF_VT_OK,
 * callers may copy out parameter sets and frames before calling aspf_vt_hevc_destroy.
 */
int32_t aspf_vt_hevc_finish(
    uint64_t handle,
    uint32_t *out_frame_count,
    uint32_t *out_vps_len,
    uint32_t *out_sps_len,
    uint32_t *out_pps_len,
    int32_t *out_osstatus
);

/* Copy raw VPS, SPS, and PPS NAL units (without start codes) into exact-sized buffers. */
int32_t aspf_vt_hevc_copy_param_sets(
    uint64_t handle,
    uint8_t *vps_dst,
    uint32_t vps_len,
    uint8_t *sps_dst,
    uint32_t sps_len,
    uint8_t *pps_dst,
    uint32_t pps_len
);

/* Query the HVCC payload byte length and keyframe flag (0 or 1) for an encoded frame. */
int32_t aspf_vt_hevc_get_frame_info(
    uint64_t handle,
    uint32_t index,
    uint64_t *out_len,
    uint32_t *out_is_keyframe
);

/* Copy the HVCC 4-byte-length-prefixed bytes of encoded frame `index` into an exact-sized buffer. */
int32_t aspf_vt_hevc_copy_frame(
    uint64_t handle,
    uint32_t index,
    uint8_t *dst,
    uint64_t dst_len
);

/*
 * Flush/invalidate/release any live VTCompressionSession and free all C-owned buffers.
 * Safe to call on 0 or an active, finished, or failed handle.
 */
void aspf_vt_hevc_destroy(uint64_t handle);

/*
 * Create a synchronous Apple VideoToolbox HEVC decompression session from raw
 * VPS, SPS, and PPS NAL units (without start codes). Writes the coded frame
 * dimensions into optional *out_w / *out_h and a non-zero generational handle
 * into *out_dec on success (0 on failure).
 */
int32_t aspf_vt_hevc_dec_create(
    const uint8_t *vps,
    uint32_t vps_len,
    const uint8_t *sps,
    uint32_t sps_len,
    const uint8_t *pps,
    uint32_t pps_len,
    uint32_t *out_w,
    uint32_t *out_h,
    uint64_t *out_dec
);

/* Extended variant accepting color_range (ASPF_VT_COLOR_RANGE_*) and optional *out_osstatus. */
int32_t aspf_vt_hevc_dec_create_ex(
    const uint8_t *vps,
    uint32_t vps_len,
    const uint8_t *sps,
    uint32_t sps_len,
    const uint8_t *pps,
    uint32_t pps_len,
    uint32_t color_range,
    uint32_t *out_w,
    uint32_t *out_h,
    uint64_t *out_dec,
    int32_t *out_osstatus
);

/*
 * Synchronously decode one HEVC access unit (4-byte-BE HVCC length-prefixed,
 * with optional 0..3 trailing zero-padding bytes, or Annex-B start-code framed)
 * into caller-provided planar Y, Cb (U), and Cr (V) buffers. Supports both
 * 3-plane I420 and 2-plane NV12 VideoToolbox output (deinterleaving NV12).
 */
int32_t aspf_vt_hevc_dec_decode_nalu(
    uint64_t dec,
    const uint8_t *avcc_or_hvcc_bytes,
    uint64_t len,
    uint8_t *out_y,
    uint32_t y_stride,
    uint8_t *out_cb,
    uint32_t cb_stride,
    uint8_t *out_cr,
    uint32_t cr_stride,
    uint32_t *out_w,
    uint32_t *out_h
);

/* Extended bounds-checked variant reporting optional *out_osstatus. */
int32_t aspf_vt_hevc_dec_decode_nalu_ex(
    uint64_t dec,
    const uint8_t *avcc_or_hvcc_bytes,
    uint64_t len,
    uint8_t *out_y,
    uint64_t y_cap,
    uint32_t y_stride,
    uint8_t *out_cb,
    uint64_t cb_cap,
    uint32_t cb_stride,
    uint8_t *out_cr,
    uint64_t cr_cap,
    uint32_t cr_stride,
    uint32_t *out_w,
    uint32_t *out_h,
    int32_t *out_osstatus
);

/* Wait for any in-flight decompression frames to finish. */
int32_t aspf_vt_hevc_dec_flush(uint64_t dec);

/* Invalidate, release, and free a decoder handle. Safe on 0 or stale handles. */
void aspf_vt_hevc_dec_destroy(uint64_t dec);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_VT_HEVC_H */
