#include <metal_stdlib>
using namespace metal;

struct Result {
    uint4 point, nearest, center;
    uint4 line, plane, volume, neighbor;
};

kernel void filter_grid(texture3d<float> src [[texture(0)]],
                        device const uint4 *weights [[buffer(0)]],
                        device Result *out [[buffer(1)]],
                        uint i [[thread_position_in_grid]]) {
    constexpr sampler point(coord::normalized, address::clamp_to_edge, filter::nearest);
    constexpr sampler smooth(coord::normalized, address::clamp_to_edge, filter::linear);
    // Powers of two guarantee exact normalized coordinates. Exercise
    // every texel as an endpoint and eight footprints per disjoint cell.
    uint cell = i >> 3;
    uint3 base = 2u * uint3(cell & 31u, (cell >> 5) & 31u, cell >> 10);
    uint3 p = base + uint3(i & 1u, (i >> 1) & 1u, (i >> 2) & 1u);
    float3 center = (float3(p) + 0.5f) * 0x1p-6f;
    float3 origin = (float3(base) + 0.5f) * 0x1p-6f;
    float3 delta = float3(weights[i].xyz) * 0x1p-14f;
    out[i] = {
        as_type<uint4>(src.read(p, 0)),
        as_type<uint4>(src.sample(point, center, level(0.0f))),
        as_type<uint4>(src.sample(smooth, center, level(0.0f))),
        as_type<uint4>(src.sample(smooth, origin + float3(delta.x, 0.0f, 0.0f), level(0.0f))),
        as_type<uint4>(src.sample(smooth, origin + float3(delta.xy, 0.0f), level(0.0f))),
        as_type<uint4>(src.sample(smooth, origin + delta, level(0.0f))),
        as_type<uint4>(src.read(p ^ uint3(1, 0, 0), 0))
    };
}
