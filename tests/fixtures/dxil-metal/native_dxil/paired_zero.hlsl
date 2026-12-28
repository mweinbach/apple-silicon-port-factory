// dxc -T cs_6_6 -E Paired -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo paired_zero.dxil paired_zero.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
SamplerState first : register(s0);
SamplerState second : register(s1);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(32,1,1)]
void Paired(uint id : SV_GroupIndex) {
    float2 uv = (float2(id & 7, id >> 3) - float2(2, 1)) * 0.25f + 0.125f;
    float2 edge = float2(0.5f - 1.0f/1024.0f, 0.5f - 1.0f/512.0f);
    float4 c0 = a.SampleLevel(first, edge, 0);
    float4 c1 = a.SampleLevel(first, uv, 0);
    float4 c2 = b.SampleLevel(second, uv.yx, 0);
    float4 c3 = b.SampleLevel(second, 1.0f - uv, 0);
    float4 c4 = a.SampleLevel(first, uv.yx + c3.xy, 0);
    float4 c5 = a.SampleLevel(first, edge.yx, 0);
    float4 c6 = b.SampleLevel(second, uv + c1.xy, 0);
    float4 c7 = b.SampleLevel(second, edge, 0);
    report[8*id] = c0;
    report[8*id+1] = c1;
    report[8*id+2] = c2;
    report[8*id+3] = c3;
    report[8*id+4] = c4;
    report[8*id+5] = c5;
    report[8*id+6] = c6;
    report[8*id+7] = c7;
}
