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

#define PF_VOLUME_TERMS
namespace terms {
#include "volume_weights.metal"
}
#define PF_VOLUME_FMA
namespace both {
#include "volume_weights.metal"
}
#undef PF_VOLUME_FMA
#define PF_VOLUME_PLANES
namespace planes {
#include "volume_weights.metal"
}
#define PF_VOLUME_FMA
namespace hybrid {
#include "volume_weights.metal"
}
#undef PF_VOLUME_FMA
#undef PF_VOLUME_PLANES
#undef PF_VOLUME_TERMS

struct Output {
    uint4 exact, original, expanded, first, wide_first, wrong, echo;
    uint4 points, shifted, coverage, fused, unchecked;
    uint4 terms, both, special, support;
    uint4 planeColor, hybridColor, planeSpecial, hybridSpecial, planeMask;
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
    out.terms = as_type<uint4>(terms::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0), read));
    out.both = as_type<uint4>(both::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0), read));

    out.planeColor = as_type<uint4>(planes::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0), read));
    out.hybridColor = as_type<uint4>(hybrid::pf_volume_taps(PFRgbSum<44>{}, x, y, z, float4(0), read));

    // The inactive tap must never run. Inactive values in the sum alias
    // the first positive tap. A zero weight alone cannot suppress a NaN.
    uint axes = i & 7u;
    uint tagged = (i >> 3u) & 7u;
    uint seen = 0u, calls = 0u;
    float nan_value = as_type<float>(0x7fc01234u);
    float infinity = as_type<float>(0x7f800000u);
    auto special = [&](uint3 t) {
        uint n = t.x + 2u * t.y + 4u * t.z;
        seen |= 1u << n;
        calls += 1u;
        if (n & ~axes) return float4(nan_value);
        float r = n == 0u ? infinity : 1.0f;
        return float4(r, n == tagged ? nan_value : r, float(n == tagged), 1.0f);
    };
    Axis a0 = {int2(0, 1), (axes & 1u) ? 128u : 0u};
    Axis a1 = {int2(0, 1), (axes & 2u) ? 128u : 0u};
    Axis a2 = {int2(0, 1), (axes & 4u) ? 128u : 0u};
    float4 edge = terms::pf_volume_taps(PFRgbSum<44>{}, a0, a1, a2, float4(0), special);
    out.special = as_type<uint4>(edge);
    PFRgbSum<44> invalid = {};
    pf_packed_add(invalid, float4(1), 1u << 24u);
    pf_packed_add(invalid, float4(nan_value), 0u);
    out.support = uint4(seen, calls, as_type<uint>(pf_packed_result(invalid).x), tagged);

    seen = calls = 0u;
    out.planeSpecial = as_type<uint4>(planes::pf_volume_taps(PFRgbSum<44>{}, a0, a1, a2, float4(0), special));
    out.planeMask.xy = uint2(seen, calls);
    seen = calls = 0u;
    out.hybridSpecial = as_type<uint4>(hybrid::pf_volume_taps(PFRgbSum<44>{}, a0, a1, a2, float4(0), special));
    out.planeMask.zw = uint2(seen, calls);
    results[i] = out;
}
