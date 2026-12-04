// D3D float arithmetic flushes subnormals with their sign intact. Raw moves
// and register loads bypass this operation. Compile without fast math.
#pragma clang fp contract(off)
inline float4 pf_ftz(float4 x) {
    uint4 u = as_type<uint4>(x);
    return as_type<float4>(select(u, u & 0x80000000u, (u & 0x7f800000u) == 0u));
}
inline uint4 pf_mask(bool4 x) { return select(uint4(0u), uint4(~0u), x); }
inline uint4 pf_sat(uint4 u) {
    return as_type<uint4>(fmin(fmax(pf_ftz(as_type<float4>(u)), 0.0f), 1.0f));
}
// Clamp before the cast, including the interval where the largest integer
// rounds up to the first out-of-range float.
inline int4 pf_ftoi(float4 x) {
    x = select(x, float4(0), isnan(x));
    int4 v = int4(clamp(x, -2147483648.0f, 2147483520.0f));
    return select(v, int4(2147483647), x >= 2147483648.0f);
}
inline uint4 pf_ftou(float4 x) {
    x = select(x, float4(0), isnan(x));
    uint4 v = uint4(clamp(x, 0.0f, 4294967040.0f));
    return select(v, uint4(~0u), x >= 4294967296.0f);
}
inline uint4 pf_ubfe(uint4 w, uint4 shift, uint4 x) {
    return (x >> (shift & 31u)) & ((uint4(1u) << (w & 31u)) - 1u);
}
inline uint4 pf_ibfe(uint4 w, uint4 shift, uint4 x) {
    w = min(w & 31u, 32u - (shift & 31u));
    uint4 sign = uint4(1u) << ((w - 1u) & 31u);
    return (pf_ubfe(w, shift, x) ^ sign) - sign;
}
inline uint4 pf_bfi(uint4 w, uint4 shift, uint4 field, uint4 base) {
    shift &= 31u;
    uint4 mask = ((uint4(1u) << (w & 31u)) - 1u) << shift;
    return (base & ~mask) | ((field << shift) & mask);
}
