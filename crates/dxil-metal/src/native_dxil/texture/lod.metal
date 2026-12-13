// See native_dxil::sampler for the checked metadata. A zero word can only
// enter this path for a separately proved full-range linear sampler.
inline float pf_last_lod(uint limits, float last) {
    return limits == 0u ? last : min(last, float((limits >> 12) & 4095u) / 64.0f);
}

// For nearby finite values the difference is exact (Sterbenz). Use a
// single rounding there. Keep separate products for distant endpoints,
// including opposite signs whose difference can overflow. Bound finite
// blends to the interval and preserve constant colors (§7.18.16).
template<typename T>
inline T pf_weighted(T a, T b, float f) {
    T value = a * (1.0f - f) + b * f;
    T delta = b - a;
    value = select(value, fma(T(f), delta, a), abs(delta) <= min(abs(a), abs(b)));
    // A positive blend of opposite signed zeros gives +0. Two negative
    // zeros stay negative. Equal nonzero endpoints must survive exactly.
    value = select(value, select(a, a + b, a == T(0)), a == b);
    value = select(value, min(a, b), value < min(a, b));
    return select(value, max(a, b), value > max(a, b));
}

// D3D11.3 §§7.18.16.2–3. Rounding rows separately can reverse a
// bilinear ramp. Finite half and R11G11B10 values are multiples of 2^-24
// below 2^16 in magnitude. Weights total at most 2^24, so each unsigned
// sum fits 64 bits even when the result would overflow a signed integer.
struct PFVolumeSum {
    ulong4 positive, negative;
    uint4 flags;
};

// Planar weights total at most 3*2^16 (including a cube corner).
// Their signed sum fits 58 magnitude bits. Accumulate modulo 2^64
// and recover the sign from bit 63, avoiding a second vector sum.
#if defined(PF_PLANE_WORDS)
struct PFPlaneSum {
    uint4 lo, hi, flags;
};
#else
struct PFPlaneSum {
    ulong4 value;
    uint4 flags;
};
#endif

// Every weight here is positive. Ignore zero-weight neighbors entirely.
// Bits 0 and 1 record positive and negative infinity. Both together
// mean NaN (also set both for a NaN tap). Bit 2 rules out all minus zero.
// A widened finite nonzero texel has at most eleven significant bits.
// With biased exponent e its value in 2^-24 units is sig * 2^(e-113).
// For e < 113 the low bits shifted away are all zero. Split the shift
// so the multiply for a plane (at most 11 + 18 bits) stays in uint.
inline uint4 pf_significand(uint4 bits, thread uint4& flags, thread uint4& shift) {
    uint4 mag = bits & 0x7fffffffu;
    uint4 special = select(uint4(0), 1u + (bits >> 31), mag == 0x7f800000u);
    flags |= select(special, uint4(3), mag > 0x7f800000u)
           | (uint4(bits != 0x80000000u) << 2);
    uint4 e = mag >> 23;
    uint4 sig = 1024u | ((mag >> 13) & 1023u);
    shift = clamp(e, 113u, 142u) - 113u;
    return select(uint4(0), sig >> (113u - clamp(e, 103u, 113u)), (e != 0u) & (e != 255u));
}

inline void pf_packed_add(thread PFVolumeSum& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel), shift;
    uint4 sig = pf_significand(bits, sum.flags, shift);
    ulong4 term = (ulong4(sig) * ulong(weight)) << ulong4(shift);
    bool4 neg = bits >= 0x80000000u;
    sum.positive += select(term, ulong4(0), neg);
    sum.negative += select(ulong4(0), term, neg);
}

#if defined(PF_PLANE_WORDS)
inline void pf_packed_add(thread PFPlaneSum& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel), shift;
    uint4 sig = pf_significand(bits, sum.flags, shift);
    // At most 2047 * (3 * 65536), including the shared corner tap.
    int4 p = int4(sig * weight);
    p = select(p, -p, bits >= 0x80000000u);
    uint4 lo = as_type<uint4>(p) << shift;
    // Sign extend without shifting by a full word when shift is zero.
    uint4 hi = as_type<uint4>((p >> 1) >> int4(31u - shift));
    sum.lo += lo;
    sum.hi += hi + uint4(sum.lo < lo);
}
#else
inline void pf_packed_add(thread PFPlaneSum& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel), shift;
    uint4 sig = pf_significand(bits, sum.flags, shift);
    ulong4 term = ulong4(sig * weight) << ulong4(shift);
    sum.value += select(term, 0ul - term, bits >= 0x80000000u);
}

