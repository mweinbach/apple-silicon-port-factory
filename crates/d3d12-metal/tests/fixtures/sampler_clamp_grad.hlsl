// dxc -T cs_6_5 -E CS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_clamp_grad.cs.dxil sampler_clamp_grad.hlsl
Texture2D<float4> image : register(t0);
SamplerState state : register(s0);
RWStructuredBuffer<float4> report : register(u0);

float red(float footprint, float minimum)
{
    // The first visible level is 8 by 8.
    return image.SampleGrad(state, 0.5, float2(footprint / 8, 0), float2(0, 0),
                            int2(0, 0), minimum).x;
}

[numthreads(1, 1, 1)]
void CS()
{
    report[0] = float4(red(0, -1), red(1, 0.5), red(1, 1.0 / 256), red(1, 1.25));
    report[1] = float4(red(1, asfloat(0x3fa00001)), red(1, 2),
                       red(1, asfloat(0x40000001)), red(2, -1));
}
