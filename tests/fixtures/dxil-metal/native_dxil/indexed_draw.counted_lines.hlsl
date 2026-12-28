// dxc -T ps_6_6 -E counted_lines -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.counted_lines.dxil indexed_draw.counted_lines.hlsl
#include "indexed_draw.hlsl"

SamplerState linesSampler : register(s1);

// A lane can finish one trip ahead of its neighbor. Both must reach
// the derivative after the loop, even with a zero-trip bypass.
float4 counted_lines(Vertex v) : SV_Target {
    float4 result = 0;
    bool odd = (uint(v.position.x) & 1u) != 0;
    if (job != 0) {
        uint i = 0;
        [loop] do {
            uint id = jobs.Load(i * 4) + bias;
            Texture2D<float4> a = tiles[NonUniformResourceIndex(id)];
            Texture2D<float4> b = tiles[NonUniformResourceIndex(id ^ 1u)];
            float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
            result += a.SampleGrad(linesSampler, v.uv, dx, dy);
            result += a.SampleGrad(linesSampler, v.uv.yx, dx, dy);
            result += a.SampleGrad(linesSampler, -v.uv, dx, dy);
            result += b.SampleGrad(pointSampler, v.uv, -dy, dx);
            ++i;
        } while (i < job && (odd || result.w < 2));
    }
    return float4(result.rgb, ddx_fine(result.r));
}
