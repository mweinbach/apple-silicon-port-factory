// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Clean-room ARM64 NEON DSP kernels for `bink2_codec`.
// Ported from the project's bit-exact `dsp_neon` routines. Zero Apple or OS
// frameworks so `bink2_codec` stays `caps: []` and `staticlib`-safe.

#include "bink2_neon.h"

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__aarch64__) && (!defined(__BYTE_ORDER__) || __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__)

#include <arm_neon.h>

#define BINK2_INLINE static inline __attribute__((always_inline))

typedef struct {
    int16x8_t r[8];
} Bink2Mat8;

typedef struct {
    int16x8_t lo;
    int16x8_t hi;
} Bink2PairS16;

BINK2_INLINE int16_t bink2_wadd16(int16_t a, int16_t b) {
    return (int16_t)((uint16_t)a + (uint16_t)b);
}

BINK2_INLINE int16_t bink2_wsub16(int16_t a, int16_t b) {
    return (int16_t)((uint16_t)a - (uint16_t)b);
}

BINK2_INLINE Bink2Mat8 idct1d_neon(Bink2Mat8 x) {
    const int16x8_t a0 = vaddq_s16(x.r[0], x.r[4]);
    const int16x8_t a1 = vsubq_s16(x.r[0], x.r[4]);
    const int16x8_t a2 = vaddq_s16(vaddq_s16(vshrq_n_s16(x.r[6], 1), x.r[2]), vshrq_n_s16(x.r[2], 2));
    const int16x8_t a3 = vsubq_s16(vshrq_n_s16(x.r[2], 1), vaddq_s16(x.r[6], vshrq_n_s16(x.r[6], 2)));
    const int16x8_t b0 = vaddq_s16(a0, a2);
    const int16x8_t b3 = vsubq_s16(a0, a2);
    const int16x8_t b1 = vaddq_s16(a1, a3);
    const int16x8_t b2 = vsubq_s16(a1, a3);

    const int16x8_t p0 = vaddq_s16(x.r[3], x.r[5]);
    const int16x8_t p1 = vsubq_s16(x.r[3], x.r[5]);
    const int16x8_t t1 = vaddq_s16(x.r[1], p0);
    const int16x8_t t3 = vsubq_s16(x.r[1], p0);
    const int16x8_t t7 = vaddq_s16(p1, x.r[7]);
    const int16x8_t t5 = vsubq_s16(p1, x.r[7]);

    const int16x8_t o0 = vaddq_s16(
        vshrq_n_s16(t7, 2),
        vsubq_s16(vaddq_s16(t1, vshrq_n_s16(t1, 2)), vshrq_n_s16(t1, 4)));
    const int16x8_t o3 = vsubq_s16(
        vshrq_n_s16(t1, 2),
        vsubq_s16(vaddq_s16(t7, vshrq_n_s16(t7, 2)), vshrq_n_s16(t7, 4)));
    const int16x8_t o1 = vaddq_s16(
        vsubq_s16(vsubq_s16(t5, vshrq_n_s16(t5, 2)), vshrq_n_s16(t5, 4)),
        t3);
    const int16x8_t o2 = vsubq_s16(
        vsubq_s16(vsubq_s16(t3, vshrq_n_s16(t3, 2)), vshrq_n_s16(t3, 4)),
        t5);

    Bink2Mat8 y;
    y.r[0] = vaddq_s16(b0, o0);
    y.r[1] = vaddq_s16(b1, o1);
    y.r[2] = vaddq_s16(b2, o2);
    y.r[3] = vaddq_s16(b3, o3);
    y.r[4] = vsubq_s16(b3, o3);
    y.r[5] = vsubq_s16(b2, o2);
    y.r[6] = vsubq_s16(b1, o1);
    y.r[7] = vsubq_s16(b0, o0);
    return y;
}

