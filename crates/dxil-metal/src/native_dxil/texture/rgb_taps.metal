// Keep each nonzero tap independent so the GPU can overlap its loads.
// An unused neighbor must never be read, even on a collapsed axis.
template<class Axis, class Read>
inline float4 pf_volume_taps(PFRgbSum<44> sum, Axis x, Axis y, Axis z, float4 border, Read read_texel) {
    uint2 wx(256u - x.f, x.f), wy(256u - y.f, y.f), wz(256u - z.f, z.f);
    auto tap = [&](uint i, uint j, uint k) {
        int3 p(x.p[i], y.p[j], z.p[k]);
        float4 t = any(p < 0) ? border : read_texel(uint3(p));
        pf_packed_add(sum, t, wx[i] * wy[j] * wz[k]);
    };
    tap(0, 0, 0);
    if (x.f) tap(1, 0, 0);
    if (y.f) tap(0, 1, 0);
    if (x.f && y.f) tap(1, 1, 0);
    if (z.f) {
        tap(0, 0, 1);
        if (x.f) tap(1, 0, 1);
        if (y.f) tap(0, 1, 1);
        if (x.f && y.f) tap(1, 1, 1);
    }
    return pf_packed_result(sum);
}
