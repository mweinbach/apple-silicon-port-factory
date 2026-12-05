// D3D11.3 §§3.2.4.1, 7.18.5–11 and 7.18.16. Apple9 can round
// RG11B10Float spatial samples at half precision. Read the actual mapped
// view and do every spatial and mip blend in float. Never fetch an unused
// neighbor, including at exact mip and texel centers.
inline float4 pf_mapped_color(uint mask) {
    return float4((uint4(mask) >> uint4(0, 1, 2, 3)) & 1u);
}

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

struct PFAxis { int2 p; float f; };
inline PFAxis pf_axis(float u, int n, int offset, uint encoded, bool linear) {
    uint mode = (encoded & 7u) ^ 3u;
    int fixed = pf_fixed_texel(u, n, mode, linear);
    int i = (fixed >> 8) + offset;
    float f = linear ? float(fixed & 255) * (1.0f / 256.0f) : 0.0f;
    int a = pf_address(i, n, mode);
    int b = f == 0.0f ? a : pf_address(i + 1, n, mode);
    return {int2(a, b), a == b ? 0.0f : f};
}

template<class Read>
inline float4 pf_packed_spatial(float3 uv, int3 extent, int3 offset, uint axes,
                                uint state, bool linear, float4 border, Read read_texel) {
    PFAxis x = pf_axis(uv.x, extent.x, offset.x, state >> 2, linear);
    PFAxis y = axes >= 2u ? pf_axis(uv.y, extent.y, offset.y, state >> 5, linear)
                          : PFAxis{int2(0), 0.0f};
    PFAxis z = axes == 3u ? pf_axis(uv.z, extent.z, offset.z, state >> 8, linear)
                          : PFAxis{int2(0), 0.0f};
    float4 volume;
    for (uint k = 0; k <= uint(z.f != 0.0f); ++k) {
        float4 plane;
        for (uint j = 0; j <= uint(y.f != 0.0f); ++j) {
            float4 row;
            for (uint i = 0; i <= uint(x.f != 0.0f); ++i) {
                int3 p(x.p[i], y.p[j], z.p[k]);
                float4 t = any(p < 0) ? border : read_texel(uint3(p));
                row = i == 0 ? t : pf_weighted(row, t, x.f);
            }
            plane = j == 0 ? row : pf_weighted(plane, row, y.f);
        }
        volume = k == 0 ? plane : pf_weighted(volume, plane, z.f);
    }
    return volume;
}

// Integer reads bypass hardware sampler clamps. Keep their original
// endpoints, choose min vs mag on the clamped LOD (even on a single-level
// view), then limit the chosen levels to the actual view. The instruction
// minimum can make the interval empty (§5.9.4.5.4).
template<class Fetch>
inline float4 pf_packed_filter(ulong spatial, uint word, uint image, float last,
                               float floor_lod, float lod, bool has_min, float minimum,
                               Fetch fetch) {
    bool exact = (word >> 24) == 0x4eu;
    uint mode = exact ? ((word >> 16) & 255u) : word >> 24;
    float lo = exact ? as_type<float>(uint(spatial >> 16)) : float(word & 4095u) / 64.0f;
    float hi = exact ? as_type<float>((word << 16) | uint(spatial >> 48))
                     : float((word >> 12) & 4095u) / 64.0f;
    if (floor_lod > 0.0f) lo = max(lo, floor_lod);
    if (has_min) {
        lo = pf_max(lo, minimum);
        if (lo > min(hi, last)) return pf_mapped_color(image >> 8);
    }
    float clamped = pf_max(lo, pf_min(hi, lod));
    uint filter = uint(spatial) & 3u;
    bool linear = filter == 1u || filter == (clamped <= 0.0f ? 2u : 3u);
    float4 border = pf_mapped_color(image >> ((spatial & 2048ul) ? 12 : 8));
    float l = clamp(clamped, 0.0f, last);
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
