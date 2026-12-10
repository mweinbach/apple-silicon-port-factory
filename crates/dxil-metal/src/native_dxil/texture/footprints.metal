// Plan a two-tap line in normalized texture coordinates. Multiplying
// the gradients by the same power of two adds only to the exponent.
// Restrict each nonzero input to [2^-64, 2^32] in magnitude so scaling
// by up to 2^15 and subsequent normalization are exact, including a
// small component beside a large one. Exponent 128 means use the
// ordinary filter. Signed zeros retain their signs at both scales.
struct PFLineAxes { float2 axis; float major2; float area; int power; };
inline PFLineAxes pf_axes(float2 dx, float2 dy) {
    uint4 mag = as_type<uint4>(float4(dx, dy)) & 0x7fffffffu;
    if (!all((mag == 0u) | ((mag >= 0x1f800000u) & (mag <= 0x4f800000u))) | !any(mag != 0u))
        return {float2(0), 0.0f, 0.0f, 0};
    float2 largest = max(abs(dx), abs(dy));
    float size = max(largest.x, largest.y);
    int exponent = int(as_type<uint>(size) >> 23) - 126;
    float scale = as_type<float>(uint(127 - exponent) << 23);
    float2 x = dx * scale;
    float2 y = dy * scale;
#include "ellipse.metal"
    return {axis, major2, area, exponent};
}
struct PFPlanePlan {
    float2 span;
    float log_minor;
    int exponent;
    int last_single;
};
#if defined(PF_OUTLINE_FOOTPRINTS)
static __attribute__((noinline)) PFPlanePlan pf_plan(float2 dx, float2 dy) {
#else
inline PFPlanePlan pf_plan(float2 dx, float2 dy) {
#endif
    PFLineAxes line = pf_axes(dx, dy);
    // The axis divided by any admitted extent must also stay normal.
    uint2 mag = as_type<uint2>(line.axis) & 0x7fffffffu;
    if (line.major2 == 0.0f || !all((mag == 0u) | ((mag >= 0x21800000u) & (mag <= 0x40800000u))))
        return {float2(0), 0.0f, 128, 128};
    float root = sqrt(line.major2);
    if (!(root >= 0.5f && root <= 2.0f))
        return {float2(0), 0.0f, 128, 128};
    float limited = max(line.area, line.major2 / 2.0f);
    float minor2 = (limited * limited) / line.major2;
    // For positive normal root, adding the significand mask carries
    // into the exponent exactly when the fractional field is nonzero.
    // A two-tap line needs two samples exactly when the unrounded
    // ratio and the length in texels both exceed one. Ties stay one.
    uint bits = as_type<uint>(root);
    int ceil_log = int((bits + 0x007fffffu) >> 23) - 127;
    int last = line.major2 / limited > 1.0f ? -line.power - ceil_log : 128;
    return {ldexp(line.axis, int2(line.power)), 0.5f * log2(minor2), line.power, last};
}
inline bool pf_matches_plan(PFPlanePlan plan, uint limits, uint2 size) {
    return (plan.exponent != 128) & ((limits >> 24) == 0xb2u)
        & (size.x == size.y) & (size.x >= 1u) & (size.x <= 32768u)
        & ((size.x & (size.x - 1u)) == 0u);
}
inline PFFootprint pf_rescale(PFPlanePlan plan, uint width) {
    int exp = int(ctz(width));
    return {plan.log_minor + float(plan.exponent + exp), plan.span,
            1u + uint(exp > plan.last_single)};
}