BINK2_INLINE Bink2Mat8 transpose_8x8_s16(Bink2Mat8 m) {
    const int32x4_t a0 = vreinterpretq_s32_s16(vtrn1q_s16(m.r[0], m.r[1]));
    const int32x4_t a1 = vreinterpretq_s32_s16(vtrn2q_s16(m.r[0], m.r[1]));
    const int32x4_t a2 = vreinterpretq_s32_s16(vtrn1q_s16(m.r[2], m.r[3]));
    const int32x4_t a3 = vreinterpretq_s32_s16(vtrn2q_s16(m.r[2], m.r[3]));
    const int32x4_t a4 = vreinterpretq_s32_s16(vtrn1q_s16(m.r[4], m.r[5]));
    const int32x4_t a5 = vreinterpretq_s32_s16(vtrn2q_s16(m.r[4], m.r[5]));
    const int32x4_t a6 = vreinterpretq_s32_s16(vtrn1q_s16(m.r[6], m.r[7]));
    const int32x4_t a7 = vreinterpretq_s32_s16(vtrn2q_s16(m.r[6], m.r[7]));

    const int64x2_t b0 = vreinterpretq_s64_s32(vtrn1q_s32(a0, a2));
    const int64x2_t b2 = vreinterpretq_s64_s32(vtrn2q_s32(a0, a2));
    const int64x2_t b1 = vreinterpretq_s64_s32(vtrn1q_s32(a1, a3));
    const int64x2_t b3 = vreinterpretq_s64_s32(vtrn2q_s32(a1, a3));
    const int64x2_t b4 = vreinterpretq_s64_s32(vtrn1q_s32(a4, a6));
    const int64x2_t b6 = vreinterpretq_s64_s32(vtrn2q_s32(a4, a6));
    const int64x2_t b5 = vreinterpretq_s64_s32(vtrn1q_s32(a5, a7));
    const int64x2_t b7 = vreinterpretq_s64_s32(vtrn2q_s32(a5, a7));

    Bink2Mat8 t;
    t.r[0] = vreinterpretq_s16_s64(vtrn1q_s64(b0, b4));
    t.r[1] = vreinterpretq_s16_s64(vtrn1q_s64(b1, b5));
    t.r[2] = vreinterpretq_s16_s64(vtrn1q_s64(b2, b6));
    t.r[3] = vreinterpretq_s16_s64(vtrn1q_s64(b3, b7));
    t.r[4] = vreinterpretq_s16_s64(vtrn2q_s64(b0, b4));
    t.r[5] = vreinterpretq_s16_s64(vtrn2q_s64(b1, b5));
    t.r[6] = vreinterpretq_s16_s64(vtrn2q_s64(b2, b6));
    t.r[7] = vreinterpretq_s16_s64(vtrn2q_s64(b3, b7));
    return t;
}

int32_t aspf_bink2_neon_available(void) {
    return 1;
}

int32_t aspf_bink2_idct8x8(
    const int16_t *coeffs,
    uint64_t coeffs_off,
    int16_t *out,
    uint64_t out_off,
    uint64_t out_stride) {
    const int16_t *cp = coeffs + (size_t)coeffs_off;
    Bink2Mat8 m;
    m.r[0] = vld1q_s16(cp);
    m.r[1] = vld1q_s16(cp + 8);
    m.r[2] = vld1q_s16(cp + 16);
    m.r[3] = vld1q_s16(cp + 24);
    m.r[4] = vld1q_s16(cp + 32);
    m.r[5] = vld1q_s16(cp + 40);
    m.r[6] = vld1q_s16(cp + 48);
    m.r[7] = vld1q_s16(cp + 56);

    const Bink2Mat8 p = idct1d_neon(m);
    const Bink2Mat8 c = transpose_8x8_s16(p);
    const Bink2Mat8 y = idct1d_neon(c);

    int16_t *dp = out + (size_t)out_off;
    const size_t st = (size_t)out_stride;
    vst1q_s16(dp, vshrq_n_s16(y.r[0], 6));
    vst1q_s16(dp + st, vshrq_n_s16(y.r[1], 6));
    vst1q_s16(dp + st * 2, vshrq_n_s16(y.r[2], 6));
    vst1q_s16(dp + st * 3, vshrq_n_s16(y.r[3], 6));
    vst1q_s16(dp + st * 4, vshrq_n_s16(y.r[4], 6));
    vst1q_s16(dp + st * 5, vshrq_n_s16(y.r[5], 6));
    vst1q_s16(dp + st * 6, vshrq_n_s16(y.r[6], 6));
    vst1q_s16(dp + st * 7, vshrq_n_s16(y.r[7], 6));
    return 1;
}

int32_t aspf_bink2_idct8x8_dc(
    int16_t dc,
    int16_t *out,
    uint64_t out_off,
    uint64_t out_stride) {
    const int16x8_t v = vshrq_n_s16(vdupq_n_s16(dc), 6);
    int16_t *dp = out + (size_t)out_off;
    const size_t st = (size_t)out_stride;
    vst1q_s16(dp, v);
    vst1q_s16(dp + st, v);
    vst1q_s16(dp + st * 2, v);
    vst1q_s16(dp + st * 3, v);
    vst1q_s16(dp + st * 4, v);
    vst1q_s16(dp + st * 5, v);
    vst1q_s16(dp + st * 6, v);
    vst1q_s16(dp + st * 7, v);
    return 1;
}

int32_t aspf_bink2_clamp_store_16x8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    const int16_t *src,
    uint64_t src_off,
    uint64_t src_stride) {
    uint8_t *dp = dst + (size_t)dst_off;
    const int16_t *sp = src + (size_t)src_off;
    const size_t ds = (size_t)dst_stride;
    const size_t ss = (size_t)src_stride;
    for (int r = 0; r < 8; r++) {
        const int16x8_t lo = vld1q_s16(sp);
        const int16x8_t hi = vld1q_s16(sp + 8);
        vst1q_u8(dp, vcombine_u8(vqmovun_s16(lo), vqmovun_s16(hi)));
        dp += ds;
        sp += ss;
    }
    return 1;
}

