// dxc -T ps_6_6 -E filtered_sizes -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.filtered_sizes.dxil indexed_draw.filtered_sizes.hlsl
#include "indexed_draw.hlsl"

SamplerState linesSampler : register(s1);

// Read dimensions on the same view as the samples. A null view,
// an absent mip and a base at a nonzero resource mip are distinct.
float4 filtered_sizes(Vertex v) : SV_Target {
    float4 result = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint id = jobs.Load(i * 4) + bias;
        [branch] if ((i & 1) == (uint(v.position.x) & 1)) {
            Texture2D<float4> t = tiles[NonUniformResourceIndex(id)];
            uint w, h, n, x, y, count;
            t.GetDimensions(0, w, h, n);
            t.GetDimensions((~id) & 1u, x, y, count);
            float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
            float red = t.SampleGrad(linesSampler, v.uv, dx, dy).r;
            red += t.SampleGrad(linesSampler, v.uv.yx, dx, dy).r;
            red += t.SampleGrad(linesSampler, -v.uv, dx, dy).r;
            red += t.SampleGrad(pointSampler, v.uv, -dy, dx).r;
            result += float4(w + 32 * h, x + 32 * y, n + 32 * count, red);
        }
    }
    return result;
}
