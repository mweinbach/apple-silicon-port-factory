#include <metal_stdlib>
using namespace metal;
#include "original.metal"

struct PFEigen { float2 axis; float major2; float area; };
static __attribute__((noinline)) PFEigen pf_eigen(float2 x, float2 y) {
#include "ellipse_bounded.metal"
    return {axis, major2, area};
}
#include "square.metal"

struct Squares {
    uint4 origin, footprint, cover, negative, first_bad, sample, plane;
};

static uint hash_word(uint a) {
    a ^= a >> 16;
    a *= 0x7feb352du;
    a ^= a >> 15;
    a *= 0x846ca68bu;
    return a ^ (a >> 16);
}

static float4 vectors(uint word, uint shift) {
    uint r = hash_word(word);
    uint bits = word & 0x007fffffu;
    float h = as_type<float>(0x3f000000u | bits);
    float4 raw = as_type<float4>(uint4(r, hash_word(r), hash_word(r + 1), hash_word(r + 2)));
    switch (word >> 22) {
        case 0: case 1:
            return float4(h, 0.0f, 0.0f, 0.0f);
        case 2: case 3:
            return float4(as_type<float>(bits), -as_type<float>(bits), 0.0f, 0.0f);
        case 4: case 5: {
            uint e = 254u - shift + (r & 1u);
            return float4(as_type<float>((e << 23) | bits), 0.0f, h, h);
        }
        case 6:
            return raw;
        case 7:
            return float4(h, h, -h, as_type<float>(0x3effffffu + bits));
        case 8:
            return as_type<float4>(as_type<uint4>(raw) & 0x80000000u);
        case 9:
            // This minor component is normal until division by the
            // texture size. Moving that division past ldexp loses FTZ.
            return float4(1.5f, as_type<float>(0x01000000u | bits), 0.0f, 0.0f);
        case 10:
            return float4(h, as_type<float>(0x14800000u + bits), 0.0f, h);
        case 11:
            return float4(as_type<float>(0x7fc00000u | bits), h, raw.zw);
        case 12:
            return float4(as_type<float>(((127u - shift) << 23) + (word % 3u) - 1u), 0, 0, 0);
        case 13:
            return float4(raw.xy, INFINITY, h);
        case 14:
            return float4(h, -h, -h, h);
        default:
            return float4(raw.xy, h, raw.w);
    }
}

static uint4 packed(PFFootprint fp) {
    return uint4(as_type<uint2>(fp.span), as_type<uint>(fp.lod), fp.taps);
}

kernel void check_squares(constant uint2& params [[buffer(0)]],
                          device Squares* out [[buffer(1)]],
                          uint tid [[thread_position_in_grid]],
                          uint lane [[thread_index_in_simdgroup]],
                          uint width [[threads_per_simdgroup]]) {
    uint4 errors = 0u, cover = 0u, negative = 0u, sample = 0u;
    uint4 first_bad = ~0u, plane = 0u;
    uint first = params.x + tid * 32u;
    uint checksum = 0u;
#pragma clang loop unroll(disable)
    for (uint j = 0; j < 32u; ++j) {
        uint i = first + j;
        uint shift = 1u + ((i >> 2u) % 15u);
        uint size = 1u << shift;
        float4 v = vectors(i, shift);
        auto original = pf_footprint(0xb2000000u, float2(float(size)), v.xy, v.zw);
        auto p = pf_square_plan(v.xy, v.zw);
        auto current = pf_square(p, size, v.xy, v.zw);
        uint4 before = packed(original), after = packed(current);
#if defined(PF_SCALED_LINE)
        // This is the exact expression in the dedicated plane helper.
        // Check both positions and the raw LOD, including nonfinite values.
        float2 extent = float2(float(size));
        PFFootprint one = {pf_line_lod(v.xy * extent, v.zw * extent), float2(0), 1u};
        auto shared = pf_square(PFSquarePlan{float2(0), 0.0f, 129, 128}, size, v.xy, v.zw);
        plane += uint4(packed(one) != packed(shared));
#endif
        bool4 bad = before != after;
        errors += uint4(bad);
        first_bad = min(first_bad, select(uint4(~0u), uint4(i), bad));
        if (j == 0u) sample = after;
        cover += uint4(original.taps == 1u, original.taps == 2u,
                       !isfinite(original.lod), p.power + int(shift) > 128);
        if (p.power + int(shift) <= 128) {
            float2 naive = ldexp(p.axis, int2(p.power));
            bool changed = any(as_type<uint2>(naive) != before.xy);
            negative += uint4(changed, changed && (i >> 22) == 9u,
                              changed && original.taps == 2u, (i >> 22) == 9u);
        }
        checksum += i;
    }
    uint n = simd_sum(32u), sum = simd_sum(checksum);
    errors = simd_sum(errors);
    plane = simd_sum(plane);
    cover = simd_sum(cover);
    negative = simd_sum(negative);
    first_bad = simd_min(first_bad);
    if (lane == 0u)
        out[tid / width] = {uint4(first, n, sum, width), errors, cover, negative, first_bad, sample, plane};
}
