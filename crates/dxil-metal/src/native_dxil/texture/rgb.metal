// Only for authenticated DXGI_FORMAT_R11G11B10_FLOAT views. Mapped
// components, including border and swizzle constants, are nonnegative
// multiples of 2^-20. The widest significand has seven bits. With at
// most 24 weight bits a single product fits uint, and the sum is < 2^60.
// Planes and cubes use 16 weight bits. A cube corner scales those
// weights by three and defers division until the exact sum is known.
template<uint Fraction>
struct PFRgbSum {
    uint4 lo, hi, largest;
};

template<uint Fraction>
inline void pf_packed_add(thread PFRgbSum<Fraction>& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel) & 0x7fffffffu;
    sum.largest = max(sum.largest, bits);
    uint4 e = bits >> 23;
    uint4 sig = 64u | ((bits >> 17) & 63u);
    // Reconstruct subnormals exactly and shift a zero down to zero.
    uint4 units = sig >> (113u - clamp(e, 106u, 113u));
    uint4 shift = clamp(e, 113u, 142u) - 113u;
    uint4 product = units * weight;
    uint4 low = product << shift;
    sum.lo += low;
    // Split the right shift so neither count can reach the word size.
    sum.hi += ((product >> 1u) >> (31u - shift)) + uint4(sum.lo < low);
}

inline float4 pf_rgb_finish(uint4 largest, float4 value) {
    // An active NaN takes precedence over any positive infinity.
    uint4 special = select(uint4(0x7f800000u), uint4(0x7fc00000u), largest > 0x7f800000u);
    return select(value, as_type<float4>(special), largest >= 0x7f800000u);
}

template<uint Fraction>
inline float4 pf_packed_result(PFRgbSum<Fraction> sum) {
    // Keep 32 leading bits and OR the remaining bits into the low bit.
    // The sticky bit is below the halfway bit of the binary32 conversion.
    uint4 k = clamp(clz(sum.hi), 1u, 31u);
    uint4 v = (sum.hi << k) | (sum.lo >> (32u - k)) | uint4((sum.lo << k) != 0u);
    float4 scale = as_type<float4>((159u - Fraction - k) << 23);
    float small = as_type<float>((127u - Fraction) << 23);
    return pf_rgb_finish(sum.largest, select(float4(v) * scale, float4(sum.lo) * small, sum.hi == 0u));
}

inline float4 pf_packed_thirds(PFRgbSum<36> sum) {
    // The normalized quotient retains at least 30 significant bits.
    // Both the remainder and the discarded numerator bits count as sticky.
    bool4 small = sum.hi == 0u;
    uint4 k = clamp(clz(sum.hi), 1u, 31u);
    uint4 r = min(clz(sum.lo), 31u);
    uint4 top = (sum.hi << k) | (sum.lo >> (32u - k));
    uint4 n = select(top, sum.lo << r, small);
    uint4 q = n / 3u;
    uint4 sticky = uint4((q * 3u != n) | (!small & ((sum.lo << k) != 0u)));
    float4 scale = as_type<float4>(select(123u - k, 91u - r, small) << 23);
    return pf_rgb_finish(sum.largest, float4(q | sticky) * scale);
}

// Keep each nonzero tap independent so the GPU can overlap its loads.
// An unused neighbor must never be read, even on a collapsed axis.
template<class Axis, class Read>
inline float4 pf_volume_taps(PFRgbSum<44> sum, Axis x, Axis y, Axis z, float4 border, Read read_texel) {
    uint2 wx(256u - x.f, x.f), wy(256u - y.f, y.f), wz(256u - z.f, z.f);
    auto tap = [&](uint i, uint j, uint k) {
        int3 p(x.p[i], y.p[j], z.p[k]);
        float4 t = any(p < 0) ? border : read_texel(uint3(p));
        pf_packed_add(sum, t, wx[i] * wy[j] * wz[k]);
    };
    tap(0, 0, 0);
    if (x.f) tap(1, 0, 0);
    if (y.f) tap(0, 1, 0);
    if (x.f && y.f) tap(1, 1, 0);
    if (z.f) {
        tap(0, 0, 1);
        if (x.f) tap(1, 0, 1);
        if (y.f) tap(0, 1, 1);
        if (x.f && y.f) tap(1, 1, 1);
    }
    return pf_packed_result(sum);
}
