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

// Choose a serial dot expansion. Flush intermediate products and sums
// explicitly, including on targets that retain float denormals.
inline float4 pf_dot(float4 a, float4 b, uint width) {
    float4 p = pf_ftz(a * b);
    float4 s = pf_ftz(p.xxxx + p.yyyy);
    if (width > 2) s = pf_ftz(s + p.zzzz);
    if (width > 3) s = pf_ftz(s + p.wwww);
    return s;
}
inline uint4 pf_first_hi(uint4 x) {
    return select(clz(x), uint4(~0u), x == 0u);
}

// Both conversion instructions and software views use the D3D narrowing
// rules. Round finite values toward zero, preserve infinity and signed zero.
inline uint pf_ufloat(float f, uint mantissa) {
    uint inf = 31u << mantissa;
    if (isnan(f)) return inf | (1u << (mantissa - 1u));
    if (f <= 0.0f) return 0u;
    if (isinf(f)) return inf;
    uint bits = as_type<uint>(f);
    uint exponent = bits >> 23;
    if (exponent < 113u) return uint(f * float(1u << (14u + mantissa)));
    if (exponent > 142u) return inf - 1u;
    return ((exponent - 112u) << mantissa) | ((bits & 0x7fffffu) >> (23u - mantissa));
}
inline uint pf_pack_half(float f) {
    return ((as_type<uint>(f) >> 16) & 0x8000u) | pf_ufloat(abs(f), 10u);
}
inline uint4 pf_pack_half(float4 f) {
    return uint4(pf_pack_half(f.x), pf_pack_half(f.y), pf_pack_half(f.z), pf_pack_half(f.w));
}
// Widen using only the low 16 bits. Binary16 subnormals are normal binary32
// values. Avoid any dependence on hardware half denormal handling.
inline uint pf_expand(uint h) {
    uint sign = (h & 0x8000u) << 16;
    uint exponent = (h >> 10) & 31u;
    uint mantissa = h & 1023u;
    if (exponent == 0u) return sign | as_type<uint>(float(mantissa) * 0x1p-24f);
    return sign | ((exponent == 31u ? 255u : exponent + 112u) << 23) | (mantissa << 13);
}
inline float4 pf_unpack_half(uint4 h) {
    return as_type<float4>(uint4(pf_expand(h.x), pf_expand(h.y), pf_expand(h.z), pf_expand(h.w)));
}
