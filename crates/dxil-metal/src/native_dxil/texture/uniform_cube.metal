// Match pf_cube_spatial's snapped footprint. Leave seams, corners and
// collapsed axes to it: even an unused neighbor may contain a NaN.
template<class Fetch>
inline bool pf_uniform_cube(PFCube cube, float3 ray, int side, Fetch fetch, thread float4& color) {
    if (!all(isfinite(ray)) || max(max(abs(ray.x), abs(ray.y)), abs(ray.z)) < 0x1p-120f)
        return false;
    float2 p = fma(cube.uv, float2(0.5f * side), float2(0.5f * (side - 1)));
    p = rint(p * 256.0f) * (1.0f / 256.0f);
    if (!(all(p >= 0.0f) && all(p < float(side - 1)))) return false;
    uint2 xy = uint2(p);
    if (any(p == float2(xy))) return false;

    // Positive weights sum to 65536. The exact half accumulator returns
    // the input even for -0, but only if all zero signs also agree.
    color = fetch(xy, cube.face);
    uint4 bits = as_type<uint4>(color);
    uint4 d = bits ^ as_type<uint4>(fetch(xy + uint2(1, 0), cube.face));
    d |= bits ^ as_type<uint4>(fetch(xy + uint2(0, 1), cube.face));
    d |= bits ^ as_type<uint4>(fetch(xy + 1u, cube.face));
    return all(d == 0u) && all(isfinite(color));
}
