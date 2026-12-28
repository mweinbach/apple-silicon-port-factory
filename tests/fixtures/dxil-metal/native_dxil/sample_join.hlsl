// dxc -T cs_6_6 -E SelectTexture -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sample_join.dxil sample_join.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
SamplerState state : register(s0);
RWStructuredBuffer<float4> dst : register(u0);
groupshared uint pairs[32];

[numthreads(32, 1, 1)]
void SelectTexture(uint id : SV_GroupIndex) {
    pairs[id] = id;
    GroupMemoryBarrierWithGroupSync();
    uint start = pairs[id ^ 1] ^ 1;
    [loop] for (uint j = 0; j < 4; ++j) {
        uint k = (start + j) & 3;
        float2 uv = (float2(id & 3, j) + 0.5f) * 0.25f;
        float4 v = float4(-1, -2, -3, -4);
        [branch] if (k == 1) {
            v = a.SampleLevel(state, uv, 0);
        } else [branch] if (k == 2) {
            v = b.SampleLevel(state, uv, 0);
        }
        dst[id * 4 + j] = v;
    }
}