inline ulong4 pf_magnitude(PFPlaneSum sum) {
    return select(sum.value, 0ul - sum.value, sum.value >= (1ul << 63));
}
#endif

inline float4 pf_packed_finish(uint4 flags, bool4 negative, float4 magnitude) {
    bool4 neg = negative | (flags == 0u);
    uint4 bits = as_type<uint4>(magnitude) | (uint4(neg) << 31);
    uint4 special = flags & 3u;
    bits = select(bits, uint4(0x7f800000u), special == 1u);
    bits = select(bits, uint4(0xff800000u), special == 2u);
    return as_type<float4>(select(bits, uint4(0x7fc00000u), special == 3u));
}

// MSL §2.23 converts integers to float with ties to even. The remaining
// scale is an exact power of two. Exact cancellation produces +0.
inline float4 pf_packed_result(PFVolumeSum sum) {
    ulong4 units = max(sum.positive, sum.negative) - min(sum.positive, sum.negative);
    return pf_packed_finish(sum.flags, sum.negative > sum.positive,
                            static_cast<float4>(units) * 0x1p-48f);
}

#if defined(PF_PLANE_WORDS)
inline float4 pf_packed_result(PFPlaneSum sum) {
    bool4 negative = sum.hi >= 0x80000000u;
    uint4 hi = sum.hi, lo = sum.lo;
    hi = select(hi, ~hi + uint4(lo == 0u), negative);
    lo = select(lo, 0u - lo, negative);
    // Keep 32 leading bits and a sticky bit below the binary32 midpoint.
    // A planar sum has fewer than 59 magnitude bits.
    uint4 k = clamp(clz(hi), 1u, 31u);
    uint4 v = (hi << k) | (lo >> (32u - k)) | uint4((lo << k) != 0u);
    float4 scale = as_type<float4>((119u - k) << 23);
    return pf_packed_finish(sum.flags, negative, select(float4(v) * scale, float4(lo) * 0x1p-40f, hi == 0u));
}

inline float4 pf_packed_thirds(PFPlaneSum sum) {
    bool4 neg = sum.hi >= 0x80000000u;
    uint4 hi = select(sum.hi, ~sum.hi + uint4(sum.lo == 0u), neg);
    uint4 lo = select(sum.lo, 0u - sum.lo, neg);
    // Normalize before dividing by three. Retain both the division
    // remainder and the discarded numerator bits in the rounding decision.
    bool4 small = hi == 0u;
    uint4 k = clamp(clz(hi), 1u, 31u);
    uint4 r = min(clz(lo), 31u);
    uint4 top = (hi << k) | (lo >> (32u - k));
    uint4 n = select(top, lo << r, small);
    uint4 q = n / 3u;
    uint4 sticky = uint4((q * 3u != n) | (!small & ((lo << k) != 0u)));
    float4 scale = as_type<float4>(select(119u - k, 87u - r, small) << 23);
    return pf_packed_finish(sum.flags, neg, float4(q | sticky) * scale);
}
#else
inline float4 pf_packed_result(PFPlaneSum sum) {
    return pf_packed_finish(sum.flags, sum.value >= (1ul << 63),
                            static_cast<float4>(pf_magnitude(sum)) * 0x1p-40f);
}

// A cube corner distributes the missing tap among three real texels.
// Their integer weights total 3 * 2^16. Normalize small numerators so
// every nonzero quotient has at least 31 significant bit positions.
// Its low bit lies below the float halfway bit. OR the remainder into
// that sticky bit so a value just above a tie rounds the right way.
inline float4 pf_packed_thirds(PFPlaneSum sum) {
    ulong4 units = pf_magnitude(sum);
    bool4 small = units < (1ul << 32);
    ulong4 n = select(units, units << 32, small);
    // Avoid a 64-bit divide on Apple GPUs. Since 2^32 = 3 * 0x55555555 + 1,
    // the two word remainders contribute at most one carry. The low
    // quotient fits uint even for a high remainder of two and low UINT_MAX.
    uint4 hi = uint4(n >> 32);
    uint4 lo = uint4(n);
    uint4 rem = hi % 3u + lo % 3u;
    uint4 low = lo / 3u + (hi % 3u) * 0x55555555u + rem / 3u;
    ulong4 q = (ulong4(hi / 3u) << 32) | ulong4(low | uint4(rem % 3u != 0u));
    float4 scale = select(float4(0x1p-40f), float4(0x1p-72f), small);
    return pf_packed_finish(sum.flags, sum.value >= (1ul << 63), static_cast<float4>(q) * scale);
}
#endif