int32_t aspf_bink2_add_clamp_16x8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    const int16_t *res,
    uint64_t res_off,
    uint64_t res_stride,
    const uint8_t *pred,
    uint64_t pred_off,
    uint64_t pred_stride) {
    uint8_t *dp = dst + (size_t)dst_off;
    const int16_t *rp = res + (size_t)res_off;
    const uint8_t *pp = pred + (size_t)pred_off;
    const size_t ds = (size_t)dst_stride;
    const size_t rs = (size_t)res_stride;
    const size_t ps = (size_t)pred_stride;
    for (int r = 0; r < 8; r++) {
        const uint8x16_t p = vld1q_u8(pp);
        const int16x8_t p_lo = vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(p)));
        const int16x8_t p_hi = vreinterpretq_s16_u16(vmovl_high_u8(p));
        const int16x8_t s_lo = vaddq_s16(p_lo, vld1q_s16(rp));
        const int16x8_t s_hi = vaddq_s16(p_hi, vld1q_s16(rp + 8));
        vst1q_u8(dp, vcombine_u8(vqmovun_s16(s_lo), vqmovun_s16(s_hi)));
        dp += ds;
        rp += rs;
        pp += ps;
    }
    return 1;
}

int32_t aspf_bink2_copy_block(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t w,
    uint32_t h) {
    const uint8_t *sp = src + (size_t)src_off;
    uint8_t *dp = dst + (size_t)dst_off;
    const size_t ss = (size_t)src_stride;
    const size_t ds = (size_t)dst_stride;
    if (w == 16u && h == 16u) {
        for (int r = 0; r < 16; r++) {
            vst1q_u8(dp, vld1q_u8(sp));
            sp += ss;
            dp += ds;
        }
        return 1;
    }
    if (w == 16u && h == 8u) {
        for (int r = 0; r < 8; r++) {
            vst1q_u8(dp, vld1q_u8(sp));
            sp += ss;
            dp += ds;
        }
        return 1;
    }
    if (w == 8u && h == 8u) {
        for (int r = 0; r < 8; r++) {
            vst1_u8(dp, vld1_u8(sp));
            sp += ss;
            dp += ds;
        }
        return 1;
    }
    return 0;
}

BINK2_INLINE int16x8_t filter6_neon(
    int16x8_t a,
    int16x8_t b,
    int16x8_t c,
    int16x8_t d,
    int16x8_t e,
    int16x8_t f,
    int16x8_t c19,
    int16x8_t c8) {
    const int16x8_t t_af = vshrq_n_s16(vaddq_s16(a, f), 1);
    const int16x8_t t_cd = vshrq_n_s16(vmulq_s16(vaddq_s16(c, d), c19), 1);
    const int16x8_t t_be = vshlq_n_s16(vaddq_s16(b, e), 1);
    return vshrq_n_s16(vaddq_s16(vsubq_s16(vaddq_s16(t_af, t_cd), t_be), c8), 4);
}

BINK2_INLINE Bink2PairS16 widen_u8_to_s16(uint8x16_t v) {
    Bink2PairS16 out;
    out.lo = vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(v)));
    out.hi = vreinterpretq_s16_u16(vmovl_high_u8(v));
    return out;
}

BINK2_INLINE Bink2PairS16 filter6_horiz_row16(const uint8_t *ptr, int16x8_t c19, int16x8_t c8) {
    const uint8x16_t v0 = vld1q_u8(ptr);
    const uint8x16_t v5 = vld1q_u8(ptr + 5);
    const uint8x16_t v_tail = vextq_u8(v5, v5, 11);
    const Bink2PairS16 a = widen_u8_to_s16(v0);
    const Bink2PairS16 b = widen_u8_to_s16(vextq_u8(v0, v_tail, 1));
    const Bink2PairS16 c = widen_u8_to_s16(vextq_u8(v0, v_tail, 2));
    const Bink2PairS16 d = widen_u8_to_s16(vextq_u8(v0, v_tail, 3));
    const Bink2PairS16 e = widen_u8_to_s16(vextq_u8(v0, v_tail, 4));
    const Bink2PairS16 f = widen_u8_to_s16(v5);
    Bink2PairS16 out;
    out.lo = filter6_neon(a.lo, b.lo, c.lo, d.lo, e.lo, f.lo, c19, c8);
    out.hi = filter6_neon(a.hi, b.hi, c.hi, d.hi, e.hi, f.hi, c19, c8);
    return out;
}

