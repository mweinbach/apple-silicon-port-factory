// dxc -T ps_6_6 -E twolines -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.twolines.dxil indexed_draw.twolines.hlsl
#include "indexed_draw.hlsl"

// Two independent gradient pairs. On the ramp fixture, reversing X
// exchanges the two equal-weight taps in the second pair.
float4 twolines(Vertex v) : SV_Target {
    uint base = 24 + v.stream + bias;
    uint odd = uint(v.position.x) & 1;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base + odd)];
    Texture2D<float4> b = tiles[NonUniformResourceIndex(base + (odd ^ 1))];
    float2 x = float2(asfloat(mode), 0);
    float2 y = float2(0, asfloat(side));
    return float4(a.SampleGrad(pointSampler, v.uv, x, y).r,
                  b.SampleGrad(pointSampler, v.uv, x, y).r,
                  a.SampleGrad(pointSampler, 1 - v.uv, -x, y).r,
                  b.SampleGrad(pointSampler, 1 - v.uv, -x, y).r);
}
