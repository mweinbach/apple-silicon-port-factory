// dxc -T ps_6_6 -E checked_neighbors -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.checked_neighbors.dxil indexed_draw.checked_neighbors.hlsl
#include "indexed_draw.hlsl"

SamplerState linesSampler : register(s1);

// Views in a single unbounded range can have different null policies.
// A missing neighbor must still be detected when the first view is null.
float4 checked_neighbors(Vertex v) : SV_Target {
    float sum = 0;
    float red = 0;
    [loop] for (uint i = 0; i < job; ++i) {
        uint id = jobs.Load(i * 4) + bias;
        Texture2D<float4> t = tiles[NonUniformResourceIndex(id)];
        uint w, h, n;
        t.GetDimensions(0, w, h, n);
        uint m = min(i, uint(max(int(n) - 1, 0)));
        float p = 0;
        [branch] if ((w & 1) == 0) {
            uint width, height, count;
            t.GetDimensions(m, width, height, count);
            p = t.Load(int3(0, 0, m)).r + t.Load(int3(min(width, 1u), 0, m)).r;
        }
        [branch] if (w > 0) {
            uint width, height, count;
            t.GetDimensions(m, width, height, count);
            p += t.Load(int3(min(width, 1u), 0, m)).r;
        }
        sum += p;
        Texture2D<float4> b = tiles[NonUniformResourceIndex(id ^ 1u)];
        float2 dx = float2(v.uv.x, 0), dy = float2(0, v.uv.y);
        red += b.SampleGrad(linesSampler, v.uv, dx, dy).r;
        red += b.SampleGrad(linesSampler, v.uv.yx, dx, dy).r;
        red += b.SampleGrad(linesSampler, -v.uv, dx, dy).r;
        red += b.SampleGrad(pointSampler, v.uv, -dy, dx).r;
    }
    return float4(sum, red, ddx_fine(sum), 1);
}
