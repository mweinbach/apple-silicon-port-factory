// dxc -T ps_6_5 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_lod.ps.dxil sampler_lod.hlsl
// dxc -T ps_6_5 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -DPLAIN -Fo sampler_plain.ps.dxil sampler_lod.hlsl
Texture2D<float4> image : register(t0);
Texture2D<float> depth : register(t1);
SamplerState state : register(s0);
SamplerComparisonState compare : register(s1);
SamplerComparisonState explicitCompare : register(s2);

void PS(float4 pos : SV_Position, out float4 color : SV_Target0, out float4 test : SV_Target1)
{
    // An 8 by 1 texel footprint on a 16 by 16 view.
    float2 uv = pos.xy * float2(0.5, 0.0625);
    color.x = image.Sample(state, uv).x;
#ifdef PLAIN
    color.y = image.SampleLevel(state, uv, 0).x;
    color.z = image.SampleLevel(state, uv, -20).x;
#else
    color.y = image.SampleBias(state, uv, 1).x;
    color.z = image.SampleBias(state, uv, -1).x;
#endif
    color.w = image.SampleLevel(state, uv, 1.25).x;
    test = float4(depth.SampleCmp(compare, uv, 0.5),
                  depth.SampleCmpLevelZero(compare, uv, 0.5),
                  depth.SampleCmpLevelZero(explicitCompare, uv, 0.5),
                  image.SampleLevel(state, uv, 20).x);
}
