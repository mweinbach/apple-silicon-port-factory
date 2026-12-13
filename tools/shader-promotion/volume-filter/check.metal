#include <metal_stdlib>
using namespace metal;
#include "rgb.metal"
struct Axis { int2 p; uint f; };
#include "volume_weights.metal"
namespace guarded {
#define PF_VOLUME_FMA
#include "volume_weights.metal"
#undef PF_VOLUME_FMA
}

struct Output {
    uint4 exact, original, expanded, first, wide_first, wrong, echo;
    uint4 points, shifted, coverage, fused, unchecked;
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
    // The same compiler helper decides which neighbors have positive weight.
    // Explicit offsets in sample() must be constant expressions.
    constexpr sampler point(coord::normalized, address::clamp_to_edge, filter::nearest, mip_filter::none);
    float3 size(packed.get_width(), packed.get_height(), packed.get_depth());
    float3 origin = (float3(p) + 0.5f) / size;
    uint mask = 0u, visits = 0u;
    auto fetch = [&](uint3 t) {
        uint3 d = t - uint3(p);
        ++visits;
        if (any(d > 1u)) {
            mask |= 0x100u;
            return float4(0.0f);
        }
        uint bit = d.x + 2u * d.y + 4u * d.z;
        mask |= 1u << bit;
        switch (bit) {
            case 0: return packed.sample(point, origin, level(0.0f), int3(0, 0, 0));
            case 1: return packed.sample(point, origin, level(0.0f), int3(1, 0, 0));
            case 2: return packed.sample(point, origin, level(0.0f), int3(0, 1, 0));
            case 3: return packed.sample(point, origin, level(0.0f), int3(1, 1, 0));
            case 4: return packed.sample(point, origin, level(0.0f), int3(0, 0, 1));
            case 5: return packed.sample(point, origin, level(0.0f), int3(1, 0, 1));
            case 6: return packed.sample(point, origin, level(0.0f), int3(0, 1, 1));
            case 7: return packed.sample(point, origin, level(0.0f), int3(1, 1, 1));
        }
        mask |= 0x200u;
        return float4(0.0f);
    };
    auto points = pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0.0f), fetch);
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
    out.points = as_type<uint4>(points);
    out.shifted = as_type<uint4>(packed.sample(point, origin, level(0.0f), int3(1, 0, 0)));
    out.coverage = uint4(mask, visits, i, ~i);
    auto fused = guarded::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0.0f), read);
    out.fused = as_type<uint4>(fused);
    out.unchecked = uint4(0u);
    if (v.w == 0xffffffffu) {
        // Only the two fully active boundary probes evaluate this control.
        float3 w = float3(f) * 0x1p-8f;
        auto row = [&](uint j, uint k) {
            uint3 t = uint3(p) + uint3(0, j, k);
            float4 a = read(t);
            return fma(read(t + uint3(1, 0, 0)) - a, float4(w.x), a);
        };
        float4 a00 = row(0, 0), a01 = row(0, 1);
        float4 lo = fma(row(1, 0) - a00, float4(w.y), a00);
        float4 hi = fma(row(1, 1) - a01, float4(w.y), a01);
        out.unchecked = as_type<uint4>(fma(hi - lo, float4(w.z), lo));
    }
    results[i] = out;
}
