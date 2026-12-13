// Non-array float texture3d, explicit selected mip, zero texel offset and
// authenticated packed RGB only. The original mip selector, bias, view,
// sampler and null checks run before this helper.
inline float4 pf_dense_volume(texture3d<float, access::sample> tex, uint m,
                              float3 uv, int3 n, uint state, bool linear, float4 border) {
    float4 t000, t100, t010, t110, t001, t101, t011, t111;
    PFAxis x, y, z;
    // Same single fused RN-even as pf_axis for linear clamp. Express
    // the half-texel subtraction as unsigned wrap so a negative lower
    // coordinate cannot pass the upper bound. No conversion of a NaN
    // to an integer is needed. Reject it before issuing any read.
    float3 grid = fma(saturate(uv), float3(n) * 256.0f, float3(8388608.0f));
    uint3 fixed = as_type<uint3>(grid) - 0x4b000080u;
    uint3 fraction = fixed & 255u;
    uint3 last = uint3(n) - 1u;
    bool dense = ((state & 2047u) == 1u) & linear &
        all((last < 16384u) & (fixed < (last << 8u)) & (fraction != 0u) & !isnan(uv));
    if (dense) {
        int3 p = int3(fixed >> 8u);
        x = PFAxis{int2(p.x, p.x + 1), fraction.x};
        y = PFAxis{int2(p.y, p.y + 1), fraction.y};
        z = PFAxis{int2(p.z, p.z + 1), fraction.z};
#if defined(PF_VOLUME_OFFSETS)
        constexpr sampler point(address::clamp_to_edge, filter::nearest, mip_filter::nearest);
        t000 = tex.read(point, p, int3(0, 0, 0), m);
        t100 = tex.read(point, p, int3(1, 0, 0), m);
        t010 = tex.read(point, p, int3(0, 1, 0), m);
        t110 = tex.read(point, p, int3(1, 1, 0), m);
        t001 = tex.read(point, p, int3(0, 0, 1), m);
        t101 = tex.read(point, p, int3(1, 0, 1), m);
        t011 = tex.read(point, p, int3(0, 1, 1), m);
        t111 = tex.read(point, p, int3(1, 1, 1), m);
#else
        t000 = tex.read(uint3(p + int3(0, 0, 0)), m);
        t100 = tex.read(uint3(p + int3(1, 0, 0)), m);
        t010 = tex.read(uint3(p + int3(0, 1, 0)), m);
        t110 = tex.read(uint3(p + int3(1, 1, 0)), m);
        t001 = tex.read(uint3(p + int3(0, 0, 1)), m);
        t101 = tex.read(uint3(p + int3(1, 0, 1)), m);
        t011 = tex.read(uint3(p + int3(0, 1, 1)), m);
        t111 = tex.read(uint3(p + int3(1, 1, 1)), m);
#endif
    } else {
        x = pf_axis(uv.x, n.x, 0, state >> 2, linear);
        y = pf_axis(uv.y, n.y, 0, state >> 5, linear);
        z = pf_axis(uv.z, n.z, 0, state >> 8, linear);
        auto tap = [&](uint i, uint j, uint k) {
            int3 p(x.p[i], y.p[j], z.p[k]);
            return any(p < 0) ? border : tex.read(uint3(p), m);
        };
        t000 = tap(0, 0, 0);
        if ((x.f | y.f | z.f) == 0u) return t000;
        t100 = x.f ? tap(1, 0, 0) : t000;
        t010 = y.f ? tap(0, 1, 0) : t000;
        t110 = x.f && y.f ? tap(1, 1, 0) : t000;
        t001 = z.f ? tap(0, 0, 1) : t000;
        t101 = x.f && z.f ? tap(1, 0, 1) : t000;
        t011 = y.f && z.f ? tap(0, 1, 1) : t000;
        t111 = x.f && y.f && z.f ? tap(1, 1, 1) : t000;
    }
    return pf_volume_color(PFRgbSum<44>{}, x, y, z,
                           t000, t100, t010, t110, t001, t101, t011, t111);
}
