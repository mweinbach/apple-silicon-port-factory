
// D3D11.3 §§7.18.12–13, 7.18.16.2–3. On Apple9 a hardware linear
// sample of RG11B10Float can round a half-weight sum to half precision.
// Separately rounding the rows to float can still break monotonicity.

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
    uint2 f = uint2((p - float2(xy)) * 256.0f);

    int last = side - 1;
    bool x = xy.x < 0 || xy.x >= last;
    bool y = xy.y < 0 || xy.y >= last;
    int2 home = clamp(xy, int2(0), int2(last));
    bool left = xy.x < 0;
    bool top = xy.y < 0;

    // Measure both distances from the tap on the primary face. A
    // left/top crossing extends at most half a texel, so f stays below
    // 256 on both axes and the primary tap always has positive weight.
    f = select(f, 256u - f, xy < 0);
    uint2 near = 256u - f;
    uint diagonal_weight = f.x * f.y;
    bool corner = x && y;
    // Keep the missing corner tap's thirds exact. With a common
    // denominator 3 * 65536 each real tap gets 3*w + w_missing.
    uint scale = corner ? 3u : 1u;
    uint extra = corner ? diagonal_weight : 0u;
    PFPackedSum sum = {};
    pf_packed_add(sum, fetch(uint2(home), face), scale * near.x * near.y + extra);

    // Crossing an edge rotates the diagonal. Never read a zero-weight
    // neighbor, which might contain an infinity or NaN.
    int3 diagonal(home + 1, face);
    if (f.x != 0u) {
        int3 b(home + int2(1, 0), face);
        if (x) b = pf_cube_edge(pf_cube_edges[face][left ? 0 : 1], home.y, last, diagonal);
        pf_packed_add(sum, fetch(uint2(b.xy), uint(b.z)), scale * f.x * near.y + extra);
    }
    if (f.y != 0u) {
        int3 c(home + int2(0, 1), face);
        if (y) c = pf_cube_edge(pf_cube_edges[face][top ? 2 : 3], home.x, last, diagonal);
        pf_packed_add(sum, fetch(uint2(c.xy), uint(c.z)), scale * near.x * f.y + extra);
    }
    if (corner) return pf_packed_thirds(sum);
    if (diagonal_weight != 0u) {
        pf_packed_add(sum, fetch(uint2(diagonal.xy), uint(diagonal.z)), diagonal_weight);
    }
    return pf_packed_result(sum, 0x1p-36f);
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
