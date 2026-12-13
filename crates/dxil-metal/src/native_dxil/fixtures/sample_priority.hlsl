// dxc -T cs_6_6 -E SamplePriority -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sample_priority.dxil sample_priority.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
Texture2D<float4> c : register(t2);
Texture2D<float4> d : register(t3);
StructuredBuffer<float4> scores : register(t4);
SamplerState state : register(s0);
RWStructuredBuffer<float4> dst : register(u0);
groupshared uint exchange[32];

[numthreads(32, 1, 1)]
void SamplePriority(uint id : SV_GroupIndex) {
    exchange[id] = id;
    GroupMemoryBarrierWithGroupSync();
    uint start = exchange[id ^ 1] ^ 1;
    [loop] for (uint j = 0; j < 4; ++j) {
        float4 s = scores[(start + j) & 31];
        float highest = max(max(s.x, s.y), max(max(s.z, s.w), 0.0f));
        float2 uv = (float2(id & 3, j) + 0.5f) * 0.25f;
        float4 v = float4(-1, -2, -3, -4);
        [branch] if (s.x == highest) {
            v = a.SampleLevel(state, uv, 0);
        } else [branch] if (s.y == highest) {
            v = b.SampleLevel(state, uv, 0);
        } else [branch] if (s.z == highest) {
            v = c.SampleLevel(state, uv, 0);
        } else [branch] if (s.w == highest) {
            v = d.SampleLevel(state, uv, 0);
        }
        dst[id * 4 + j] = v;
    }
}
