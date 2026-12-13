// Transport each positive-weight packed tap with a hardware point sample.
// The sampler does no spatial or mip interpolation. Keep the same
// fixed-point grid, three-way corner split and exact sum as pf_cube_spatial.
// Coordinates are unnormalized directions from the center of the cube.
// At the selected mip every component is an integer in [-N, N]. The
// unique major has magnitude N and each minor is 2*i+1-N. Ratios are
// exact dyadics for the supported widths, including N = 1.
inline float3 pf_center_dir(uint face, float major, float u, float v) {
    float s = (face & 1u) != 0u ? -1.0f : 1.0f;
    float3 a = float3(s * major, -v, -s * u);
    float3 b = float3(u, s * major, s * v);
    float3 c = float3(s * u, -v, s * major);
    return select(select(a, b, bool3((face >> 1) == 1u)), c, bool3(face >= 4u));
}

inline bool pf_center_supported(ulong meta, bool linear, uint side) {
    // Check the live, authenticated packed cube marker and a zero view
    // LOD floor. The width belongs to the selected view-relative mip.
    return (meta == (26ul << 32)) & linear & ((side - 1u) < 1024u)
        & ((side & (side - 1u)) == 0u);
}

template<class Sum>
inline float4 pf_center_filter(texturecube<float, access::sample> tex, uint m,
                               uint face, float2 uv, int side) {
    constexpr sampler point(coord::normalized, address::clamp_to_edge,
                            filter::nearest, mip_filter::nearest);
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    p = select(p, float2(0.0f), isnan(p));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    int2 xy = int2(floor(p));
    uint2 f = uint2((p - float2(xy)) * 256.0f);
    int2 home = clamp(xy, int2(0), int2(side - 1));
    bool2 low = xy < 0;
    bool2 edge = low | (xy >= (side - 1));
    f = select(f, 256u - f, low);
    uint2 near = 256u - f;
    uint diagonal_weight = f.x * f.y;
    bool corner = all(edge);
    uint scale = corner ? 3u : 1u;
    uint extra = corner ? diagonal_weight : 0u;

    // The edge tap's crossing minor becomes the adjacent face's major.
    // Reduce the old major by 1 to land exactly at that face's first
    // or last texel. Its other minor remains the along-edge center.
    float n = float(side);
    float2 a = float2(home) * 2.0f + (1.0f - n);
    float2 b = select(a + 2.0f, select(float2(n), float2(-n), low), edge);
    auto read_center = [&](float d, float u, float v) {
        return tex.sample(point, pf_center_dir(face, d, u, v), level(float(m)));
    };
    Sum sum = {};
    pf_packed_add(sum, read_center(n, a.x, a.y), scale * near.x * near.y + extra);
    if (f.x != 0u)
        pf_packed_add(sum, read_center(n - float(edge.x), b.x, a.y), scale * f.x * near.y + extra);
    if (f.y != 0u)
        pf_packed_add(sum, read_center(n - float(edge.y), a.x, b.y), scale * near.x * f.y + extra);
    if (corner) return pf_packed_thirds(sum);
    if (diagonal_weight != 0u)
        pf_packed_add(sum, read_center(n - float(any(edge)), b.x, b.y), diagonal_weight);
    return pf_packed_result(sum);
}