int32_t aspf_bink2_mc_luma_16x16_interior(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t mode) {
    const int16x8_t c19 = vdupq_n_s16(19);
    const int16x8_t c8 = vdupq_n_s16(8);
    const uint8_t *sp = src + (size_t)src_off;
    uint8_t *dp = dst + (size_t)dst_off;
    const size_t ss = (size_t)src_stride;
    const size_t ds = (size_t)dst_stride;

    if (mode == 1u) {
        Bink2PairS16 r0 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
        Bink2PairS16 r1 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
        Bink2PairS16 r2 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
        Bink2PairS16 r3 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
        Bink2PairS16 r4 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
        for (int r = 0; r < 16; r++) {
            const Bink2PairS16 r5 = widen_u8_to_s16(vld1q_u8(sp)); sp += ss;
            const int16x8_t o_lo = filter6_neon(r0.lo, r1.lo, r2.lo, r3.lo, r4.lo, r5.lo, c19, c8);
            const int16x8_t o_hi = filter6_neon(r0.hi, r1.hi, r2.hi, r3.hi, r4.hi, r5.hi, c19, c8);
            vst1q_u8(dp, vcombine_u8(vqmovun_s16(o_lo), vqmovun_s16(o_hi)));
            dp += ds;
            r0 = r1;
            r1 = r2;
            r2 = r3;
            r3 = r4;
            r4 = r5;
        }
        return 1;
    }
    if (mode == 2u) {
        for (int r = 0; r < 16; r++) {
            const Bink2PairS16 o = filter6_horiz_row16(sp, c19, c8);
            vst1q_u8(dp, vcombine_u8(vqmovun_s16(o.lo), vqmovun_s16(o.hi)));
            sp += ss;
            dp += ds;
        }
        return 1;
    }
    if (mode == 3u) {
        Bink2PairS16 t0 = filter6_horiz_row16(sp, c19, c8); sp += ss;
        Bink2PairS16 t1 = filter6_horiz_row16(sp, c19, c8); sp += ss;
        Bink2PairS16 t2 = filter6_horiz_row16(sp, c19, c8); sp += ss;
        Bink2PairS16 t3 = filter6_horiz_row16(sp, c19, c8); sp += ss;
        Bink2PairS16 t4 = filter6_horiz_row16(sp, c19, c8); sp += ss;
        for (int r = 0; r < 16; r++) {
            const Bink2PairS16 t5 = filter6_horiz_row16(sp, c19, c8); sp += ss;
            const int16x8_t o_lo = filter6_neon(t0.lo, t1.lo, t2.lo, t3.lo, t4.lo, t5.lo, c19, c8);
            const int16x8_t o_hi = filter6_neon(t0.hi, t1.hi, t2.hi, t3.hi, t4.hi, t5.hi, c19, c8);
            vst1q_u8(dp, vcombine_u8(vqmovun_s16(o_lo), vqmovun_s16(o_hi)));
            dp += ds;
            t0 = t1;
            t1 = t2;
            t2 = t3;
            t3 = t4;
            t4 = t5;
        }
        return 1;
    }
    return 0;
}

BINK2_INLINE int16x8_t qpel_lerp_neon(int16x8_t a, int16x8_t b, uint32_t frac) {
    if (frac == 0u) {
        return a;
    }
    if (frac == 1u) {
        return vaddq_s16(a, vshrq_n_s16(vsubq_s16(b, a), 2));
    }
    if (frac == 2u) {
        return vreinterpretq_s16_u16(vrhaddq_u16(vreinterpretq_u16_s16(a), vreinterpretq_u16_s16(b)));
    }
    return vaddq_s16(b, vshrq_n_s16(vsubq_s16(a, b), 2));
}

BINK2_INLINE int16x8_t chroma_horiz_row(const uint8_t *ptr, uint32_t dx) {
    const int16x8_t a = vshlq_n_s16(vreinterpretq_s16_u16(vmovl_u8(vld1_u8(ptr))), 4);
    if (dx == 0u) {
        return a;
    }
    const int16x8_t b = vshlq_n_s16(vreinterpretq_s16_u16(vmovl_u8(vld1_u8(ptr + 1))), 4);
    return qpel_lerp_neon(a, b, dx);
}

BINK2_INLINE void mc_chroma_8x8_const(
    const uint8_t *sp,
    size_t ss,
    uint8_t *dp,
    size_t ds,
    uint32_t dx,
    uint32_t dy) {
    const int16x8_t c8 = vdupq_n_s16(8);
    if (dy == 0u) {
        for (int r = 0; r < 8; r++) {
            const int16x8_t v = chroma_horiz_row(sp, dx);
            vst1_u8(dp, vqmovun_s16(vshrq_n_s16(vaddq_s16(v, c8), 4)));
            sp += ss;
            dp += ds;
        }
        return;
    }
    int16x8_t h0 = chroma_horiz_row(sp, dx);
    sp += ss;
    for (int r = 0; r < 8; r++) {
        const int16x8_t h1 = chroma_horiz_row(sp, dx);
        sp += ss;
        const int16x8_t v = qpel_lerp_neon(h0, h1, dy);
        vst1_u8(dp, vqmovun_s16(vshrq_n_s16(vaddq_s16(v, c8), 4)));
        dp += ds;
        h0 = h1;
    }
}

