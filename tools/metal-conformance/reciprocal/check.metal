#include <metal_stdlib>
using namespace metal;

#if GUARDED
#include "reciprocal.metal"
#else
// Keep both operations strict in the control library.
static inline float pf_ratio(float x, float y) {
    if (fabs(y) >= 0x1p-126f && fabs(y) <= 0x1p126f)
        return x * (1.0f / y);
    return x / y;
}
#endif

kernel void mantissas(device uint2 *out [[buffer(0)]],
                      uint i [[thread_position_in_grid]]) {
    const float y = as_type<float>(0x3f800000u | i);
    out[i] = as_type<uint2>(float2(pf_ratio(1.0f, y), pf_ratio(-13.125f, -y)));
}

kernel void powers(device const uint2 *basis [[buffer(0)]],
                   device uint2 *out [[buffer(1)]],
                   constant uint &start [[buffer(2)]],
                   uint i [[thread_position_in_grid]]) {
    uint pos = 0, neg = 0;
    for (uint e = start; e < min(start + 16u, 254u); ++e) {
        if (e == 253u && i != 0u) break;
        uint expected = basis[i].x + ((127u - e) << 23);
        const float y = as_type<float>((e << 23) | i);
        pos |= uint(as_type<uint>(pf_ratio(1.0f, y)) != expected) << (e - start);
        neg |= uint(as_type<uint>(pf_ratio(1.0f, -y)) != (expected | 0x80000000u)) << (e - start);
    }
    out[i] = uint2(pos, neg);
}

kernel void outside(device const uint2 *inputs [[buffer(0)]],
                    device uint2 *out [[buffer(1)]],
                    uint i [[thread_position_in_grid]]) {
    float2 v = as_type<float2>(inputs[i]);
    out[i] = as_type<uint2>(float2(v.x / v.y, pf_ratio(v.x, v.y)));
}
