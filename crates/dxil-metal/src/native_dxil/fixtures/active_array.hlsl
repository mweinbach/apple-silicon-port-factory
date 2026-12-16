// dxc -T cs_6_6 -E ActiveArray -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo active_array.dxil active_array.hlsl
Texture2DArray<float4> layers : register(t0);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);
cbuffer Settings : register(b0) { uint enabled; };

[numthreads(32, 1, 1)]
void ActiveArray(uint id : SV_GroupIndex) {
    if (!enabled) return;
    float2 uv = float2(id & 7, id >> 3) * 0.25f - 0.125f;
    float z = float(id & 7) - 1.5f;
    float4 a = layers.SampleLevel(state, float3(uv, z), 0);
    float4 b = layers.SampleLevel(state, float3(uv.yx, z), 0);
    float4 c = layers.SampleLevel(state, float3(uv + 0.25f, z), 0);
    float4 d = layers.SampleLevel(state, float3(uv.x + a.x, uv.y, z), 0);
    report[id * 4] = a;
    report[id * 4 + 1] = b;
    report[id * 4 + 2] = c;
    report[id * 4 + 3] = d;
}
