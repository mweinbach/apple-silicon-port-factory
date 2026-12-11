// Valid only for a two-tap line and a proved square power-of-two
// extent in [2, 32768]. Scale each difference before inspecting its
// exponent, just like the ordinary texel-space calculation.
struct PFSquarePlan {
    float2 axis;
    float log_minor;
    int power;
    int last_single;
};
static __attribute__((noinline)) PFSquarePlan pf_square_plan(float2 dx, float2 dy) {
    float2 x = dx * 2.0f;
    float2 y = dy * 2.0f;
    if (!all(isfinite(float4(x, y))))
        return {float2(0), 0.0f, 129, 128};
    float2 largest = max(abs(x), abs(y));
    float size = max(largest.x, largest.y);
    if (size == 0.0f)
        return {float2(0), -INFINITY, 0, 128};
    // If dx * 2 has exponent e, dx * width has exponent
    // e + log2(width) - 1. The ordinary normalization adds one.
    // The smallest admitted width (2) also preserves its input
    // flushing and avoids inspecting a denormal with ilogb.
    int power = ilogb(size);
    x = ldexp(x, int2(-1 - power));
    y = ldexp(y, int2(-1 - power));
    auto eig = pf_eigen(x, y);
    float limited = max(eig.area, eig.major2 / 2.0f);
    float minor2 = (limited * limited) / eig.major2;
    // The ordinary line has two taps iff both the aspect ratio
    // and the texel length exceed one. A significand carry gives
    // ceil(log2(root)) exactly and keeps exact powers on the tie.
    uint bits = as_type<uint>(sqrt(eig.major2));
    int ceil_log = int((bits + 0x007fffffu) >> 23) - 127;
    int last = eig.major2 / limited > 1.0f ? -power - ceil_log : 128;
    return {eig.axis, 0.5f * log2(minor2), power, last};
}
inline PFFootprint pf_square(PFSquarePlan p, uint width, float2 dx, float2 dy) {
    int shift = int(ctz(width));
    int exponent = p.power + shift;
    float size = float(width);
    // One exponent above the largest finite float, including the
    // nonfinite sentinel. Reproduce the original isotropic path.
    if (exponent > 128)
        return {pf_isotropic_lod(dx * size, dy * size), float2(0), 1u};
    // Divide first, including when a tiny component flushes. Moving
    // the division past ldexp can also overflow a finite result.
    return {p.log_minor + float(exponent), ldexp(p.axis / size, int2(exponent)),
            1u + uint(shift > p.last_single)};
}
