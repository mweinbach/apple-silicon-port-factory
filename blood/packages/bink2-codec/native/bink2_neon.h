// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Clean-room ARM64 NEON DSP kernels for `bink2_codec`.
// Every routine is bit-exact with its scalar counterpart in `dsp.blood`,
// preserving two's-complement `int16_t` wrapping, rounding biases, arithmetic
// right shifts, and saturation. Callers validate all buffer bounds and
// destination-stride disjointness before invoking these entry points.

#ifndef ASPF_BINK2_NEON_H
#define ASPF_BINK2_NEON_H

#include <stdint.h>

int32_t aspf_bink2_neon_available(void);

int32_t aspf_bink2_idct8x8(
    const int16_t *coeffs,
    uint64_t coeffs_off,
    int16_t *out,
    uint64_t out_off,
    uint64_t out_stride);

int32_t aspf_bink2_idct8x8_dc(
    int16_t dc,
    int16_t *out,
    uint64_t out_off,
    uint64_t out_stride);

int32_t aspf_bink2_clamp_store_16x8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    const int16_t *src,
    uint64_t src_off,
    uint64_t src_stride);

int32_t aspf_bink2_add_clamp_16x8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    const int16_t *res,
    uint64_t res_off,
    uint64_t res_stride,
    const uint8_t *pred,
    uint64_t pred_off,
    uint64_t pred_stride);

int32_t aspf_bink2_copy_block(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t w,
    uint32_t h);

int32_t aspf_bink2_mc_luma_16x16_interior(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t mode);

int32_t aspf_bink2_mc_chroma_8x8_interior(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t dx,
    uint32_t dy);

int32_t aspf_bink2_smooth_dc_block(
    const uint16_t *above,
    const uint16_t *curr,
    const uint16_t *below,
    uint64_t k,
    int16_t thresh,
    uint8_t *dst,
    uint64_t block_off,
    uint64_t dst_stride);

int32_t aspf_bink2_deblock_vert_8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t weight_mask);

int32_t aspf_bink2_deblock_horiz_16(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t left_mask,
    uint32_t right_mask);

int32_t aspf_bink2_smooth_inter_vert(
    int16_t *buf,
    uint64_t off,
    uint64_t stride,
    uint32_t mask);

int32_t aspf_bink2_avg_8x8_pavgb(
    const uint8_t *src,
    uint64_t off,
    uint64_t stride);

int32_t aspf_bink2_avg_16x8_pavgb_packed(
    const uint8_t *src,
    uint64_t off,
    uint64_t stride);

#endif /* ASPF_BINK2_NEON_H */
