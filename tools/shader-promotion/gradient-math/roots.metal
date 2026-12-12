#include <metal_stdlib>
using namespace metal;
#include "root_ceiling.metal"

struct Roots {
    uint4 origin, errors, controls, sample;
};

// Keep the original sqrt and significand carry independent of the
// integer helper taken from the compiler.
static __attribute__((noinline)) int original_ceiling(float x) {
    uint bits = as_type<uint>(sqrt(x));
    return int((bits + 0x007fffffu) >> 23u) - 127;
}

kernel void check_roots(constant uint2& params [[buffer(0)]],
                        device Roots* out [[buffer(1)]],
                        uint tid [[thread_position_in_grid]],
                        uint lane [[thread_index_in_simdgroup]],
                        uint width [[threads_per_simdgroup]]) {
    uint first = params.x + tid * 128u;
    uint4 errors = 0u, controls = 0u, sample = 0u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0u; j < 128u; ++j) {
        uint i = first + j;
        uint word = 0x00800000u + i;
        float x = as_type<float>(word);
        int before = original_ceiling(x);
        int after = pf_root_ceiling(x);
        // Start each interval at an exact power of four and count
        // words from it, separately from either carry expression.
        uint offset = i & 0x00ffffffu;
        int expected = int(i >> 24u) - 63 + int(offset > 1u);
        int naive = int((word + 0x017fffffu) >> 24u) - 64;
        errors += uint4(before != after, before != expected, after != expected,
                        (naive != before) != (offset == 1u));
        controls += uint4(offset == 0u, offset == 1u, offset == 2u, before != naive);
        if (j == 0u)
            sample = uint4(word, as_type<uint>(sqrt(x)), uint(before + 64), uint(after + 64));
        checksum += i;
    }
    errors = simd_sum(errors);
    controls = simd_sum(controls);
    uint n = simd_sum(128u), sum = simd_sum(checksum);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, sum, width), errors, controls, sample};
}
