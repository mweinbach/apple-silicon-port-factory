// D3D11.3 §§3.2.4.1, 7.18.5–11 and 7.18.16. Apple9 can round
// narrow float spatial samples at half precision. Read the actual mapped
// view, round each spatial result once and blend mips in float. Never
// fetch an unused neighbor, including at exact mip and texel centers.
// Range reduction precedes scaling. Remove the nearest whole period, so
// tiny negative coordinates keep their low bits. A period is an even
// number of fixed-point units and cannot change a tie. Nonperiodic axes
// keep enough padding for offsets even in a one-texel mip.
inline int pf_fixed_texel(float u, int n, uint mode, bool linear) {
    if (mode == 1u) u -= rint(u);
    else if (mode == 2u) u -= 2.0f * rint(0.5f * u);
    else if (!isnan(u)) u = clamp(u, -10.0f, 10.0f);
    if (isnan(u)) return 0;

    // Compare the exact product to the halfway threshold. Rounding the
    // product to float first can move an odd-sized image across a tie.
    // The half unit is representable throughout the reachable interior.
    float scale = float(n) * 256.0f;
    float shift = linear ? -128.0f : 0.0f;
    float base = floor(fma(u, scale, shift));
    float d = fma(u, scale, shift - (base + 0.5f));
    int i = int(base);
    return i + int(d > 0.0f || (d == 0.0f && (i & 1) != 0));
}

// -1 denotes a border tap. Apply offsets before the independent address
// operation on each neighbor, including when several tiles are crossed.
inline int pf_address(int i, int n, uint mode) {
    if (uint(i) < uint(n)) return i;
    if (mode == 4u) return -1;
    if (mode == 1u) {
        int t = i % n;
        return t < 0 ? t + n : t;
    }
    if ((mode == 2u || mode == 5u) && i < 0) i = -1 - i;
    if (mode == 2u) {
        int t = i % (2 * n);
        return min(t, 2 * n - 1 - t);
    }
    return clamp(i, 0, n - 1);
}

struct PFAxis { int2 p; uint f; };
#if defined(PF_ZERO_OFFSET_AXIS)
inline PFAxis pf_zero_axis(float u, int n, uint encoded, bool linear) {
    uint mode = (encoded & 7u) ^ 3u;
    // A complete period spans an even number of fixed-point steps.
    // Reducing it leaves wrap in [-1/2, 1/2] and mirror in [-1, 1].
    float r = u;
    if (mode == 1u || mode == 2u) {
        float period = float(mode);
        r -= period * rint(u * (mode == 1u ? 1.0f : 0.5f));
    }
    // Without a texel offset, magnitudes >= 2 map both taps to
    // the same edge or border, even at width one. Through width
    // 16384 the biased product is in [2^23, 2^24]. An FMA rounds
    // it once to grid steps. Restore the sign before applying the
    // even half-texel shift, which preserves every ties-to-even case.
    // fmin bounds the bit conversion even for a NaN. Restore the
    // prescribed fixed zero below, including for infinity modulo a period.
    float bias = fma(metal::fmin(abs(r), 2.0f), float(n) * 256.0f, 8388608.0f);
    int mag = as_type<int>(bias) - 0x4b000000;
    int tmp = (r < 0.0f ? -mag : mag) - (linear ? 128 : 0);
    int fixed = isnan(r) ? 0 : tmp;
    // Retain the ordinary rounding for extents beyond the FMA interval.
    if (n > 16384) fixed = pf_fixed_texel(u, n, mode, linear);
    int i = fixed >> 8;
    uint f = linear ? uint(fixed & 255) : 0u;
    // The lower wrap index is in [-n, n). For mirror it can be
    // -n-1, whose reflection clamps to the high edge. Border
    // indices must keep their sentinel until after weighting.
    int2 p(i, i + 1);
    if (mode == 1u) {
        int a = i < 0 ? i + n : i;
        p = int2(a, a == n - 1 ? 0 : a + 1);
    } else if (mode == 4u) {
        p = select(p, int2(-1), uint2(p) >= uint(n));
    } else {
        if (mode == 2u || mode == 5u) p = max(p, -1 - p);
        p = clamp(p, 0, n - 1);
    }
    // Match the ordinary helper's unused neighbor at the seam.
    if (f == 0u && uint(i) >= uint(n - 1)) p.y = p.x;
    return {p, p.x == p.y ? 0u : f};
}

