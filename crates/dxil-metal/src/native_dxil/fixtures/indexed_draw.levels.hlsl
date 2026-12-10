// dxc -T ps_6_6 -E levels -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.levels.dxil indexed_draw.levels.hlsl
#include "indexed_draw.hlsl"

// Test an explicit LOD supplied by the draw, a fractional LOD, and both
// clamped ends. The spatial offset on the fifth sample must stay literal.
float4 levels(Vertex v) : SV_Target {
    uint index = 24 + v.stream + bias + (uint(v.position.x) & 1);
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 uv = v.uv;
    return float4(t.SampleLevel(pointSampler, uv, asfloat(mode)).r,
                  t.SampleLevel(pointSampler, uv, 0.5).r,
                  t.SampleLevel(pointSampler, uv, -2, int2(0, 0)).r,
                  t.SampleLevel(pointSampler, uv, 15).r
                + t.SampleLevel(pointSampler, uv, 0, int2(1, 0)).r);
}
