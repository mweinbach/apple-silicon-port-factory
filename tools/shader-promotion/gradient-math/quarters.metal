#include <metal_stdlib>
using namespace metal;

struct Quarters {
    uint4 origin, errors, controls, sample;
};

static __attribute__((noinline)) float2 original(float2 span) {
    return (span / 2.0f) * 0.5f;
}
static __attribute__((noinline)) float2 direct(float2 span) {
    return span * 0.25f;
}

// Classify with integers. Under the M3 float flush policy exponents
// 0, 1 and 2 all become signed zero. Keep NaN encodings in the strict
// path-to-path check, separate from this finite and infinity oracle.
static uint expected(uint bits) {
    uint e = (bits >> 23) & 255u;
    return e == 255u ? bits : e < 3u ? bits & 0x80000000u : bits - 0x01000000u;
}

kernel void check_quarters(constant uint2& params [[buffer(0)]],
                           device Quarters* out [[buffer(1)]],
                           uint tid [[thread_position_in_grid]],
                           uint lane [[thread_index_in_simdgroup]],
                           uint width [[threads_per_simdgroup]]) {
    uint first = params.x + tid * 128u;
    uint4 errors = 0u, controls = 0u, sample = 0u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0; j < 128u; ++j) {
        uint x = first + j;
        uint2 bits = uint2(x, x ^ 0x80000000u);
        float2 span = as_type<float2>(bits);
        uint2 old = as_type<uint2>(original(span));
        uint2 scaled = as_type<uint2>(direct(span));
        bool nan = (x & 0x7fffffffu) > 0x7f800000u;
        uint2 want = uint2(expected(bits.x), expected(bits.y));
        errors += uint4(old.x != scaled.x, old.y != scaled.y,
                        !nan && any(old != want), !nan && any(scaled != want));
        bool finite = (x & 0x7fffffffu) < 0x7f800000u;
        controls += uint4(nan, finite && (x >> 31),
                          finite && any(old != as_type<uint2>(span * 0.5f)),
                          nan && !all(isnan(as_type<float2>(scaled))));
        if (j == 0u) sample = uint4(old, scaled);
        checksum += x;
    }
    uint n = simd_sum(128u), sum = simd_sum(checksum);
    errors = simd_sum(errors);
    controls = simd_sum(controls);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, sum, width), errors, controls, sample};
}
