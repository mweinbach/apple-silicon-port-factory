// dxc -T ps_6_6 -E filters -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.filters.dxil indexed_draw.filters.hlsl
#include "indexed_draw.hlsl"

// All possible indices come from the root CBV and a bounded read of jobs.
// A lane can skip a texture. An unbound skipped entry may veto preparation,
// but only an actual invalid selection is a guest fault.
SamplerState linesSampler : register(s1);

float4 filters(Vertex v) : SV_Target {
    float4 result = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint id = jobs.Load(i * 4) + bias;
        [branch] if ((i & 1) == (uint(v.position.x) & 1)) {
            Texture2D<float4> t = tiles[NonUniformResourceIndex(id)];
            float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
            result += t.SampleGrad(linesSampler, v.uv, dx, dy);
            result += t.SampleGrad(linesSampler, v.uv.yx, dx, dy);
            result += t.SampleGrad(linesSampler, -v.uv, dx, dy);
            result += t.SampleGrad(pointSampler, v.uv, -dy, dx);
            result += t.SampleLevel(linesSampler, v.uv, 0);
            result += t.SampleLevel(linesSampler, v.uv.yx, 2);
            result += t.SampleLevel(linesSampler, -v.uv, 4);
            result += t.SampleLevel(linesSampler, 1 - v.uv, 3);
        }
    }
    return result;
}
