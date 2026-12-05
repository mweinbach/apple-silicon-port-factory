// See native_dxil::sampler for the checked metadata. A zero word can only
// enter this path for a separately proved full-range linear sampler.
inline float pf_last_lod(uint limits, float last) {
    return limits == 0u ? last : min(last, float((limits >> 12) & 4095u) / 64.0f);
}

// Keep a finite blend in the range of its inputs, including a constant
// texture. Comparisons leave a NaN result alone. Avoid a difference of
// potentially opposite, near-maximum floats.
template<typename T>
inline T pf_weighted(T a, T b, float f) {
    T value = a * (1.0f - f) + b * f;
    value = select(value, min(a, b), value < min(a, b));
    return select(value, max(a, b), value > max(a, b));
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

inline PFFootprint pf_footprint(uint limits, float2 extent, float2 dx, float2 dy) {
    float2 x = dx * extent, y = dy * extent;
    uint mode = limits >> 24;
    if (mode < 0xb2u || !all(isfinite(x)) || !all(isfinite(y))) {
        // Isotropic approximation using the longer spatial difference.
        // Skip the ellipse transform for nonfinite derivatives. In
        // particular never turn a nonfinite ratio into a loop count.
        return {log2(pf_max(length(x), length(y))), float2(0), 1u};
    }
    float limit = float(mode - 0xb0u);
    float2 largest = max(abs(x), abs(y));
    float scale = max(largest.x, largest.y);
    if (scale == 0.0f) return {-INFINITY, float2(0), 1u};
    x /= scale;
    y /= scale;

    // The principal direction is the major eigenvector of J J^T.
    // Work at unit scale to keep the discriminant in range. For zero,
    // parallel or perpendicular vectors use the original longer vector.
    float area = abs(x.x * y.y - x.y * y.x);
    float2 axis = dot(x, x) > dot(y, y) ? x : y;
    if (area != 0.0f && dot(x, y) != 0.0f) {
        float2 u = float2(x.x, y.x), v = float2(x.y, y.y);
        float a = dot(u, u), c = dot(v, v), b = 2.0f * dot(u, v);
        float d = length(float2(a - c, b));
        if (d != 0.0f) {
            float2 direction = a >= c ? float2(d + (a - c), b) : float2(b, d + (c - a));
            axis = normalize(direction) * sqrt(0.5f * (a + c + d));
        }
    }
    float major = length(axis);
    float minor = max(area / major, major / limit);
    // Reduce the ratio for subtexel minor lengths, but retain negative
    // LOD for a subsequent positive bias. The tap pattern is an
    // approximation: equal subintervals centered along the major axis.
    float ratio = clamp(min(major / minor, major * scale), 1.0f, limit);
    return {log2(minor * scale), axis * scale / extent, uint(ceil(ratio))};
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
    return log2((0.5f * width / a[k]) *
                pf_max(length(dx - q * dx[k]), length(dy - q * dy[k])));
}
