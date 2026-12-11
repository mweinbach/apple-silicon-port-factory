// for s in idle active leaked products; do dxc -T ps_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.inert.hlsl; done
#include "indexed_draw.hlsl"

// A repeated level sampled in descending component order. A true edge
// consumes a second checked slot. The false edge carries the accumulator.
float4 accumulate(Vertex v, bool observable, bool exportBalance, bool growing) {
    uint odd = uint(v.position.x) & 1;
    uint count = (mode + (odd & side)) & 15;
    uint base = (v.stream - 7u) + bias;
    float2 uv = float2(0.25f + 0.5f * float(odd), 0.5f);
    float4 sum = 0;
    float balance = 1.0f;
    [loop] for (uint i = 0; i < count; ++i) {
        uint j = count - 1 - i;
        uint reg = base + (j >> 2);
        float4 texel = tiles[NonUniformResourceIndex(reg)].SampleLevel(pointSampler, uv, 0);
        float cs[4] = {texel.x, texel.y, texel.z, texel.w};
        float x = cs[j & 3u];
        float w = saturate(x * 2.0f) * balance;
        float retention = saturate(1.0f - saturate((x - 0.5f) * 2.0f));
        balance *= growing ? 1.0f + retention : retention;
        if (observable) sum.w += 1.0f;
        [branch] if (w > 0.125f) {
            float4 source = tiles[NonUniformResourceIndex(base + 16u + (j & 3u))].SampleLevel(pointSampler, uv, 0);
            sum += float4(source.x, w, w * float(j + 1), 1.0f);
        }
    }
    return exportBalance ? float4(sum.xyz, balance) : sum;
}

float4 idle(Vertex v) : SV_Target { return accumulate(v, false, false, false); }
float4 active(Vertex v) : SV_Target { return accumulate(v, true, false, false); }
float4 leaked(Vertex v) : SV_Target { return accumulate(v, false, true, false); }
float4 products(Vertex v) : SV_Target { return accumulate(v, false, false, true); }
