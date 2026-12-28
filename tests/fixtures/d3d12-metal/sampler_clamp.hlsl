// dxc -T ps_6_5 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_clamp.ps.dxil sampler_clamp.hlsl
Texture2D<float4> image : register(t0);
Texture2D<float4> single : register(t1);
SamplerState uniformState : register(s0);
SamplerState choices[2] : register(s1);

void PS(float4 p : SV_Position, out float4 a : SV_Target0, out float4 b : SV_Target1)
{
    uint x = uint(p.x);
    float minimum = x == 0 ? 0.5 : x == 1 ? 1.25 :
                    x == 2 ? asfloat(0x3fa00001) : asfloat(0x40000001);
    if (p.y > 1)
        minimum = x == 0 ? -1 : x == 1 ? 0 : x == 2 ? 4 : asfloat(0x40800001);
    a = image.Sample(uniformState, p.xy, int2(0, 0), minimum);
    b = -5;
    [branch] if (p.y < 1) {
        // Use the pixel input itself so helpers have defined gradients.
        uint index = NonUniformResourceIndex(x & 1);
        b = single.SampleBias(choices[index], p.xy, -3, int2(0, 0), minimum);
    }
}
