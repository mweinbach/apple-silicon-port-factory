
static inline float pf_ratio(float x, float y) {
    const float m = fabs(y);
    // Unsigned subtraction tests [2^-126, 2^126], excluding NaN.
    if (as_type<uint>(m) - 0x00800000u <= 0x7e000000u)
        return x * copysign(pf_rcp(m), y);
    return x / y;
}
