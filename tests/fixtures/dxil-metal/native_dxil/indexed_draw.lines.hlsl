// dxc -T ps_6_6 -E lines -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.lines.dxil indexed_draw.lines.hlsl
#include "indexed_draw.hlsl"

// On a two-texel row these explicit horizontal footprints span one,
// two and four texels. Reversing a two-tap line reverses its offsets.
float4 lines(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 zero = float2(0, 0);
    return float4(t.SampleGrad(pointSampler, v.uv, float2(0.5, 0), zero).r,
                  t.SampleGrad(pointSampler, v.uv, float2(1, 0), zero).r,
                  t.SampleGrad(pointSampler, v.uv, float2(-1, 0), zero).r,
                  t.SampleGrad(pointSampler, v.uv, float2(2, 0), zero).r);
}
