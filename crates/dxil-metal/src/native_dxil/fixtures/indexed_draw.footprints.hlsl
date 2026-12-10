// for e in footprints apart; do dxc -T ps_6_6 -E "$e" -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo "indexed_draw.$e.dxil" indexed_draw.footprints.hlsl; done
#include "indexed_draw.hlsl"

// The two views need not have the same dimensions or even both be bound.
// Reverse the order on alternate pixels to exercise a null first lookup.
float4 footprints(Vertex v) : SV_Target {
    uint base = 24 + v.stream + bias;
    uint odd = uint(v.position.x) & 1;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base + odd)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base + (odd ^ 1))];
    float2 x = float2(asfloat(mode), 0);
    float2 y = float2(0, asfloat(side));
    return float4(a.SampleGrad(pointSampler, v.uv, x, y).r,
                  b.SampleGrad(pointSampler, v.uv, x, y).r,
                  a.SampleGrad(pointSampler, 1 - v.uv, x, y).r,
                  b.SampleGrad(pointSampler, 1 - v.uv, x, y).r);
}

// The same gradients in different blocks are not one computation.
// The third and fourth samples each differ in just one component.
float4 apart(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 x = float2(asfloat(mode), 0);
    float2 y = float2(0, asfloat(side));
    float a = t.SampleGrad(pointSampler, v.uv, x, y).r;
    [branch] if (a < 0) return a;
    return float4(a,
                  t.SampleGrad(pointSampler, 1 - v.uv, x, y).r,
                  t.SampleGrad(pointSampler, v.uv, -x, y).r,
                  t.SampleGrad(pointSampler, v.uv, x, -y).r);
}
