#include <metal_stdlib>
using namespace metal;

struct Row {
    uint4 origin, ratio, scaled, controls, witness, bad;
};

// Keep the observed operations independent. This is the same division as
// for the two-tap ratio, without a replacement introduced by the caller.
static __attribute__((noinline)) float4 ratios(float a, float4 b) {
    float4 x = max(b, float4(a / 2.0f));
    return float4(a) / x;
}
static __attribute__((noinline)) float4 original(float4 x, float size) {
    return x / size;
}
static __attribute__((noinline)) float4 exact(float4 x, uint shift) {
    return ldexp(x, int4(-int(shift)));
}

kernel void check_scales(constant uint2& params [[buffer(0)]],
                         device Row* out [[buffer(1)]],
                         uint tid [[thread_position_in_grid]],
                         uint lane [[thread_index_in_simdgroup]],
                         uint width [[threads_per_simdgroup]]) {
    uint first = params.x + tid * 64u;
    uint4 ratio = 0u, scaled = 0u, controls = 0u, witness = 0u, bad = ~0u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0u; j < 64u; ++j) {
        uint i = first + j;
        uint shift = 1u + (i >> 23u);
        uint sig = i & 0x007fffffu;
        // All significands in four consecutive binades and one extra.
        uint ab = 0x3e800000u + (i % (5u << 23u));
        float a = as_type<float>(ab);
        float4 b = as_type<float4>(uint4(ab - 1u, ab, ab + 1u, ab - 2u));
        float4 observed = ratios(a, b);
        bool4 current = observed > float4(1.0f);
        bool4 cmp = a > max(b, float4(a / 2.0f));
        bool4 wrong = (current != cmp) | (cmp != bool4(true, false, false, true));
        ratio += uint4(wrong);
        bad = min(bad, select(uint4(~0u), uint4(i), wrong));
        // Both signs straddling the normal/denormal transition, and
        // all significands far enough from that boundary to be normal.
        uint low = (shift << 23u) | sig;
        uint high = low + 0x00800000u;
        float4 x = as_type<float4>(uint4(low, high, low | 0x80000000u, high | 0x80000000u));
        float size = float(1u << shift);
        uint4 before = as_type<uint4>(original(x, size));
        uint4 after = as_type<uint4>(exact(x, shift));
        scaled += uint4(before != after);
        controls += uint4(observed.y >= 1.0f, current.x, before.y != (0x00800000u | sig),
                          before.w != (0x80800000u | sig));
        if (j == 0u) witness = before;
        checksum += i;
    }
    ratio = simd_sum(ratio);
    scaled = simd_sum(scaled);
    controls = simd_sum(controls);
    bad = simd_min(bad);
    uint n = simd_sum(64u), sum = simd_sum(checksum);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, sum, width), ratio, scaled, controls, witness, bad};
}
