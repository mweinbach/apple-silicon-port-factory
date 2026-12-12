#include <metal_stdlib>
using namespace metal;
#include "rgb.metal"
struct Axis { int2 p; uint f; };
#include "volume_weights.metal"

struct Output {
    uint4 exact, original, expanded, first, wide_first, wrong, echo;
};

kernel void test_volume(texture3d<float> packed [[texture(0)]],
                        texture3d<float> wide [[texture(1)]],
                        const device uint4* input [[buffer(0)]],
                        device Output* results [[buffer(1)]],
                        uint i [[thread_position_in_grid]]) {
    constexpr sampler linear(coord::normalized, address::clamp_to_edge, filter::linear, mip_filter::none);
    uint4 v = input[i];
    int3 p = int3(v.xyz >> 8);
    uint3 f = v.xyz & 255u;
    Axis x = {int2(p.x, p.x+1), f.x};
    Axis y = {int2(p.y, p.y+1), f.y};
    Axis z = {int2(p.z, p.z+1), f.z};
    float3 u = float3(v.xyz + uint3(128u)) / (256.0f * float(packed.get_width()));
    auto read = [&](uint3 t) { return packed.read(t, 0u); };
    // Use the compiler helper without changing its precision or tap order.
    auto ans = pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0.0f), read);
    auto a = packed.sample(linear, u, level(0.0f));
    auto b = wide.sample(linear, u, level(0.0f));
    Output out;
    out.exact = as_type<uint4>(ans);
    out.original = as_type<uint4>(a);
    out.expanded = as_type<uint4>(b);
    out.first = as_type<uint4>(packed.read(uint3(p), 0u));
    out.wide_first = as_type<uint4>(wide.read(uint3(p), 0u));
    out.wrong = as_type<uint4>(float4(half4(ans)));
    out.echo = v;
    results[i] = out;
}
