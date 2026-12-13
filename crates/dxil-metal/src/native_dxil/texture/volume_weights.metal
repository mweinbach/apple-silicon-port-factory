#if defined(PF_VOLUME_INTERIOR)
template<class Axis>
inline float4 pf_volume_color(PFRgbSum<44> sum, Axis x, Axis y, Axis z,
                              float4 t000, float4 t100, float4 t010, float4 t110,
                              float4 t001, float4 t101, float4 t011, float4 t111);
#endif
template<class Axis, class Read>
inline float4 pf_volume_taps(PFRgbSum<44> sum, Axis x, Axis y, Axis z, float4 border, Read read_texel) {
#if defined(PF_VOLUME_INTERIOR)
#else
    uint2 wx(256u - x.f, x.f), wy(256u - y.f, y.f), wz(256u - z.f, z.f);
#endif
    auto tap = [&](uint i, uint j, uint k) {
        int3 p(x.p[i], y.p[j], z.p[k]);
        return any(p < 0) ? border : read_texel(uint3(p));
    };
    // Inactive taps use the first positive-weight value for the range test.
    // Fetch a neighbor only when its original weight is positive.
    float4 t000 = tap(0, 0, 0);
    float4 t100 = x.f ? tap(1, 0, 0) : t000;
    float4 t010 = y.f ? tap(0, 1, 0) : t000;
    float4 t110 = x.f && y.f ? tap(1, 1, 0) : t000;
    float4 t001 = z.f ? tap(0, 0, 1) : t000;
    float4 t101 = x.f && z.f ? tap(1, 0, 1) : t000;
    float4 t011 = y.f && z.f ? tap(0, 1, 1) : t000;
    float4 t111 = x.f && y.f && z.f ? tap(1, 1, 1) : t000;
#if defined(PF_VOLUME_INTERIOR)
    return pf_volume_color(sum, x, y, z, t000, t100, t010, t110, t001, t101, t011, t111);
}

