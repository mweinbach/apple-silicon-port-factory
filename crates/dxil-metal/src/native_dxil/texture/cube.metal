
// D3D11.3 §§7.18.12–13, 7.18.16.2. On Apple9 a hardware linear
// sample of RG11B10Float can round a half-weight sum to half precision.
// Read the unchanged view at integer centers and filter in float.

// Face order is +X, -X, +Y, -Y, +Z, -Z. Each row gives the neighbors
// across left, right, top and bottom. Each entry describes the neighbor
// face, the fixed axis (0 = x, 1 = y), whether it is high, and whether the
// along-edge index runs backwards. This also works for odd and unit sides.
// Linked stages share this header even when none instantiates the cube filter.
[[maybe_unused]] static constant uchar4 pf_cube_edges[6][4] = {
    {{4,0,1,0}, {5,0,0,0}, {2,0,1,1}, {3,0,1,0}},
    {{5,0,1,0}, {4,0,0,0}, {2,0,0,0}, {3,0,0,1}},
    {{1,1,0,0}, {0,1,0,1}, {5,1,0,1}, {4,1,0,0}},
    {{1,1,1,1}, {0,1,1,0}, {4,1,1,0}, {5,1,1,1}},
    {{1,0,1,0}, {0,0,0,0}, {2,1,1,0}, {3,1,0,0}},
    {{0,0,1,0}, {1,0,0,0}, {2,1,0,1}, {3,1,1,1}}
};

inline int3 pf_cube_edge(uchar4 edge, int along, int last, thread int3& next) {
    int fixed = edge.z ? last : 0;
    int start = edge.w ? last - along : along;
    int step = edge.w ? -1 : 1;
    int3 p = int3(edge.y ? int2(start, fixed) : int2(fixed, start), edge.x);
    next = p + (edge.y ? int3(step, 0, 0) : int3(0, step, 0));
    return p;
}

inline float4 pf_cube_blend(float4 a, float4 b, float f) {
    // Exclude zero-weight nonfinite texels, including at mip endpoints.
    if (f == 0.0f) return a;
    if (f == 1.0f) return b;
    return pf_weighted(a, b, f);
}

template<class Fetch>
inline float4 pf_cube_spatial(uint face, float2 uv, int side, Fetch fetch) {
    // Snap to 8 fractional texel bits before choosing the four neighbors.
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    // §3.2.4.1 converts a NaN scaled coordinate to fixed zero. This
    // also keeps 0/0 and infinity/infinity out of the integer conversion.
    p = select(p, float2(0.0f), isnan(p));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    int2 xy = int2(floor(p));
    float2 f = p - float2(xy);

    int last = side - 1;
    bool x = xy.x < 0 || xy.x >= last;
    bool y = xy.y < 0 || xy.y >= last;
    int2 home = clamp(xy, int2(0), int2(last));
    float4 a = fetch(uint2(home), face);

    // Use the primary-face tap as the origin. Interior reads advance by
    // one column or row. Crossing an edge also rotates the diagonal.
    int3 right(home + int2(1, 0), face);
    int3 down(home + int2(0, 1), face);
    int3 diagonal(home + 1, face);
    bool left = xy.x < 0;
    bool top = xy.y < 0;
    if (x) right = pf_cube_edge(pf_cube_edges[face][left ? 0 : 1], home.y, last, diagonal);
    float4 b = fetch(uint2(right.xy), uint(right.z));
    if (y) down = pf_cube_edge(pf_cube_edges[face][top ? 2 : 3], home.x, last, diagonal);
    float4 c = fetch(uint2(down.xy), uint(down.z));

    // At a corner the next along-edge position is unused. Share its
    // weight by thirds in primary, X neighbor, Y neighbor order.
    float4 d = x && y ? ((a + b) + c) / 3.0f : fetch(uint2(diagonal.xy), uint(diagonal.z));

    // Put left and top neighbors first without complementing a weight.
    float4 u = pf_cube_blend(left ? b : a, left ? a : b, f.x);
    float4 v = pf_cube_blend(left ? d : c, left ? c : d, f.x);
    return pf_cube_blend(top ? v : u, top ? u : v, f.y);
}

template<class Width, class Read>
inline float4 pf_cube_filter(float3 ray, uint limits, float lo, float hi, float lod,
                             Width width, Read read_texel) {
    // Ignore unordered magnitudes and break ties Z, Y, X. Select minor
    // components directly so an unrelated infinity cannot contaminate UV.
    float3 a = select(abs(ray), float3(-1.0f), isnan(ray));
    uint axis = a.z >= max(a.x, a.y) ? 2u : (a.y >= a.x ? 1u : 0u);
    float major = axis == 2u ? ray.z : (axis == 1u ? ray.y : ray.x);
    bool negative = major < 0.0f;
    uint face = 2u * axis + uint(negative);
    float u = axis == 0u ? (negative ? ray.z : -ray.z)
                          : (axis == 2u && negative ? -ray.x : ray.x);
    float v = axis == 1u ? (negative ? -ray.z : ray.z) : -ray.y;
    float2 uv = float2(u, v) / abs(major);
    auto level_color = [&](uint m) {
        return pf_cube_spatial(face, uv, int(width(m)), [&](uint2 p, uint f) {
            return read_texel(p, f, m);
        });
    };
    // Integer reads bypass physical sampler clamps. Apply the whole
    // effective interval once, then use the actual adjacent mip levels.
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    uint base = uint(floor(l));
    float f = l - float(base);
    if ((limits >> 24) == 0xa3u) return level_color(base + uint(f >= 0.5f));
    float4 color = level_color(base);
    if (f == 0.0f) return color;
    return pf_cube_blend(color, level_color(base + 1u), f);
}
