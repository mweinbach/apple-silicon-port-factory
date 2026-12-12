#include <metal_stdlib>
using namespace metal;
#pragma clang fp contract(off)
#include "weighted.metal"
#include "line_blends.metal"
struct Blends { uint4 origin, midpoint, blend, sample, stats, example, trials; };

static __attribute__((noinline)) float4 old(float4 a, float4 b, float f) {
    return pf_weighted(a, b, f);
}

static uint hashword(uint x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}

kernel void check_blends(constant uint2& params [[buffer(0)]],
                         device Blends* out [[buffer(1)]],
                         uint tid [[thread_position_in_grid]],
                         uint lane [[thread_index_in_simdgroup]],
                         uint width [[threads_per_simdgroup]]) {
    uint4 midpoint = 0u, blend = 0u, sample = 0u, stats = 0u;
    uint4 example = 0u, trials = 0u;
    uint first = params.x + tid * 128u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0; j < 128u; j += 4u) {
        uint index = first + j;
        uint4 word = index + uint4(0, 1, 2, 3);
        float4 a, b;
        uint h = hashword(index);
        if (params.y == 0u) {
            a = float4(as_type<half4>(ushort4(word >> 16)));
            b = float4(as_type<half4>(ushort4(word)));
        } else if (params.y == 1u) {
            a = as_type<float4>(word);
            b = as_type<float4>(uint4(h, index + 1u, word.y ^ 0x80000000u, word.w));
        } else {
            a = as_type<float4>((word & 0x817fffffu) | (h & 0x80000000u));
            b = as_type<float4>((uint4(h, h * 9u, h * 19u, h * 73u) & 0x81ffffffu));
        }
        // Positive weights strictly below one, including the smallest
        // positive normal and the predecessor of one.
        float f = as_type<float>(0x00800000u + hashword(h) % 0x3f000000u);
        if ((index & 28u) == 0u) f = as_type<float>(0x3f7fffffu);
        if ((index & 28u) == 4u) f = as_type<float>(0x00800000u);
        uint4 x = as_type<uint4>(old(a, b, 0.5f));
        uint4 y = as_type<uint4>(old(a, b, f));
        uint4 m = as_type<uint4>(pf_midpoint(a, b));
        uint4 t = as_type<uint4>(pf_between(a, b, f));
        uint4 naive = as_type<uint4>(a * 0.5f + b * 0.5f);
        float4 lo = min(abs(a), abs(b));
        float4 pos = b - a;
        float4 sum = a * (1.0f - f) + b * f;
        float4 noclamp = select(sum, fma(float4(f), -(a - b), a), abs(pos) <= lo);
        // Keep the previous specialization as a separate control.
        bool4 close = (abs(pos) <= lo) & (lo > 0.0f);
        float4 prior_mid = select(a * 0.5f + b * 0.5f, fma(float4(0.5f), pos, a), close);
        float4 prior = select(sum, fma(float4(f), pos, a), close);
        prior = select(prior, min(a, b), prior < min(a, b));
        prior = select(prior, max(a, b), prior > max(a, b));
        // Simply dropping the positive-bound guard loses a pair of -0s.
        float4 ignored_sign = select(sum, fma(float4(f), pos, a), abs(pos) <= lo);
        bool4 zero = (as_type<uint4>(a) == 0x80000000u) & (as_type<uint4>(b) == 0x80000000u);
        trials += uint4(any(as_type<uint4>(prior_mid) != m),
                        any(as_type<uint4>(prior) != t),
                        any(as_type<uint4>(noclamp) != y),
                        any(zero & (as_type<uint4>(ignored_sign) != y)));
        if (j == 0u) sample = m;
        if (any(x != m) || any(y != t)) {
            bool4 bad = (x != m) | (y != t);
            uint k = bad.x ? 0u : bad.y ? 1u : bad.z ? 2u : 3u;
            example = uint4(index + k, as_type<uint>(a[k]), as_type<uint>(b[k]), as_type<uint>(f));
        }
        midpoint += uint4(x != m);
        blend += uint4(y != t);
        stats += uint4(any(naive != x), any(isnan(a) | isnan(b)),
                       !(f > 0.0f && f < 1.0f), any(a == b));
        checksum += 4u * index + 6u;
    }
    uint n = simd_sum(128u), total = simd_sum(checksum);
    midpoint = simd_sum(midpoint);
    blend = simd_sum(blend);
    stats = simd_sum(stats);
    trials = simd_sum(trials);
    uint low = simd_min(example.w ? lane : width);
    example = simd_broadcast(example, min(low, width - 1u));
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, total, width), midpoint, blend, sample, stats, example, trials};
}
