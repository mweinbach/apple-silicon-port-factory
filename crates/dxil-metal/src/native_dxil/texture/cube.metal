#if defined(PF_CUBE_CACHE)

template<class Fetch>
inline float4 pf_cube_cached(uint face, float2 uv, int side, bool linear, Fetch fetch) {
#else

// D3D11.3 §§7.18.12–13, 7.18.16.2–3. On Apple9 a hardware linear
// sample of a narrow float format can round a half-weight sum to half precision.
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

#if defined(PF_RGB_WORDS)
template<class Sum = PFPlaneSum, class Fetch>
#else
template<class Fetch>
#endif
inline float4 pf_cube_spatial(uint face, float2 uv, int side, bool linear, Fetch fetch) {
#endif
    // Snap to 8 fractional texel bits before choosing the four neighbors.
    float2 p = fma(uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    // §3.2.4.1 converts a NaN scaled coordinate to fixed zero. This
    // also keeps 0/0 and infinity/infinity out of the integer conversion.
    p = select(p, float2(0.0f), isnan(p));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    if (!linear) {
        int2 point = clamp(int2(floor(p + 0.5f)), int2(0), int2(side - 1));
        return fetch(uint2(point), face);
    }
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
#if defined(PF_CUBE_CACHE)
    // An absent neighbor contributes no vote and causes no texture access.
    float4 tap0 = fetch(uint2(home), face);
    float4 tap1 = tap0, tap2 = tap0, tap3 = tap0;
#else
#if defined(PF_RGB_WORDS)
    Sum sum = {};
#else
    PFPlaneSum sum = {};
#endif
    pf_packed_add(sum, fetch(uint2(home), face), scale * near.x * near.y + extra);
#endif

    // Crossing an edge rotates the diagonal. Never read a zero-weight
    // neighbor, which might contain an infinity or NaN.
    int3 diagonal(home + 1, face);
    if (f.x != 0u) {
        int3 b(home + int2(1, 0), face);
        if (x) b = pf_cube_edge(pf_cube_edges[face][left ? 0 : 1], home.y, last, diagonal);
#if defined(PF_CUBE_CACHE)
        tap1 = fetch(uint2(b.xy), uint(b.z));
#else
        pf_packed_add(sum, fetch(uint2(b.xy), uint(b.z)), scale * f.x * near.y + extra);
#endif
    }
    if (f.y != 0u) {
        int3 c(home + int2(0, 1), face);
        if (y) c = pf_cube_edge(pf_cube_edges[face][top ? 2 : 3], home.x, last, diagonal);
#if defined(PF_CUBE_CACHE)
        tap2 = fetch(uint2(c.xy), uint(c.z));
#else
        pf_packed_add(sum, fetch(uint2(c.xy), uint(c.z)), scale * near.x * f.y + extra);
#endif
    }
#if defined(PF_CUBE_CACHE)
    if (!corner && diagonal_weight != 0u) {
        tap3 = fetch(uint2(diagonal.xy), uint(diagonal.z));
    }
    // Bit comparison preserves mixed zero signs. Exceptional values still
    // use the accumulator's infinity flags and canonical NaN handling.
    uint4 bits = as_type<uint4>(tap0);
    uint4 diff = (bits ^ as_type<uint4>(tap1)) | (bits ^ as_type<uint4>(tap2)) | (bits ^ as_type<uint4>(tap3));
    if (all(diff == 0u) && all(isfinite(tap0))) return tap0;
    PFPlaneSum sum = {};
    pf_packed_add(sum, tap0, scale * near.x * near.y + extra);
    if (f.x != 0u) pf_packed_add(sum, tap1, scale * f.x * near.y + extra);
    if (f.y != 0u) pf_packed_add(sum, tap2, scale * near.x * f.y + extra);
    if (corner) return pf_packed_thirds(sum);
    if (diagonal_weight != 0u) pf_packed_add(sum, tap3, diagonal_weight);
#else
    if (corner) return pf_packed_thirds(sum);
    if (diagonal_weight != 0u) {
        pf_packed_add(sum, fetch(uint2(diagonal.xy), uint(diagonal.z)), diagonal_weight);
    }
#endif
    return pf_packed_result(sum);
}
#if defined(PF_CUBE_CACHE)
#else

struct PFCube { uint face; float2 uv; };
inline PFCube pf_cube_project(float3 ray) {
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
    return {face, float2(u, v) / abs(major)};
}
#endif