template<class Axis>
inline float4 pf_volume_color(PFRgbSum<44> sum, Axis x, Axis y, Axis z,
                              float4 t000, float4 t100, float4 t010, float4 t110,
                              float4 t001, float4 t101, float4 t011, float4 t111) {
    uint2 wx(256u - x.f, x.f), wy(256u - y.f, y.f), wz(256u - z.f, z.f);
#endif
#if defined(PF_VOLUME_PROJECTED)
    // RG11B10Float only. First establish the lattice from all active values.
    // Every dormant position contains t000, which has positive weight.
    uint4 smallest = min(
        min(min(as_type<uint4>(t000), as_type<uint4>(t100)), min(as_type<uint4>(t010), as_type<uint4>(t110))),
        min(min(as_type<uint4>(t001), as_type<uint4>(t101)), min(as_type<uint4>(t011), as_type<uint4>(t111))));
    uint4 e = max(smallest >> 23, 113u);
    uint allowance = 1u + ctz((x.f | 256u) * (y.f | 256u));
    float4 fx = float4(float(x.f) * 0x1p-8f);
    float4 fy = float4(float(y.f) * 0x1p-8f);
    float4 x00 = fma(t100 - t000, fx, t000);
    float4 x10 = fma(t110 - t010, fx, t010);
    float4 x01 = fma(t101 - t001, fx, t001);
    float4 x11 = fma(t111 - t011, fx, t011);
    float4 a = fma(x10 - x00, fy, x00);
    float4 b = fma(x11 - x01, fy, x01);

    // In one component let U = 2^(e-133) and g_i = 2^(ctz(i|256)-8).
    // Source values lie on U. A rounded mix r = a + (i/256)*round(b-a)
    // lies on U*g_i. For T = 2^24 U, any active input >= T forces the
    // result >= g_i*T even after rounding. For a >= T the rounded
    // difference is >= -a. For b >= T > a it is >= T-a, representable
    // exactly. Each positive weight is >= g_i and g_i*T is exact.
    //
    // Apply this twice. A plane STRICTLY below 2^24 U*g_x*g_y proves
    // the same bound in row units for every contributing row and in
    // source units for every active tap. All differences and XY mixes
    // then fit in 24 bits. At equality we could have lost a low bit.
    // Unsigned max rejects a nonfinite result in either plane.
    uint4 p = e + allowance;
    uint4 high = max(as_type<uint4>(a), as_type<uint4>(b)) >> 23;
    if (all(high <= min(p, 142u))) {
        // The plane unit is 2^(p-150). Exact inverse scaling gives two
        // integers below 2^24. The Z weights sum to 256, so n fits uint.
        // Use the same final integer conversion as pf_packed_result.
        float4 inv = as_type<float4>((277u - p) << 23);
        uint4 n = uint4(a * inv) * (256u - z.f) + uint4(b * inv) * z.f;
        return float4(n) * as_type<float4>((p - 31u) << 23);
    }
#else
#if !defined(PF_VOLUME_PLANES) || defined(PF_VOLUME_FMA)
    // Only DXGI 26 reaches this overload. For each channel choose units of
    // 2^(e-127-6). E5M6 subnormals and E5M5 are exact at the floor e=113.
    // Infinity, NaN and wide exponent gaps take the full accumulator below.
    uint4 smallest = min(
        min(min(as_type<uint4>(t000), as_type<uint4>(t100)), min(as_type<uint4>(t010), as_type<uint4>(t110))),
        min(min(as_type<uint4>(t001), as_type<uint4>(t101)), min(as_type<uint4>(t011), as_type<uint4>(t111))));
    uint4 largest = max(
        max(max(as_type<uint4>(t000), as_type<uint4>(t100)), max(as_type<uint4>(t010), as_type<uint4>(t110))),
        max(max(as_type<uint4>(t001), as_type<uint4>(t101)), max(as_type<uint4>(t011), as_type<uint4>(t111))));
    uint4 e = max(smallest >> 23, 113u);
#endif
#if defined(PF_VOLUME_FMA)
    // Every active component is a nonnegative integer multiple of
    // 2^(e-127-6). If raw exponent spread is s, the integers need at
    // most 7+s bits. The x and y denominators contribute at most 16
    // more, less any trailing zero bits. 24 bits exactly fit binary32.
    uint allowance = 1u + ctz((x.f | 256u) * (y.f | 256u));
    if (all((largest >> 23) <= min(e + allowance, 142u))) {
        float4 fx = float4(float(x.f) * 0x1p-8f);
        float4 fy = float4(float(y.f) * 0x1p-8f);
        float4 fz = float4(float(z.f) * 0x1p-8f);
        float4 x00 = fma(t100 - t000, fx, t000);
        float4 x10 = fma(t110 - t010, fx, t010);
        float4 x01 = fma(t101 - t001, fx, t001);
        float4 x11 = fma(t111 - t011, fx, t011);
        float4 a = fma(x10 - x00, fy, x00);
        float4 b = fma(x11 - x01, fy, x01);
        // Both planes and their signed difference are on the same
        // lattice. This explicit FMA supplies the only rounding.
        return fma(b - a, fz, a);
    }
#endif
#endif
#if defined(PF_VOLUME_PLANES)
#if defined(PF_VOLUME_UNSCALED)
    // Each packed component has at most seven significant bits. Its
    // integer XY coefficient contributes at most sixteen more. Each
    // exact product lies on the 2^-20 grid, and the four whole parts
    // sum to at most 65024 * 65536, strictly below 2^32.
    float4 plane_w = float4(uint4(wx.x * wy.x, wx.y * wy.x,
                                  wx.x * wy.y, wx.y * wy.y));
    uint4 whole0(0u), whole1(0u);
    float4 frac0(0.0f), frac1(0.0f);
    auto plane_add = [&](float4 texel, float weight,
                         thread uint4& whole, thread float4& fraction) {
        uint4 raw = as_type<uint4>(texel) & 0x7fffffffu;
        sum.largest = max(sum.largest, raw);
        // Bound every conversion. The common finish restores specials.
        float4 term = as_type<float4>(min(raw, 0x477e0000u)) * weight;
        whole += uint4(term);
        fraction += fract(term);
    };
#else
    // Split each exact XY product before weighting in Z. At most
    // 7 + 16 significant bits and a 2^-28 grid after scaling by 1/256.
    // Four fraction words fit below 2^30. A whole plane stays below
    // 65024 * 256 + 1, so its two Z products sum below 2^32.
    float4 plane_w = float4(uint4(wx.x * wy.x, wx.y * wy.x,
                                  wx.x * wy.y, wx.y * wy.y)) * 0x1p-8f;
    uint4 whole0(0u), frac0(0u), whole1(0u), frac1(0u);
    auto plane_add = [&](float4 texel, float weight,
                         thread uint4& whole, thread uint4& fraction) {
        uint4 raw = as_type<uint4>(texel) & 0x7fffffffu;
        sum.largest = max(sum.largest, raw);
        // Keep every float-to-uint conversion finite. The original
        // finish routine restores active NaNs ahead of infinities.
        float4 term = as_type<float4>(min(raw, 0x477e0000u)) * weight;
        whole += uint4(term);
        fraction += uint4(fract(term) * 0x1p28f);
    };
#endif
    plane_add(t000, plane_w.x, whole0, frac0);
    plane_add(t100, plane_w.y, whole0, frac0);
    plane_add(t010, plane_w.z, whole0, frac0);
    plane_add(t110, plane_w.w, whole0, frac0);
    plane_add(t001, plane_w.x, whole1, frac1);
    plane_add(t101, plane_w.y, whole1, frac1);
    plane_add(t011, plane_w.z, whole1, frac1);
    plane_add(t111, plane_w.w, whole1, frac1);
#if defined(PF_VOLUME_UNSCALED)

    // The four fractions sum exactly on a 22-bit lattice. Convert
    // once per plane and carry the two Z products through bit 20.
    // Split each whole at bit 12, so the upper limb starts at bit 32.
    uint4 bottom = uint4(frac0 * 0x1p20f) * wz.x + uint4(frac1 * 0x1p20f) * wz.y;
    uint4 middle = (whole0 & 4095u) * wz.x + (whole1 & 4095u) * wz.y + (bottom >> 20u);
    sum.hi = (whole0 >> 12u) * wz.x + (whole1 >> 12u) * wz.y + (middle >> 12u);
    sum.lo = (middle << 20u) | (bottom & 0xfffffu);
#else

    // Split the fraction at bit 24 before the remaining 8 weight bits.
    // Carry into bit 28, then join the two words in the original 2^-44
    // units. No per-product exponent reconstruction or running carry.
    uint4 bottom = (frac0 & 0xffffffu) * wz.x + (frac1 & 0xffffffu) * wz.y;
    uint4 middle = (frac0 >> 24u) * wz.x + (frac1 >> 24u) * wz.y + (bottom >> 24u);
    uint4 top = whole0 * wz.x + whole1 * wz.y + (middle >> 4u);
    sum.lo = (top << 28u) | ((middle & 15u) << 24u) | (bottom & 0xffffffu);
    sum.hi = top >> 4u;
#endif
#else
    if (all((largest >> 23) <= min(e + 9u, 142u))) {
        // Each significand needs at most 7 + 9 bits in these units.
        // Adding 2^23 units puts that integer in the low bits, exactly.
        // The offset bits cancel modulo 2^32 because xy sums to 2^16.
        // Each unbiased plane sum fits in one uint.
        float4 offset = as_type<float4>((e + 17u) << 23);
        uint4 xy(wx.x * wy.x, wx.y * wy.x, wx.x * wy.y, wx.y * wy.y);
        uint4 a0 = as_type<uint4>(t000 + offset) * xy[0] +
                 as_type<uint4>(t100 + offset) * xy[1] +
                 as_type<uint4>(t010 + offset) * xy[2] +
                 as_type<uint4>(t110 + offset) * xy[3];
        uint4 a1 = as_type<uint4>(t001 + offset) * xy[0] +
                 as_type<uint4>(t101 + offset) * xy[1] +
                 as_type<uint4>(t011 + offset) * xy[2] +
                 as_type<uint4>(t111 + offset) * xy[3];

        // Each weighted half is <= 65535 * 256, so both conversions are
        // exact. Only the final addition rounds. The power of two restores
        // the original scale and removes all 24 spatial weight bits.
        uint4 low = (a0 & 65535u) * wz.x + (a1 & 65535u) * wz.y;
        uint4 high = (a0 >> 16u) * wz.x + (a1 >> 16u) * wz.y;
        return (float4(high) * 65536.0f + float4(low)) * as_type<float4>((e - 30u) << 23);
    }

    // Reuse the same reads, including the original mapped border values.
    pf_packed_add(sum, t000, wx[0] * wy[0] * wz[0]);
#if defined(PF_VOLUME_TERMS)
    pf_packed_add(sum, t100, wx[1] * wy[0] * wz[0]);
    pf_packed_add(sum, t010, wx[0] * wy[1] * wz[0]);
    pf_packed_add(sum, t110, wx[1] * wy[1] * wz[0]);
    pf_packed_add(sum, t001, wx[0] * wy[0] * wz[1]);
    pf_packed_add(sum, t101, wx[1] * wy[0] * wz[1]);
    pf_packed_add(sum, t011, wx[0] * wy[1] * wz[1]);
    pf_packed_add(sum, t111, wx[1] * wy[1] * wz[1]);
#else
    if (x.f) pf_packed_add(sum, t100, wx[1] * wy[0] * wz[0]);
    if (y.f) pf_packed_add(sum, t010, wx[0] * wy[1] * wz[0]);
    if (x.f && y.f) pf_packed_add(sum, t110, wx[1] * wy[1] * wz[0]);
    if (z.f) pf_packed_add(sum, t001, wx[0] * wy[0] * wz[1]);
    if (x.f && z.f) pf_packed_add(sum, t101, wx[1] * wy[0] * wz[1]);
    if (y.f && z.f) pf_packed_add(sum, t011, wx[0] * wy[1] * wz[1]);
    if (x.f && y.f && z.f) pf_packed_add(sum, t111, wx[1] * wy[1] * wz[1]);
#endif
#endif
    return pf_packed_result(sum);
}
