
// MSL §1.6.3 and Table 8.2. Fast math is confined to 1/y with a
// finite, positive, normal input and a normal result. Neither the
// multiply nor the fallback inherits its assumptions.
static inline float pf_rcp(float y) {
#pragma METAL fp math_mode(fast)
    return 1.0f / y;
}
