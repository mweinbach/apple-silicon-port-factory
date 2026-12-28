// dxc -T cs_6_5 -E CS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo anisotropy.cs.dxil anisotropy.hlsl
Texture2D<float4> image : register(t0);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);

[numthreads(1, 1, 1)]
void CS()
{
    float2 uv = float2(0.5, 0.5);
    report[0] = float4(image.SampleLevel(state, uv, 0).xy,
                       image.SampleLevel(state, uv, 1.25).x,
                       image.SampleLevel(state, uv, 9).x);
    report[1] = image.SampleGrad(state, uv, float2(0.5, 0), float2(0, 0.0625));
}
