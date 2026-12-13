#include <metal_stdlib>
using namespace metal;
#include "accumulator.metal"
#include "packed.metal"
#include "plane_weights.metal"

struct Input {
    uint4 values[4];
    uint4 config;
};
struct Output {
    uint4 color, unchecked, check;
};

kernel void plane(device const Input* rows [[buffer(0)]],
                  device Output* results [[buffer(1)]],
                  uint i [[thread_position_in_grid]]) {
    device const Input& row = rows[i];
    uint x = row.config.x, y = row.config.y;
    uint mask = 0u, visits = 0u;
    auto tap = [&](uint u, uint v) {
        uint n = u + 2u * v;
        mask |= 1u << n;
        visits += 1u;
        return as_type<float4>(row.values[n]);
    };
    float4 out = pf_plane_weights(x, y, row.config.z != 0u, tap);
    // Deliberately skip the exponent proof in the separate control.
    float4 a = as_type<float4>(row.values[0]);
    float4 b = x ? as_type<float4>(row.values[1]) : a;
    float4 c = y ? as_type<float4>(row.values[2]) : a;
    float4 d = x && y ? as_type<float4>(row.values[3]) : a;
    float4 fx(float(x) * 0x1p-8f), fy(float(y) * 0x1p-8f);
    float4 top = fma(b - a, fx, a);
    float4 bottom = fma(d - c, fx, c);
    float4 control = fma(bottom - top, fy, top);
    results[i] = {as_type<uint4>(out), as_type<uint4>(control), uint4(mask, visits, i, row.config.w)};
}
