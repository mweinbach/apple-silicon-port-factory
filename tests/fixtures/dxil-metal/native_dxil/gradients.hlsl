// dxc -T cs_6_5 -E Gradients -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gradients.dxil gradients.hlsl
Texture2D<float4> single : register(t0);
Texture2DArray<float4> layers : register(t1);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(4, 2, 1)]
void Gradients(uint3 id : SV_DispatchThreadID)
{
    float2 uv = (float2(id.xy) + 0.5) / float2(4, 2);
    float2 dx = float2(id.x & 1 ? 0.5 : 0.25, 0);
    float2 dy = float2(0, id.y ? 1.0 : 0.5);
    float4 a = single.SampleGrad(state, uv, dx, float2(0, 0.5));
    float4 b = layers.SampleGrad(state, float3(uv, id.x - 0.5),
                                  float2(0.25, 0), dy, int2(1, 0));
    report[id.y * 4 + id.x] = float4(a.xy, b.zw);
}
