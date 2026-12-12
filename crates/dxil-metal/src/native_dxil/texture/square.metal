// Valid only for a two-tap line and a proved square power-of-two
// extent in [2, 32768]. Scale each difference before inspecting its
// exponent, just like the ordinary texel-space calculation.
#if defined(PF_SCALED_LINE)
// Only the clamped sample level can observe the result. The two
// squared lengths are nonnegative, including zero. A single NaN
// leaves the other length in charge. Two NaNs select the last mip.
inline float pf_line_lod(float2 x, float2 y) {
    return 0.5f * log2(metal::fmax(dot(x, x), dot(y, y)));
}
// Only for a positive normal square, with precise, round-to-nearest
// binary32 sqrt. The first float above each power of four still has
// that power's rounded root. The next float crosses the midpoint.
// Add a carry every two binades, skipping that first successor.
inline int pf_root_ceiling(float squared) {
    return int((as_type<uint>(squared) + 0x017ffffeu) >> 24) - 64;
}
#endif
struct PFSquarePlan {
    float2 axis;
    float log_minor;
    int power;
    int last_single;
};
static __attribute__((noinline)) PFSquarePlan pf_square_plan(float2 dx, float2 dy) {
    float2 x = dx * 2.0f;
    float2 y = dy * 2.0f;
#if defined(PF_ZERO_LINE)
    // Classify the already rounded components in unsigned magnitude
    // order. Zero and every nonfinite magnitude take the one-tap path.
    // Even if a tiny component vanished on doubling, at width <= 2^15
    // its texel-space square still rounds to zero. Thus an all-zero
    // input produces the same log2(0), zero span and single tap.
    uint4 magnitudes = as_type<uint4>(float4(x, y)) & 0x7fffffffu;
    uint2 pair = max(magnitudes.xy, magnitudes.zw);
    uint word = max(pair.x, pair.y);
    if (word - 1u >= 0x7f7fffffu)
        return {float2(0), 0.0f, 129, 128};
    float size = as_type<float>(word);
#else
    if (!all(isfinite(float4(x, y))))
        return {float2(0), 0.0f, 129, 128};
    float2 largest = max(abs(x), abs(y));
    float size = max(largest.x, largest.y);
    if (size == 0.0f)
        return {float2(0), -INFINITY, 0, 128};
#endif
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
    // and the texel length exceed one.
#if defined(PF_SCALED_LINE)
    // A normalized nonzero input has a component in [0.5, 1) in
    // magnitude. Both the longer axis and the major eigenvalue
    // give a positive normal squared length.
    int ceil_log = pf_root_ceiling(eig.major2);
    // For a > b > 0 in this range the nearest possible a/b above
    // one is separated by at least 1/(2^24 - 1), beyond the
    // half-ULP tie. The strict quotient rounds above one exactly
    // when a > b. Preserve the strict comparison on a tie.
    int last = eig.major2 > limited ? -power - ceil_log : 128;
#else
    // The significand carry gives ceil(log2(root)) exactly.
    uint bits = as_type<uint>(sqrt(eig.major2));
    int ceil_log = int((bits + 0x007fffffu) >> 23) - 127;
    int last = eig.major2 / limited > 1.0f ? -power - ceil_log : 128;
#endif
    return {eig.axis, 0.5f * log2(minor2), power, last};
}
inline PFFootprint pf_square(PFSquarePlan p, uint width, float2 dx, float2 dy) {
    int shift = int(ctz(width));
    int exponent = p.power + shift;
    float size = float(width);
    // One exponent above the largest finite float, including the
    // nonfinite sentinel. Reproduce the original isotropic path.
    if (exponent > 128)
#if defined(PF_SCALED_LINE)
        return {pf_line_lod(dx * size, dy * size), float2(0), 1u};
    // Keep both scale operations. A tiny component can flush during
    // the first one, while scaling it in the opposite order can overflow.
    return {p.log_minor + float(exponent), ldexp(ldexp(p.axis, int2(-shift)), int2(exponent)),
#else
        return {pf_isotropic_lod(dx * size, dy * size), float2(0), 1u};
    // Divide first, including when a tiny component flushes. Moving
    // the division past ldexp can also overflow a finite result.
    return {p.log_minor + float(exponent), ldexp(p.axis / size, int2(exponent)),
#endif
            1u + uint(shift > p.last_single)};
}
