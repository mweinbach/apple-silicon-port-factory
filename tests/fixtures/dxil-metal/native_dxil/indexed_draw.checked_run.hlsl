// dxc -T ps_6_6 -E checked_run -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.checked_run.dxil indexed_draw.checked_run.hlsl
#include "indexed_draw.hlsl"

SamplerState linesSampler : register(s1);

// The first five requests cover every suffix from one to five, in
// non-numeric order. The extra slot has a different upper bound in
// a 65-element range. It can be null independently of the run.
float4 checked_run(Vertex v) : SV_Target {
    float4 result = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint base = (jobs.Load(i * 4) + bias) << 3;
        float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
        float a = tiles[NonUniformResourceIndex(base | 4u)].SampleGrad(linesSampler, v.uv, dx, dy).r;
        float b = tiles[NonUniformResourceIndex(base | 2u)].SampleGrad(linesSampler, v.uv, dx, dy).r;
        float c = tiles[NonUniformResourceIndex(base | 1u)].SampleGrad(linesSampler, v.uv, dx, dy).r;
        float d = tiles[NonUniformResourceIndex(base | 5u)].SampleGrad(linesSampler, v.uv, dx, dy).r;
        float e = tiles[NonUniformResourceIndex(base | 3u)].SampleGrad(linesSampler, v.uv, dx, dy).r;
        float f = tiles[NonUniformResourceIndex(base)].SampleGrad(pointSampler, v.uv, -dy, dx).r;
        result += float4(a + 2 * b, c + 2 * d, e, f);
    }
    return result;
}