int32_t aspf_bink2_mc_chroma_8x8_interior(
    const uint8_t *src,
    uint64_t src_off,
    uint64_t src_stride,
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t dx,
    uint32_t dy) {
    const uint8_t *sp = src + (size_t)src_off;
    uint8_t *dp = dst + (size_t)dst_off;
    const size_t ss = (size_t)src_stride;
    const size_t ds = (size_t)dst_stride;
    switch (((dx & 3u) << 2) | (dy & 3u)) {
        case 0x1u: mc_chroma_8x8_const(sp, ss, dp, ds, 0u, 1u); return 1;
        case 0x2u: mc_chroma_8x8_const(sp, ss, dp, ds, 0u, 2u); return 1;
        case 0x3u: mc_chroma_8x8_const(sp, ss, dp, ds, 0u, 3u); return 1;
        case 0x4u: mc_chroma_8x8_const(sp, ss, dp, ds, 1u, 0u); return 1;
        case 0x5u: mc_chroma_8x8_const(sp, ss, dp, ds, 1u, 1u); return 1;
        case 0x6u: mc_chroma_8x8_const(sp, ss, dp, ds, 1u, 2u); return 1;
        case 0x7u: mc_chroma_8x8_const(sp, ss, dp, ds, 1u, 3u); return 1;
        case 0x8u: mc_chroma_8x8_const(sp, ss, dp, ds, 2u, 0u); return 1;
        case 0x9u: mc_chroma_8x8_const(sp, ss, dp, ds, 2u, 1u); return 1;
        case 0xAu: mc_chroma_8x8_const(sp, ss, dp, ds, 2u, 2u); return 1;
        case 0xBu: mc_chroma_8x8_const(sp, ss, dp, ds, 2u, 3u); return 1;
        case 0xCu: mc_chroma_8x8_const(sp, ss, dp, ds, 3u, 0u); return 1;
        case 0xDu: mc_chroma_8x8_const(sp, ss, dp, ds, 3u, 1u); return 1;
        case 0xEu: mc_chroma_8x8_const(sp, ss, dp, ds, 3u, 2u); return 1;
        case 0xFu: mc_chroma_8x8_const(sp, ss, dp, ds, 3u, 3u); return 1;
        default: return 0;
    }
}

BINK2_INLINE int16_t gate_dc_neighbor(int16_t n_raw, int16_t c_raw, int16_t thresh, int16_t fallback) {
    const int16_t d1 = bink2_wsub16(n_raw, c_raw);
    const int16_t d2 = bink2_wsub16(c_raw, n_raw);
    const int16_t mx = d1 > d2 ? d1 : d2;
    return mx < thresh ? (int16_t)((uint16_t)n_raw & 0x1FFFu) : fallback;
}

/* Half-scaled `interp8` weights for `vqdmulhq_s16` (`(d * w_half * 2) >> 16`). */
static const int16_t kInterp8WPrevHalf[8] = {
    0x3400, 0x2400, 0x1800, 0x0E00, 0x0800, 0x0400, 0x0100, 0x0000
};
static const int16_t kInterp8WNextHalf[8] = {
    0x0000, 0x0100, 0x0400, 0x0800, 0x0E00, 0x1800, 0x2400, 0x3400
};

BINK2_INLINE int16x8_t interp8_horiz_neon(
    int16_t base,
    int16_t d_prev,
    int16_t d_next,
    int16x8_t w_prev,
    int16x8_t w_next) {
    return vaddq_s16(
        vaddq_s16(vdupq_n_s16(base), vqdmulhq_s16(vdupq_n_s16(d_prev), w_prev)),
        vqdmulhq_s16(vdupq_n_s16(d_next), w_next));
}

