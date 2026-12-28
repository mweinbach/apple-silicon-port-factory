// dxc -T ps_6_6 -E checked_pair -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.checked_pair.dxil indexed_draw.checked_channels.hlsl
// dxc -T ps_6_6 -E checked_triple -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.checked_triple.dxil indexed_draw.checked_channels.hlsl
#include "indexed_draw.hlsl"

SamplerState linesSampler : register(s1);

float4 colors(Vertex v) {
    float4 sum = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint id = jobs.Load(i * 4) + bias;
        Texture2D<float4> t = tiles[NonUniformResourceIndex(id)];
        float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
        sum += t.SampleGrad(linesSampler, v.uv, dx, dy);
        sum += t.SampleGrad(linesSampler, v.uv.yx, dx, dy);
        sum += t.SampleGrad(linesSampler, -v.uv, dx, dy);
        sum += t.SampleGrad(pointSampler, v.uv, -dy, dx);
    }
    return sum;
}

// Both entries sample all views. Changing the last consumer must change
// the common prefix of the line filter, including its null return.
float4 checked_pair(Vertex v) : SV_Target {
    return float4(colors(v).rg, -2, 1);
}

float4 checked_triple(Vertex v) : SV_Target {
    return float4(colors(v).rgb, 1);
}
