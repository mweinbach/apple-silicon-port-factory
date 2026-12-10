// for e in chain bypass; do dxc -T ps_6_6 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$e.dxil" indexed_draw.chain.hlsl; done
#include "indexed_draw.hlsl"

// The next lookup is reached only through the previous one. The gradient
// stays the same even when the first view is null or the next one changes.
float4 chain(Vertex v) : SV_Target {
    uint base = 24 + v.stream + bias;
    uint pixel = uint(v.position.x);
    uint odd = pixel & 1;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base + odd)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base + (odd ^ 1))];
    float2 x = float2(asfloat(mode), 0);
    float2 y = float2(0, asfloat(side));
    float r = a.SampleGrad(pointSampler, v.uv, x, y).r;
    [branch] if (pixel == 0) return float4(r, -1, -2, -3);
    float g = b.SampleGrad(pointSampler, v.uv, x, y).r;
    [branch] if (pixel == 2) return float4(r, g, -2, -3);
    return float4(r, g, a.SampleGrad(pointSampler, 1 - v.uv, x, y).r,
                        b.SampleGrad(pointSampler, 1 - v.uv, x, y).r);
}

// A join must not use the plan made only in the taken arm.
float4 bypass(Vertex v) : SV_Target {
    uint base = 24 + v.stream + bias;
    uint odd = uint(v.position.x) & 1;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base + odd)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base + (odd ^ 1))];
    float2 x = float2(asfloat(mode), 0);
    float2 y = float2(0, asfloat(side));
    float r = -1;
    [branch] if (odd) r = a.SampleGrad(pointSampler, v.uv, x, y).r;
    return float4(r, b.SampleGrad(pointSampler, v.uv, x, y).r,
                     a.SampleGrad(pointSampler, 1 - v.uv, x, y).r,
                     b.SampleGrad(pointSampler, 1 - v.uv, x, y).r);
}
