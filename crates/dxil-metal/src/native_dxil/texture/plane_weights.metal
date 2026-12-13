// A snapped planar sample over either signed half, shared exponent
// or R11G11B10. All paths read exactly the active, mapped texels.
// The single-tap case preserves the view's NaN payload and zero sign.
template<class Tap>
inline float4 pf_plane_weights(uint x, uint y, bool rgb, Tap tap) {
    float4 a = tap(0u, 0u);
    if ((x | y) == 0u) return a;
    float4 b = x ? tap(1u, 0u) : a;
    float4 c = y ? tap(0u, 1u) : a;
    float4 d = x && y ? tap(1u, 1u) : a;

    // All active magnitudes are multiples of 2^(e - 127 - p), where
    // p is 6 for DXGI 26 and 10 for the general accumulator. Zero
    // belongs to every lattice. Rotate zero past the largest magnitude
    // when finding the least positive one. Reject active infinities and
    // NaNs before doing any floating point arithmetic.
    uint4 ma = as_type<uint4>(abs(a)), mb = as_type<uint4>(abs(b));
    uint4 mc = as_type<uint4>(abs(c)), md = as_type<uint4>(abs(d));
    uint4 least = min(min(ma - 1u, mb - 1u), min(mc - 1u, md - 1u)) + 1u;
    uint4 e = max(least >> 23, 113u);
    uint4 high = max(max(ma, mb), max(mc, md)) >> 23;
    // Unsigned values and their differences fit in 16 bits. Signed
    // values get 15 magnitude bits, reserving one more for a difference
    // across zero. The first interpolation needs at most eight more
    // bits. Both rows and their difference are exact in binary32.
    if (all(high <= min(e + (rgb ? 9u : 4u), 142u))) {
        float4 fx(float(x) * 0x1p-8f);
        float4 fy(float(y) * 0x1p-8f);
        float4 u = fma(b - a, fx, a);
        float4 v = fma(d - c, fx, c);
        float4 value = fma(v - u, fy, u);
        // Exact cancellation gives +0. Restore -0 only for all -0.
        // When all signs are negative a nonzero result already has
        // its sign bit set. Inactive lanes reuse the first active value.
        uint4 sign = as_type<uint4>(a) & as_type<uint4>(b)
                   & as_type<uint4>(c) & as_type<uint4>(d) & 0x80000000u;
        return as_type<float4>(as_type<uint4>(value) | sign);
    }
    PFPlaneSum sum = {};
    pf_packed_add(sum, a, (256u - x) * (256u - y));
    if (x) pf_packed_add(sum, b, x * (256u - y));
    if (y) pf_packed_add(sum, c, (256u - x) * y);
    if (x && y) pf_packed_add(sum, d, x * y);
    return pf_packed_result(sum);
}

template<class Read>
inline float4 pf_plane_spatial(float3 uv, int3 extent, int3 offset, uint state,
                               bool linear, float4 border, Read read_texel, bool rgb) {
    PFAxis x = pf_axis(uv.x, extent.x, offset.x, state >> 2, linear);
    PFAxis y = pf_axis(uv.y, extent.y, offset.y, state >> 5, linear);
    auto tap = [&](uint i, uint j) {
        int2 p(x.p[i], y.p[j]);
        return any(p < 0) ? border : read_texel(uint3(uint2(p), 0u));
    };
    return pf_plane_weights(x.f, y.f, rgb, tap);
}
