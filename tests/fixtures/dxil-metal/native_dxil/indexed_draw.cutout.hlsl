// for entry in mixed_lines cutout early_cutout after_cutout loop_cutout; do dxc -T ps_6_6 -E "$entry" -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$entry.dxil" indexed_draw.cutout.hlsl; done
#include "indexed_draw.hlsl"

SamplerState lineFilter : register(s1);

// One fixed sampler sees both a repeated footprint and an unrelated
// gradient. The other sampler sees only the single isotropic call.
float4 shade_lines(Vertex v) {
    float4 result = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint id = jobs.Load(i * 4) + bias;
        [branch] if ((i & 1) == (uint(v.position.x) & 1)) {
            Texture2D<float4> t = tiles[NonUniformResourceIndex(id)];
            float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
            result += t.SampleGrad(lineFilter, v.uv, dx, dy);
            result += t.SampleGrad(lineFilter, v.uv.yx, dx, dy);
            result += t.SampleGrad(lineFilter, -v.uv, dx, dy);
            result += t.SampleGrad(lineFilter, 1 - v.uv, dx * 0.125, dy * 0.125);
            result += t.SampleGrad(pointSampler, v.uv, -dy, dx);
        }
    }
    return result;
}

float4 mixed_lines(Vertex v) : SV_Target { return shade_lines(v); }

float4 cutout(Vertex v) : SV_Target {
    float4 result = shade_lines(v);
    if (result.r < asfloat(mode)) discard;
    if (side) result.rg = result.gr;
    return result;
}

float4 early_cutout(Vertex v) : SV_Target {
    if (v.uv.x < asfloat(mode)) discard;
    return shade_lines(v);
}

float4 after_cutout(Vertex v) : SV_Target {
    float4 c = shade_lines(v);
    if (c.r < asfloat(mode)) discard;
    return c + ddx_fine(c.r);
}

float4 loop_cutout(Vertex v) : SV_Target {
    float4 c = shade_lines(v);
    [loop] for (uint k = 0; k < side; ++k)
        if ((asuint(c.r) ^ k) == mode) discard;
    return c;
}
