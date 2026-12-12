#include <metal_stdlib>
using namespace metal;

struct Gaps {
    uint4 origin, errors, controls, sample;
};

static __attribute__((noinline)) float before(float2 gap) {
#include "emitted_gap.metal"
    return d;
}

static __attribute__((noinline)) float after(float2 gap) {
    float b = gap.y;
    // At least one of a and c is >= 1/4, so any nonzero
    // difference has magnitude >= 2^-26. In the narrow case
    // only b can be nonzero. Its rescaled square cannot overflow.
    // For the extra normal squares below the cutoff, exact power
    // scaling commutes with rounding the square and its root.
    bool narrow = max(abs(gap.x), abs(b)) < 0x1p-32f;
    float forward = select(1.0f, 0x1p64f, narrow);
    float back = select(1.0f, 0x1p-64f, narrow);
    float2 top = float2(gap.x, b * forward);
    float d = sqrt(dot(top, top)) * back;
    return d;
}

kernel void check_gaps(constant uint2& params [[buffer(0)]],
                       device Gaps* out [[buffer(1)]],
                       uint tid [[thread_position_in_grid]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint width [[threads_per_simdgroup]]) {
    uint first = params.x + tid * 128u;
    uint4 errors = 0u, controls = 0u, sample = 0u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0u; j < 128u; ++j) {
        uint i = first + j;
        uint mag = i >> 1u;
        uint word = mag | (i << 31u);
        // Visit both signs of b at a diagonal tie and again at the
        // minimum nonzero diagonal separation, alternating its sign.
        float x = params.y == 0u ? 0.0f : select(-0x1p-26f, 0x1p-26f, bool(i & 2u));
        float2 gap = float2(x, as_type<float>(word));
        uint old = as_type<uint>(before(gap)), fresh = as_type<uint>(after(gap));
        uint direct = as_type<uint>(sqrt(dot(gap, gap)));
        bool normal = mag >= 0x00800000u;
        bool tie = params.y == 0u;
        bool tiny = mag >= 0x00800000u && mag < (52u << 23u);
        // gap.x is +/-2^-26 in mode 1. Its square is exact and
        // the dot product can fuse the second product and addition.
        uint model = tie ? mag : as_type<uint>(sqrt(fma(gap.y, gap.y, 0x1p-52f)));
        errors += uint4(fresh != old, (normal || !tie) && old != model,
                        (normal || !tie) && fresh != model,
                        tiny && tie && (direct == fresh || direct != 0u));
        controls += uint4(normal, direct != old, tiny, mag == 0u && old == 0u && fresh == 0u);
        if (j == 0u)
            sample = uint4(word, as_type<uint>(gap.x), old, fresh);
        checksum += i;
    }
    errors = simd_sum(errors);
    controls = simd_sum(controls);
    uint n = simd_sum(128u), sum = simd_sum(checksum);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, sum, width), errors, controls, sample};
}
