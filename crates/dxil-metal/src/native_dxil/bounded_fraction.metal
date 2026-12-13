
inline float pf_fract(float x) {
    // Finite binary32 values at or beyond 2^23 are integral. Clamp
    // before fract, then restore the checked NaN for nonfinite x.
    float safe = metal::fmax(-0x1p23f, metal::fmin(0x1p23f, x));
    return fract(safe) + (x - x);
}