// Inline the literal offset test even when Metal outlines the address calculation.
__attribute__((always_inline))
#endif
inline PFAxis pf_axis(float u, int n, int offset, uint encoded, bool linear) {
#if defined(PF_ZERO_OFFSET_AXIS)
    if (offset == 0) return pf_zero_axis(u, n, encoded, linear);
#else
#if defined(PF_FIXED_AXIS)
    if ((encoded & 7u) == 0u && offset == 0 && linear && n <= 16384) {
        // Clamp addressing collapses both outside taps at an edge. Saturating
        // u is equivalent for a linear sample without a texel offset.
        // The single fused round is in [2^23, 2^23 + 2^22], where the
        // binary32 spacing is one. Both subtracted offsets are even.
        float bias = fma(saturate(u), float(n) * 256.0f, 8388608.0f);
        int fixed = isnan(u) ? 0 : as_type<int>(bias) - 0x4b000080;
        int i = fixed >> 8;
        int2 p = clamp(int2(i, i + 1), 0, n - 1);
        return {p, p.x == p.y ? 0u : uint(fixed) & 255u};
    }
    if ((encoded & 7u) == 2u && offset == 0 && n <= 16384) {
        // Remove an integral number of complete periods. The product stays
        // in [-2^21, 2^21]. A single fused round at spacing one preserves
        // odd widths and exact halfway ties. Nonfinite repeats map to zero.
        float r = u - rint(u);
        float q = fma(r, float(n) * 256.0f, 12582912.0f);
        int fixed = isnan(r) ? 0 : as_type<int>(q) - (0x4b400000 + (linear ? 128 : 0));
        int i = fixed >> 8;
        uint f = linear ? uint(fixed & 255) : 0u;
        // Even after subtracting half a texel, -n <= i < n.
        int a = i < 0 ? i + n : i;
        int b = a == n - 1 ? 0 : a + 1;
        if (f == 0u && uint(i) >= uint(n - 1)) b = a;
        return {int2(a, b), a == b ? 0u : f};
    }
    if ((encoded & 7u) == 1u && offset == 0 && n <= 16384) {
        float r = u - 2.0f * rint(u * 0.5f);
        float q = fma(r, float(n) * 256.0f, 12582912.0f);
        int fixed = isnan(r) ? 0 : as_type<int>(q) - (0x4b400000 + (linear ? 128 : 0));
        int i = fixed >> 8;
        uint f = linear ? uint(fixed & 255) : 0u;
        int2 p(i, i + 1);
        p = min(max(p, -1 - p), n - 1);
        if (f == 0u && uint(i) >= uint(n - 1)) p.y = p.x;
        return {p, p.x == p.y ? 0u : f};
    }
#endif
#endif
    uint mode = (encoded & 7u) ^ 3u;
    int fixed = pf_fixed_texel(u, n, mode, linear);
    int i = (fixed >> 8) + offset;
    uint f = linear ? uint(fixed & 255) : 0u;
    if (uint(i) < uint(n - 1)) return {int2(i, i + 1), f};
    int a = pf_address(i, n, mode);
    int b = f == 0u ? a : pf_address(i + 1, n, mode);
    return {int2(a, b), a == b ? 0u : f};
}

template<class Read>
#if defined(PF_RGB_WORDS)
inline float4 pf_volume_taps(PFVolumeSum sum, PFAxis x, PFAxis y, PFAxis z,
                             float4 border, Read read_texel);

template<class Plane = PFPlaneSum, class Volume = PFVolumeSum, class Read>
#endif
inline float4 pf_packed_spatial(float3 uv, int3 extent, int3 offset, uint axes,
                                uint state, bool linear, float4 border, Read read_texel) {
    PFAxis x = pf_axis(uv.x, extent.x, offset.x, state >> 2, linear);
    PFAxis y = axes >= 2u ? pf_axis(uv.y, extent.y, offset.y, state >> 5, linear)
                          : PFAxis{int2(0), 0u};
    PFAxis z = axes == 3u ? pf_axis(uv.z, extent.z, offset.z, state >> 8, linear)
                          : PFAxis{int2(0), 0u};
    if ((x.f | y.f | z.f) == 0u) {
        int3 p(x.p.x, y.p.x, z.p.x);
        return any(p < 0) ? border : read_texel(uint3(p));
    }
    // Keep 2D reads straight-line. Do not fetch an unweighted or
    // out-of-range neighbor, even for a speculative intermediate.
    if (axes < 3u) {
        auto tap = [&](int2 p) {
            return any(p < 0) ? border : read_texel(uint3(uint2(p), 0u));
        };
        uint a = 256u - x.f, b = 256u - y.f;
#if defined(PF_RGB_WORDS)
        Plane sum = {};
#else
        PFPlaneSum sum = {};
#endif
        pf_packed_add(sum, tap(int2(x.p.x, y.p.x)), a * b);
        if (x.f) pf_packed_add(sum, tap(int2(x.p.y, y.p.x)), x.f * b);
        if (y.f) pf_packed_add(sum, tap(int2(x.p.x, y.p.y)), a * y.f);
        if (x.f && y.f) pf_packed_add(sum, tap(int2(x.p.y, y.p.y)), x.f * y.f);
        return pf_packed_result(sum);
    }
#if defined(PF_RGB_WORDS)
    return pf_volume_taps(Volume{}, x, y, z, border, read_texel);
}

template<class Read>
inline float4 pf_volume_taps(PFVolumeSum sum, PFAxis x, PFAxis y, PFAxis z,
                             float4 border, Read read_texel) {
    // Inactive and collapsed axes contribute weight 256 to one tap.
    // Each tap weight has denominator 2^24. Texel units add 24 bits.
#else
    // Inactive and collapsed axes contribute weight 256 to one tap.
    // Each tap weight has denominator 2^24. Texel units add 24 bits.
    PFVolumeSum sum = {};
#endif
    for (uint k = 0; k <= uint(z.f != 0u); ++k) {
        uint wz = k ? z.f : 256u - z.f;
        for (uint j = 0; j <= uint(y.f != 0u); ++j) {
            uint wyz = wz * (j ? y.f : 256u - y.f);
            for (uint i = 0; i <= uint(x.f != 0u); ++i) {
                int3 p(x.p[i], y.p[j], z.p[k]);
                float4 t = any(p < 0) ? border : read_texel(uint3(p));
                pf_packed_add(sum, t, wyz * (i ? x.f : 256u - x.f));
            }
        }
    }
    return pf_packed_result(sum);
}
