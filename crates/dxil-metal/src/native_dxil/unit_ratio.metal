// Only for +1/y. In signed flush-to-zero arithmetic a subnormal divisor
// acts as zero. Above 2^126 even the nearest reciprocal is subnormal or
// zero. Keep all exceptional inputs out of the fast-math function.
inline float pf_unit_ratio(float y) {
    uint m = as_type<uint>(y) & 0x7fffffffu;
    float u = as_type<float>(clamp(m, 0x00800000u, 0x7e800000u));
    float r = pf_rcp(u);
    r = (m < 0x00800000u) ? INFINITY : r;
    r = (m > 0x7e800000u) ? 0.0f : r;
    return (m > 0x7f800000u) ? y + y : copysign(r, y);
}
