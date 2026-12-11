#include <metal_stdlib>
using namespace metal;

static __attribute__((noinline)) uint4 original(float2 x, float2 y) {
#include "ellipse.metal"
    return as_type<uint4>(float4(axis, major2, area));
}

static __attribute__((noinline)) uint4 candidate(float2 x, float2 y) {
#include "ellipse_bounded.metal"
    return as_type<uint4>(float4(axis, major2, area));
}

// This control should fail near equal singular values. Squaring a
// nonzero eigenvalue gap directly can erase the principal direction.
static __attribute__((noinline)) uint4 naive(float2 x, float2 y) {
#include "negative.metal"
    return as_type<uint4>(float4(axis, major2, area));
}

struct Axes {
    uint4 origin, stats, errors, checks, sample;
};

static uint mixword(uint x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}

static float4 vectors(uint index) {
    uint stripe = index >> 23;
    uint m = index & 0x007fffffu;
    uint a = mixword(index);
    float h = as_type<float>(0x3f000000u | m);
    // Each stripe enumerates every significand in [1/2, 1).
    switch (stripe) {
        case 0:
            return float4(h, 0.0f, 0.0f, -0.0f);
        case 1:
            return float4(h, -h, h, h);
        case 2:
            return float4(h, -h, -h, h);
        case 3:
        case 4: {
            // Gram matrix has equal diagonal entries. In stripe 3 the
            // squared gap vanishes, in stripe 4 it straddles the cutoff.
            uint exp = stripe == 3u ? 8u + (a % 37u) : 75u + (a % 4u);
            float g = as_type<float>((a & 0x807fffffu) | (exp << 23));
            return float4(h, 0.0f, g, h);
        }
        case 5:
            return float4(h, as_type<float>(0x3effffffu + m), -h, h);
        case 6: {
            uint4 bits = uint4(a, mixword(a), mixword(a+1u), mixword(a+2u));
            float4 q = as_type<float4>((bits & 0x807fffffu) | 0x3f000000u);
            q.w = h;
            return q;
        }
        default: {
            uint4 bits = uint4(a, mixword(a), mixword(a+1u), mixword(a+2u));
            float4 q = as_type<float4>((bits & 0x80000000u) | (bits % 0x3f800000u));
            q[a & 3u] = h;
            return q;
        }
    }
}

kernel void check_axes(constant uint2& params [[buffer(0)]],
                       device Axes* out [[buffer(1)]],
                       uint tid [[thread_position_in_grid]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint width [[threads_per_simdgroup]]) {
    uint4 stats = 0u, errors = 0u, checks = 0u, sample = 0u;
    uint first = params.x + tid * 32u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0; j < 32u; ++j) {
        uint index = first + j;
        uint stripe = index >> 23;
        float4 v = vectors(index);
        uint4 before = original(v.xy, v.zw);
        uint4 after = candidate(v.xy, v.zw);
        uint4 wrong = naive(v.xy, v.zw);
        float4 values = as_type<float4>(before);
        if (j == 0u) sample = after;
        errors += uint4(after != before);
        bool naive_error = any(wrong != before);
        stats += uint4(naive_error, stripe == 3u && naive_error,
                       stripe == 4u && naive_error, stripe > 4u && naive_error);
        float max_abs = max(max(abs(v.x), abs(v.y)), max(abs(v.z), abs(v.w)));
        checks += uint4(!all(isfinite(values)), max_abs < 0.5f || max_abs > 1.0f,
                       values.z < 0.25f || values.z > 4.00001f || values.w < 0.0f,
                       stripe == 0u && (after.x != as_type<uint>(v.x) ||
                                       after.y != 0u || after.w != 0u));
        checksum += index;
    }
    uint n = simd_sum(32u), total = simd_sum(checksum);
    stats = simd_sum(stats);
    errors = simd_sum(errors);
    checks = simd_sum(checks);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, total, width), stats, errors, checks, sample};
}
