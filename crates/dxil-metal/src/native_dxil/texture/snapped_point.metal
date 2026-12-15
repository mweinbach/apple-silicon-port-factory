// Clamp permits saturating the normalized coordinate before snapping.
// At extents <= 16384 the biased product lies in [2^23, 2^23 + 2^22].
// The spacing is one, and the even bias preserves halfway decisions.
inline uint2 pf_snapped_point(float2 uv, uint2 size) {
    float2 u = select(clamp(uv, 0.0f, 1.0f), float2(0.0f), isnan(uv));
    float2 biased = fma(u, float2(size) * 256.0f, float2(8388608.0f));
    uint2 texel = (as_type<uint2>(biased) - 0x4b000000u) >> 8u;
    return min(texel, size - 1u);
}
