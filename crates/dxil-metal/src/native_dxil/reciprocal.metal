
// MSL §1.6.3 and Table 8.2. Fast math is confined to 1/y with a
// finite, positive, normal input and a normal result. Neither the
// multiply nor the fallback inherits its assumptions.
static inline float pf_rcp(float y) {
#pragma METAL fp math_mode(fast)
    return 1.0f / y;
}

static inline float pf_ratio(float x, float y) {
    const float m = fabs(y);
    // Unsigned subtraction tests [2^-126, 2^126], excluding NaN.
    if (as_type<uint>(m) - 0x00800000u <= 0x7e000000u)
        return x * copysign(pf_rcp(m), y);
    return x / y;
}
