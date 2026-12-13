#include <metal_stdlib>
using namespace metal;

struct Observation {
    uint4 lower, upper, result;
};
struct Pair {
    Observation array_view, volume_view;
};

// Each contributing alpha bounds the number of factors of two required
// from the product of the two snapped weights. It is never returned as color.
inline Observation finish(float4 a, float4 b, uint q, uint z) {
    uint flags = uint(a.w < float(q + 1u)) | (uint(b.w < float(q + 1u)) << 1);
    float3 hi = max(a.xyz, b.xyz), lo = min(a.xyz, b.xyz);
    float3 delta = hi - lo;
    // Either lo >= hi/2 and the difference is exact, or delta is at
    // least hi/2 and the subtraction in the comparison is exact.
    flags |= uint(all(hi - delta == lo)) << 2;
    float3 color = fma(b.xyz - a.xyz, float(z) * 0x1p-8f, a.xyz);
    return {as_type<uint4>(a), as_type<uint4>(b), uint4(as_type<uint3>(color), flags)};
}

kernel void filter_planes(texture2d_array<float> layers [[texture(0)]],
                          texture3d<float> volume [[texture(1)]],
                          device const uint4 *queries [[buffer(0)]],
                          device Pair *out [[buffer(1)]],
                          uint i [[thread_position_in_grid]]) {
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear);
    uint4 p = queries[i];
    uint3 f = uint3(p.w, p.w >> 8, p.w >> 16) & 255u;
    uint q = ctz((f.x | 256u) * (f.y | 256u));
    float2 size(layers.get_width(), layers.get_height());
    float2 uv = (float2(p.xy) + 0.5f + float2(f.xy) * 0x1p-8f) / size;
    uint next = min(p.z + 1u, volume.get_depth() - 1u);
    float depth = float(volume.get_depth());
    float4 a = layers.sample(linear, uv, p.z, level(0.0f));
    float4 c = volume.sample(linear, float3(uv, (float(p.z) + 0.5f) / depth), level(0.0f));
    float4 b = a, d = c;
    if (f.z != 0u && p.z != next) {
        b = layers.sample(linear, uv, next, level(0.0f));
        d = volume.sample(linear, float3(uv, (float(next) + 0.5f) / depth), level(0.0f));
    }
    out[i] = {finish(a, b, q, f.z), finish(c, d, q, f.z)};
}