int32_t aspf_bink2_smooth_dc_block(
    const uint16_t *above,
    const uint16_t *curr,
    const uint16_t *below,
    uint64_t k,
    int16_t thresh,
    uint8_t *dst,
    uint64_t block_off,
    uint64_t dst_stride) {
    const size_t idx = (size_t)k;
    const int16_t c_raw = (int16_t)curr[idx];
    const int16_t l_raw = (int16_t)curr[idx - 1];
    const int16_t r_raw = (int16_t)curr[idx + 1];
    const int16_t t_raw = (int16_t)above[idx];
    const int16_t b_raw = (int16_t)below[idx];
    const int16_t tl_raw = (int16_t)above[idx - 1];
    const int16_t tr_raw = (int16_t)above[idx + 1];
    const int16_t bl_raw = (int16_t)below[idx - 1];
    const int16_t br_raw = (int16_t)below[idx + 1];

    const int16_t c_dc = (int16_t)((uint16_t)c_raw & 0x1FFFu);
    const int16_t l = gate_dc_neighbor(l_raw, c_raw, thresh, c_dc);
    const int16_t r = gate_dc_neighbor(r_raw, c_raw, thresh, c_dc);
    const int16_t t = gate_dc_neighbor(t_raw, c_raw, thresh, c_dc);
    const int16_t b = gate_dc_neighbor(b_raw, c_raw, thresh, c_dc);
    const int16_t tl = gate_dc_neighbor(tl_raw, c_raw, thresh, l);
    const int16_t tr = gate_dc_neighbor(tr_raw, c_raw, thresh, r);
    const int16_t bl = gate_dc_neighbor(bl_raw, c_raw, thresh, l);
    const int16_t br = gate_dc_neighbor(br_raw, c_raw, thresh, r);

    const int16x8_t w_prev = vld1q_s16(kInterp8WPrevHalf);
    const int16x8_t w_next = vld1q_s16(kInterp8WNextHalf);
    const int16x8_t vc = interp8_horiz_neon(bink2_wadd16(c_dc, 4), bink2_wsub16(l, c_dc), bink2_wsub16(r, c_dc), w_prev, w_next);
    const int16x8_t vt = interp8_horiz_neon(bink2_wadd16(t, 4), bink2_wsub16(tl, t), bink2_wsub16(tr, t), w_prev, w_next);
    const int16x8_t vb = interp8_horiz_neon(bink2_wadd16(b, 4), bink2_wsub16(bl, b), bink2_wsub16(br, b), w_prev, w_next);

    const int16x8_t dt = vsubq_s16(vt, vc);
    const int16x8_t db = vsubq_s16(vb, vc);

    const int16x8_t y0 = vaddq_s16(vc, vqdmulhq_n_s16(dt, 0x3400));
    const int16x8_t y1 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(dt, 0x2400)), vshrq_n_s16(db, 7));
    const int16x8_t y2 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(dt, 0x1800)), vshrq_n_s16(db, 5));
    const int16x8_t y3 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(dt, 0x0E00)), vshrq_n_s16(db, 4));
    const int16x8_t y4 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(db, 0x0E00)), vshrq_n_s16(dt, 4));
    const int16x8_t y5 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(db, 0x1800)), vshrq_n_s16(dt, 5));
    const int16x8_t y6 = vaddq_s16(vaddq_s16(vc, vqdmulhq_n_s16(db, 0x2400)), vshrq_n_s16(dt, 7));
    const int16x8_t y7 = vaddq_s16(vc, vqdmulhq_n_s16(db, 0x3400));

    uint8_t *dp = dst + (size_t)block_off;
    const size_t ds = (size_t)dst_stride;
    vst1_u8(dp, vqmovun_s16(vshrq_n_s16(y0, 3)));
    vst1_u8(dp + ds, vqmovun_s16(vshrq_n_s16(y1, 3)));
    vst1_u8(dp + ds * 2, vqmovun_s16(vshrq_n_s16(y2, 3)));
    vst1_u8(dp + ds * 3, vqmovun_s16(vshrq_n_s16(y3, 3)));
    vst1_u8(dp + ds * 4, vqmovun_s16(vshrq_n_s16(y4, 3)));
    vst1_u8(dp + ds * 5, vqmovun_s16(vshrq_n_s16(y5, 3)));
    vst1_u8(dp + ds * 6, vqmovun_s16(vshrq_n_s16(y6, 3)));
    vst1_u8(dp + ds * 7, vqmovun_s16(vshrq_n_s16(y7, 3)));
    return 1;
}

