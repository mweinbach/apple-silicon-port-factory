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
    value = select(value, a, a == b);
    value = select(value, min(a, b), value < min(a, b));
    return select(value, max(a, b), value > max(a, b));
}

// D3D11.3 §7.18.16.3 requires monotone bilinear ramps. Rounding
// horizontal rows separately can reverse a ramp when their slopes
// cancel. For RG11B10_FLOAT, all finite mapped components (including
// border and swizzle constants) are multiples of 2^-20 below 2^16.
// Thus the exact numerator fits ulong for integer weights totaling
// less than 2^28. Only round the completed spatial sum to float.
struct PFPackedSum {
    ulong4 units;
    uint4 peak;
};

// Call only for positive weights. Skipping zero-weight reads is one
// permitted choice for NaNs (§7.18.16.2). All finite inputs are
// nonnegative. Ordering unsigned magnitudes makes any contributing
// NaN win over positive infinity, independently in each mapped lane.
inline void pf_packed_add(thread PFPackedSum& sum, float4 texel, uint weight) {
    uint4 bits = as_type<uint4>(texel) & 0x7fffffffu;
    sum.peak = max(sum.peak, bits);
    float4 finite = select(texel, float4(0), bits >= 0x7f800000u);
    sum.units += ulong4(finite * 0x1p20f) * ulong(weight);
}

inline float4 pf_packed_finish(PFPackedSum sum, float4 finite) {
    return select(finite, as_type<float4>(sum.peak), sum.peak >= 0x7f800000u);
}

// MSL §2.23 converts integers to float with ties to even. The
// remaining scale is an exact power of two, including for thirds.
inline float4 pf_packed_result(PFPackedSum sum, float scale) {
    return pf_packed_finish(sum, static_cast<float4>(sum.units) * scale);
}

// A cube corner distributes the missing tap among three real texels.
// Their integer weights total 3 * 2^16. Normalize small numerators so
// every nonzero quotient has at least 31 significant bit positions.
// Its low bit lies below the float halfway bit. OR the remainder into
// that sticky bit so a value just above a tie rounds the right way.
inline float4 pf_packed_thirds(PFPackedSum sum) {
    bool4 small = sum.units < (1ul << 32);
    ulong4 n = select(sum.units, sum.units << 32, small);
    // Avoid a 64-bit divide on Apple GPUs. Since 2^32 = 3 * 0x55555555 + 1,
    // the two word remainders contribute at most one carry. The low
    // quotient fits uint even for a high remainder of two and low UINT_MAX.
    uint4 hi = uint4(n >> 32);
    uint4 lo = uint4(n);
    uint4 rem = hi % 3u + lo % 3u;
    uint4 low = lo / 3u + (hi % 3u) * 0x55555555u + rem / 3u;
    ulong4 q = (ulong4(hi / 3u) << 32) | ulong4(low | uint4(rem % 3u != 0u));
    float4 scale = select(float4(0x1p-36f), float4(0x1p-68f), small);
    return pf_packed_finish(sum, static_cast<float4>(q) * scale);
}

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

    // The principal direction is the major eigenvector of J J^T.
    // For zero, parallel or perpendicular vectors use the longer input.
    float area = abs(x.x * y.y - x.y * y.x);
    float xx = dot(x, x), yy = dot(y, y);
    float2 axis = xx > yy ? x : y;
    float major2 = max(xx, yy);
    if (area != 0.0f && dot(x, y) != 0.0f) {
        float2 u = float2(x.x, y.x), v = float2(x.y, y.y);
        float a = dot(u, u), c = dot(v, v), b = 2.0f * dot(u, v);
        float d = length(float2(a - c, b));
        if (d != 0.0f) {
            float2 direction = a >= c ? float2(d + (a - c), b) : float2(b, d + (c - a));
            major2 = 0.5f * (a + c + d);
            axis = normalize(direction / d) * sqrt(major2);
        }
    }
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