template<typename Fetch>
inline auto pf_filter_lod(uint limits, float lo, float hi, float lod, Fetch fetch) {
    // D3D11.3 §§7.18.10–11. An ordinary sampler minimum beyond the last
    // view level still selects that last level. The caller separately
    // checks for an empty interval on instructions with a minimum.
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    float base = floor(l);
    if ((limits >> 24) == 0xa3u) return fetch(base + float(l - base >= 0.5f));

    // Blend the two mip results in float. Relying on a single fractional
    // fetch loses 1/256 steps on Apple9. Interpolating already blended
    // comparisons can also lose precision to an intermediate UNORM result.
    // At a fractional sampler boundary the physical sampler itself stops
    // at that endpoint. Interpolate over just the remaining interval.
    if (l == base || l == lo || l == hi) return fetch(l);
    float a = max(lo, base);
    float b = min(hi, base + 1.0f);
    float f = (l - a) / (b - a);
    return pf_weighted(fetch(a), fetch(b), f);
}

// D3D11.3 §7.18.11. The ratio and line are properties of the original
// spatial derivatives. Scaling both gradients to apply bias would also
// move the taps. A Metal bias can act before the hardware ratio limit.
// Instead, bias the resulting mip and filter along the original line.
struct PFFootprint {
    float lod;
    float2 span;
    uint taps;
};

// Keep squared lengths through log2. In particular, sqrt(2) rounded to
// float and then logged on Apple9 can fall below a nearest-mip midpoint.
template<typename T>
inline float pf_isotropic_lod(T x, T y) {
    return 0.5f * log2(pf_max(dot(x, x), dot(y, y)));
}

inline PFFootprint pf_footprint(uint limits, float2 extent, float2 dx, float2 dy) {
    float2 x = dx * extent, y = dy * extent;
    uint mode = limits >> 24;
    if (mode < 0xb2u || !all(isfinite(x)) || !all(isfinite(y))) {
        // Isotropic approximation using the longer spatial difference.
        // Skip the ellipse transform for nonfinite derivatives. In
        // particular never turn a nonfinite ratio into a loop count.
        return {pf_isotropic_lod(x, y), float2(0), 1u};
    }
    float limit = float(mode - 0xb0u);
    float2 largest = max(abs(x), abs(y));
    float size = max(largest.x, largest.y);
    if (size == 0.0f) return {-INFINITY, float2(0), 1u};
    // A common power of two preserves parallel and perpendicular inputs.
    // The largest scaled component is in [1/2, 1), so major2 stays in
    // [1/4, 4] even for differences that would overflow when squared.
    int exponent = ilogb(size) + 1;
    x = ldexp(x, int2(-exponent));
    y = ldexp(y, int2(-exponent));

#include "ellipse.metal"
    float limitedArea = max(area, major2 / limit);
    float minor2 = (limitedArea * limitedArea) / major2;
    // Reduce the ratio for subtexel minor lengths, but retain negative
    // LOD for a subsequent positive bias. The tap pattern is an
    // approximation: equal subintervals centered along the major axis.
    // Above exponent 5 even the smallest major length already spans the
    // maximum 16 taps. Do not overflow just to compare it with the ratio.
    float span = ldexp(sqrt(major2), min(exponent, 5));
    float ratio = clamp(min(major2 / limitedArea, span), 1.0f, limit);
    return {0.5f * log2(minor2) + float(exponent),
            ldexp(axis / extent, int2(exponent)), uint(ceil(ratio))};
}

template<typename Fetch>
inline auto pf_filter_line(PFFootprint footprint, float2 uv, float mip, Fetch fetch) {
    if (footprint.taps == 1u) return fetch(uv, mip);
    float2 step = footprint.span / float(footprint.taps);
    float center = 0.5f * float(footprint.taps - 1u);
    auto result = fetch(uv - center * step, mip);
    for (uint i = 1u; i < footprint.taps; ++i) {
        auto value = fetch(uv + (float(i) - center) * step, mip);
        result = pf_weighted(result, value, 1.0f / float(i + 1u));
    }
    return result;
}

// §7.18.13 allows trilinear cube filtering. For an anisotropic sampler
// avoid calculate_unclamped_lod (which may return its minor-axis LOD).
// Project both derivatives onto the selected face. Signs and swizzles
// cancel in the length. D3D breaks ties Z, Y, X.
inline float pf_cube_lod(float3 p, float3 dx, float3 dy, float width) {
    float3 a = abs(p);
    uint k = a.z >= max(a.x, a.y) ? 2u : (a.y >= a.x ? 1u : 0u);
    float3 q = p / p[k];
    dx = (dx - q * dx[k]) / a[k];
    dy = (dy - q * dy[k]) / a[k];
    dx[k] = dy[k] = 0.0f;
    return pf_isotropic_lod(dx * (0.5f * width), dy * (0.5f * width));
}

