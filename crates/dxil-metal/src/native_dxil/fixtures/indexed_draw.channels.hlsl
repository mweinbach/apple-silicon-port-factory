// for s in channels drifting replaceone; do dxc -T ps_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.channels.hlsl; done
#include "indexed_draw.hlsl"

// Each run visits a possibly partial group in reverse order. The
// arithmetic stays exact for the small integer colors used by the draw.
float4 walk(Vertex v, bool drift, bool overwrite) {
    uint odd = uint(v.position.x) & 1;
    uint count = (mode + (odd & side)) & 15;
    uint base = (v.stream - 7u) + bias;
    float2 uv = float2(0.25f + 0.5f * float(odd), 0.5f);
    float4 sum = 0.0f;
    [loop] for (uint i = 0; i < count; ++i) {
        uint j = count - 1 - i;
        uint reg = base + (j >> 2);
        float2 pos = uv;
        if (drift) pos.x = 0.25f + 0.5f * float(j & 1);
        float4 texel = tiles[NonUniformResourceIndex(reg)].SampleLevel(pointSampler, pos, 0);
        float channels[4] = {texel.x, texel.y, texel.z, texel.w};
        if (overwrite && i == 1) channels[side & 3] = 127.0f;
        float value = channels[j & 3u];
        sum += float4(value, value * float(j + 1), value * float(i + 1), 1.0f);
    }
    return sum;
}

float4 channels(Vertex v) : SV_Target { return walk(v, false, false); }
// Same register, different coordinate. Each iteration must sample it.
float4 drifting(Vertex v) : SV_Target { return walk(v, true, false); }
// A fifth store aliases the local channels across a control-flow edge.
float4 replaceone(Vertex v) : SV_Target { return walk(v, false, true); }
