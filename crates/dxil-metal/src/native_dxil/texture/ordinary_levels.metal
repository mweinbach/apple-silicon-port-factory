// Ordinary explicit LOD only. No instruction minimum and the original
// call has a literal zero view floor. Preserve the already biased request.
template<class Fetch>
inline float4 pf_ordinary_levels(ulong spatial, uint word, uint image,
                                 float last, float lod, Fetch fetch) {
    bool exact = (word >> 24) == 0x4eu;
    uint mode = select(word >> 24, (word >> 16) & 255u, exact);
    uint2 indices = uint2(word, word >> 12) & 4095u;
    uint2 raw = uint2(uint(spatial >> 16), (word << 16) | uint(spatial >> 48));
    float2 bounds = select(float2(indices) * 0x1p-6f, as_type<float2>(raw), bool2(exact));
    // Both authenticated endpoints are finite. A NaN request selects
    // the high endpoint. Ties select the request, then the low endpoint.
    float upper = select(bounds.y, lod, lod <= bounds.y);
    float clamped = select(bounds.x, upper, upper > bounds.x);
    uint filter = uint(spatial) & 3u;
    bool linear = (filter == 1u) | (filter == select(3u, 2u, clamped <= 0.0f));
    float4 border = pf_mapped_color(image, uint(spatial >> 11) & 31u);
    float l = clamp(clamped, 0.0f, last);
    // The bounded level is in [0, 31]. Unsigned conversion truncates.
    uint m = uint(l);
    float f = l - float(m);
    bool nearest = mode == 0xa3u;
    m += uint(nearest & (f >= 0.5f));
    f = select(f, 0.0f, nearest);
    float4 result;
    for (uint i = 0; i <= uint(f != 0.0f); ++i) {
        float4 t = fetch(m + i, linear, border);
        result = i == 0 ? t : pf_weighted(result, t, f);
    }
    return result;
}