// R11G11B10 keeps its two mapped color masks. A half image instead
// carries four selectors (zero, one, R, G, B, A), with missing channels
// already resolved by the view. Code zero is also the empty interval.
inline float4 pf_mapped_color(uint image, uint code) {
    if ((image & 255u) == 26u) {
        uint mask = image >> (code == 1u ? 12 : 8);
        return float4((uint4(mask) >> uint4(0, 1, 2, 3)) & 1u);
    }
    uint4 channels = (uint4(image) >> uint4(8, 11, 14, 17)) & 7u;
    bool opaque = code != 0u && (code & 1u) == 0u;
    uint ones = 2u | (code == 1u ? 60u : opaque ? 32u : 0u);
    uint signs = ((code >> 1) - uint(opaque)) << 2;
    uint4 bits = ((uint4(ones) >> channels) & 1u) * 0x3f800000u;
    return as_type<float4>(bits | ((uint4(signs) >> channels) << 31));
}

inline uint pf_read_limits(uint word) {
    return (word >> 24) == 0x4eu ? (word & 0xff0000u) << 8 : word;
}

// Integer reads bypass hardware sampler clamps. Keep their original
// endpoints, choose min vs mag on the clamped LOD (even on a single-level
// view), then limit the chosen levels to the actual view. The instruction
// minimum can make the interval empty (§5.9.4.5.4).
template<class Fetch, class Empty>
inline float4 pf_packed_filter(ulong spatial, uint word, uint image, float last,
                               float floor_lod, float lod, bool has_min, float minimum,
#if defined(PF_LIVE_SAMPLER)
                               Fetch fetch, Empty empty, bool live = false) {
    bool linear;
    float l;
    uint mode;
    // The input already includes the sampler bias. A compact linear mip
    // range starting at zero can intersect the view before clamping the
    // request. A [0, 0] nearest interval also has no fractional part.
    // Preserve pf_min's choice of the upper endpoint for a NaN request.
    if (live && !has_min && as_type<uint>(floor_lod) == 0u &&
        (image & 255u) == 26u && (uint(spatial) & 3u) == 1u &&
        ((word & 0xff000fffu) == 0xa1000000u || word == 0xa3000000u)) {
        float upper = min(last, float((word >> 12) & 4095u) / 64.0f);
        l = pf_max(0.0f, pf_min(upper, lod));
        mode = 0xa1u;
        linear = true;
    } else {
    bool exact = (word >> 24) == 0x4eu;
    mode = exact ? ((word >> 16) & 255u) : word >> 24;
#else
                               Fetch fetch, Empty empty) {
    bool exact = (word >> 24) == 0x4eu;
    uint mode = exact ? ((word >> 16) & 255u) : word >> 24;
#endif
    float lo = exact ? as_type<float>(uint(spatial >> 16)) : float(word & 4095u) / 64.0f;
    float hi = exact ? as_type<float>((word << 16) | uint(spatial >> 48))
                     : float((word >> 12) & 4095u) / 64.0f;
    if (floor_lod > 0.0f) lo = max(lo, floor_lod);
    if (has_min) {
        lo = pf_max(lo, minimum);
        if (lo > min(hi, last)) return empty();
    }
    float clamped = pf_max(lo, pf_min(hi, lod));
    uint filter = uint(spatial) & 3u;
#if defined(PF_LIVE_SAMPLER)
    linear = filter == 1u || filter == (clamped <= 0.0f ? 2u : 3u);
    l = clamp(clamped, 0.0f, last);
    }
    float4 border = pf_mapped_color(image, uint(spatial >> 11) & 31u);
#else
    bool linear = filter == 1u || filter == (clamped <= 0.0f ? 2u : 3u);
    float4 border = pf_mapped_color(image, uint(spatial >> 11) & 31u);
    float l = clamp(clamped, 0.0f, last);
#endif
    uint m = uint(floor(l));
    float f = l - float(m);
    if (mode == 0xa3u) {
        m += uint(f >= 0.5f);
        f = 0.0f;
    }
    float4 result;
    for (uint i = 0; i <= uint(f != 0.0f); ++i) {
        float4 t = fetch(m + i, linear, border);
        result = i == 0 ? t : pf_weighted(result, t, f);
    }
    return result;
}