int32_t aspf_bink2_deblock_vert_8(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t weight_mask) {
    uint8_t *base = dst + (size_t)(dst_off - 2u);
    const size_t ds = (size_t)dst_stride;
    uint32_t words[8];
    for (size_t r = 0; r < 8; r++) {
        memcpy(&words[r], base + r * ds, sizeof(uint32_t));
    }
    const uint8x16_t u0 = vreinterpretq_u8_u32(vld1q_u32(&words[0]));
    const uint8x16_t u1 = vreinterpretq_u8_u32(vld1q_u32(&words[4]));

    const uint8x16_t a0 = vuzp1q_u8(u0, u1);
    const uint8x16_t a1 = vuzp2q_u8(u0, u1);
    const uint8x16_t c0_c1 = vuzp1q_u8(a0, a1);
    const uint8x16_t c2_c3 = vuzp2q_u8(a0, a1);

    uint8x8_t q0 = vget_low_u8(c0_c1);
    uint8x8_t q1 = vget_high_u8(c0_c1);
    uint8x8_t q2 = vget_low_u8(c2_c3);
    uint8x8_t q3 = vget_high_u8(c2_c3);

    const int16x8_t r1 = vreinterpretq_s16_u16(vmovl_u8(q1));
    const int16x8_t r2 = vreinterpretq_s16_u16(vmovl_u8(q2));
    const int16x8_t d = vsubq_s16(r2, r1);
    if ((weight_mask & 0x9u) != 0u) {
        const int16x8_t d2 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(4)), 3);
        if ((weight_mask & 0x1u) != 0u) {
            const int16x8_t r0 = vreinterpretq_s16_u16(vmovl_u8(q0));
            q0 = vqmovun_s16(vaddq_s16(r0, d2));
        }
        if ((weight_mask & 0x8u) != 0u) {
            const int16x8_t r3 = vreinterpretq_s16_u16(vmovl_u8(q3));
            q3 = vqmovun_s16(vsubq_s16(r3, d2));
        }
    }
    if ((weight_mask & 0x6u) != 0u) {
        const int16x8_t d1 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(2)), 2);
        if ((weight_mask & 0x2u) != 0u) {
            q1 = vqmovun_s16(vaddq_s16(r1, d1));
        }
        if ((weight_mask & 0x4u) != 0u) {
            q2 = vqmovun_s16(vsubq_s16(r2, d1));
        }
    }

    const uint16x8_t q01 = vreinterpretq_u16_u8(vcombine_u8(vzip1_u8(q0, q1), vzip2_u8(q0, q1)));
    const uint16x8_t q23 = vreinterpretq_u16_u8(vcombine_u8(vzip1_u8(q2, q3), vzip2_u8(q2, q3)));
    vst1q_u32(&words[0], vreinterpretq_u32_u16(vzip1q_u16(q01, q23)));
    vst1q_u32(&words[4], vreinterpretq_u32_u16(vzip2q_u16(q01, q23)));
    for (size_t r = 0; r < 8; r++) {
        memcpy(base + r * ds, &words[r], sizeof(uint32_t));
    }
    return 1;
}

BINK2_INLINE void deblock_horiz_half(uint8_t *base, size_t ds, uint32_t mask) {
    uint8_t *p0 = base;
    uint8_t *p1 = p0 + ds;
    uint8_t *p2 = p1 + ds;
    uint8_t *p3 = p2 + ds;
    const int16x8_t r1 = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(p1)));
    const int16x8_t r2 = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(p2)));
    const int16x8_t d = vsubq_s16(r2, r1);
    if ((mask & 0x9u) != 0u) {
        const int16x8_t d2 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(4)), 3);
        if ((mask & 0x1u) != 0u) {
            const int16x8_t r0 = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(p0)));
            vst1_u8(p0, vqmovun_s16(vaddq_s16(r0, d2)));
        }
        if ((mask & 0x8u) != 0u) {
            const int16x8_t r3 = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(p3)));
            vst1_u8(p3, vqmovun_s16(vsubq_s16(r3, d2)));
        }
    }
    if ((mask & 0x6u) != 0u) {
        const int16x8_t d1 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(2)), 2);
        if ((mask & 0x2u) != 0u) {
            vst1_u8(p1, vqmovun_s16(vaddq_s16(r1, d1)));
        }
        if ((mask & 0x4u) != 0u) {
            vst1_u8(p2, vqmovun_s16(vsubq_s16(r2, d1)));
        }
    }
}

int32_t aspf_bink2_deblock_horiz_16(
    uint8_t *dst,
    uint64_t dst_off,
    uint64_t dst_stride,
    uint32_t left_mask,
    uint32_t right_mask) {
    uint8_t *base = dst + (size_t)dst_off;
    const size_t ds = (size_t)dst_stride;
    if ((left_mask & 0xFu) != 0u) {
        deblock_horiz_half(base, ds, left_mask);
    }
    if ((right_mask & 0xFu) != 0u) {
        deblock_horiz_half(base + 8, ds, right_mask);
    }
    return 1;
}

int32_t aspf_bink2_smooth_inter_vert(
    int16_t *buf,
    uint64_t off,
    uint64_t stride,
    uint32_t mask) {
    int16_t *p0 = buf + (size_t)off;
    const size_t st = (size_t)stride;
    int16_t *p1 = p0 + st;
    int16_t *p2 = p1 + st;
    int16_t *p3 = p2 + st;
    const int16x8_t r1 = vld1q_s16(p1);
    const int16x8_t r2 = vld1q_s16(p2);
    const int16x8_t d = vsubq_s16(r2, r1);
    if ((mask & 0x9u) != 0u) {
        const int16x8_t d2 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(4)), 3);
        if ((mask & 0x1u) != 0u) {
            vst1q_s16(p0, vaddq_s16(vld1q_s16(p0), d2));
        }
        if ((mask & 0x8u) != 0u) {
            vst1q_s16(p3, vsubq_s16(vld1q_s16(p3), d2));
        }
    }
    if ((mask & 0x6u) != 0u) {
        const int16x8_t d1 = vshrq_n_s16(vaddq_s16(d, vdupq_n_s16(2)), 2);
        if ((mask & 0x2u) != 0u) {
            vst1q_s16(p1, vaddq_s16(r1, d1));
        }
        if ((mask & 0x4u) != 0u) {
            vst1q_s16(p2, vsubq_s16(r2, d1));
        }
    }
    return 1;
}

