// dxc -T cs_6_6 -E ArrayZero -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo array_zero.dxil array_zero.hlsl
Texture2DArray<float4> layers : register(t0);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(32, 1, 1)]
void ArrayZero(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) - float2(2, 1)) * 0.25f + 0.125f;
    float z = float(id & 7) - 1.5f;
    float4 a = layers.SampleLevel(state, float3(uv, z), 0);
    float4 b = layers.SampleLevel(state, float3(uv.yx, z), 0, int2(-1, 1));
    float4 c = layers.SampleLevel(state, float3(uv, z + 1), 0, int2(1, 0));
    float4 d = layers.SampleLevel(state, float3(uv.x + a.x, uv.y, z), 0);
    report[5*id] = a;
    report[5*id+1] = b;
    report[5*id+2] = c;
    report[5*id+3] = d;
    report[5*id+4] = layers.SampleLevel(state, float3(uv, z), 1);
}