int32_t aspf_bink2_avg_8x8_pavgb(
    const uint8_t *src,
    uint64_t off,
    uint64_t stride) {
    const uint8_t *sp = src + (size_t)off;
    const size_t st = (size_t)stride;
    const uint8x8_t a01 = vrhadd_u8(vld1_u8(sp), vld1_u8(sp + st));
    const uint8x8_t a23 = vrhadd_u8(vld1_u8(sp + st * 2), vld1_u8(sp + st * 3));
    const uint8x8_t a45 = vrhadd_u8(vld1_u8(sp + st * 4), vld1_u8(sp + st * 5));
    const uint8x8_t a67 = vrhadd_u8(vld1_u8(sp + st * 6), vld1_u8(sp + st * 7));
    const uint8x8_t a03 = vrhadd_u8(a01, a23);
    const uint8x8_t a47 = vrhadd_u8(a45, a67);
    return (int32_t)vaddlv_u8(vrhadd_u8(a03, a47));
}

int32_t aspf_bink2_avg_16x8_pavgb_packed(
    const uint8_t *src,
    uint64_t off,
    uint64_t stride) {
    const uint8_t *sp = src + (size_t)off;
    const size_t st = (size_t)stride;
    const uint8x16_t a01 = vrhaddq_u8(vld1q_u8(sp), vld1q_u8(sp + st));
    const uint8x16_t a23 = vrhaddq_u8(vld1q_u8(sp + st * 2), vld1q_u8(sp + st * 3));
    const uint8x16_t a45 = vrhaddq_u8(vld1q_u8(sp + st * 4), vld1q_u8(sp + st * 5));
    const uint8x16_t a67 = vrhaddq_u8(vld1q_u8(sp + st * 6), vld1q_u8(sp + st * 7));
    const uint8x16_t a03 = vrhaddq_u8(a01, a23);
    const uint8x16_t a47 = vrhaddq_u8(a45, a67);
    const uint8x16_t a07 = vrhaddq_u8(a03, a47);
    const uint32_t lo = (uint32_t)vaddlv_u8(vget_low_u8(a07));
    const uint32_t hi = (uint32_t)vaddlv_u8(vget_high_u8(a07));
    return (int32_t)(lo | (hi << 16));
}

#else /* !(__aarch64__ && little-endian) */

int32_t aspf_bink2_neon_available(void) { return 0; }
int32_t aspf_bink2_idct8x8(const int16_t *coeffs, uint64_t coeffs_off, int16_t *out, uint64_t out_off, uint64_t out_stride) { return 0; }
int32_t aspf_bink2_idct8x8_dc(int16_t dc, int16_t *out, uint64_t out_off, uint64_t out_stride) { return 0; }
int32_t aspf_bink2_clamp_store_16x8(uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, const int16_t *src, uint64_t src_off, uint64_t src_stride) { return 0; }
int32_t aspf_bink2_add_clamp_16x8(uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, const int16_t *res, uint64_t res_off, uint64_t res_stride, const uint8_t *pred, uint64_t pred_off, uint64_t pred_stride) { return 0; }
int32_t aspf_bink2_copy_block(const uint8_t *src, uint64_t src_off, uint64_t src_stride, uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, uint32_t w, uint32_t h) { return 0; }
int32_t aspf_bink2_mc_luma_16x16_interior(const uint8_t *src, uint64_t src_off, uint64_t src_stride, uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, uint32_t mode) { return 0; }
int32_t aspf_bink2_mc_chroma_8x8_interior(const uint8_t *src, uint64_t src_off, uint64_t src_stride, uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, uint32_t dx, uint32_t dy) { return 0; }
int32_t aspf_bink2_smooth_dc_block(const uint16_t *above, const uint16_t *curr, const uint16_t *below, uint64_t k, int16_t thresh, uint8_t *dst, uint64_t block_off, uint64_t dst_stride) { return 0; }
int32_t aspf_bink2_deblock_vert_8(uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, uint32_t weight_mask) { return 0; }
int32_t aspf_bink2_deblock_horiz_16(uint8_t *dst, uint64_t dst_off, uint64_t dst_stride, uint32_t left_mask, uint32_t right_mask) { return 0; }
int32_t aspf_bink2_smooth_inter_vert(int16_t *buf, uint64_t off, uint64_t stride, uint32_t mask) { return 0; }
int32_t aspf_bink2_avg_8x8_pavgb(const uint8_t *src, uint64_t off, uint64_t stride) { return -1; }
int32_t aspf_bink2_avg_16x8_pavgb_packed(const uint8_t *src, uint64_t off, uint64_t stride) { return -1; }

#endif
