// dxc -T ps_6_5 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_shapes.dxil sampler_shapes.hlsl
Texture1D<float4> stripe : register(t0);
Texture1DArray<float4> lines : register(t1);
Texture2D<float4> plane : register(t2);
Texture2DArray<float4> planes : register(t3);
Texture3D<float4> volume : register(t4);
TextureCube<float4> cube : register(t5);
TextureCubeArray<float4> cubes : register(t6);
Texture2DArray<float> depth : register(t7);
SamplerState state : register(s0);
SamplerComparisonState compare : register(s1);

float4 PS(float4 p : SV_Position) : SV_Target
{
    float m = p.w;
    float4 v = stripe.Sample(state, p.x, 1, m);
    v += lines.SampleBias(state, p.xy, 0.25, -1, m);
    v += plane.Sample(state, p.xy, int2(1, -1), m);
    v += planes.Sample(state, p.xyz, int2(-1, 0), m);
    v += volume.SampleBias(state, p.xyz, -0.5, int3(1, 0, -1), m);
    v += cube.Sample(state, p.xyz, m);
    v += cubes.SampleBias(state, p, 1, m);
    v += volume.SampleGrad(state, p.xyz, p.yzx, p.zxy, int3(0, -1, 1), m);
    v += cube.SampleGrad(state, p.xyz, p.yzx, p.zxy, m);
    v += cubes.SampleGrad(state, p, p.yzx, p.zxy, m);
    v.x += depth.SampleGrad(state, p.xyz, float2(1, 0), float2(0, 1), int2(0, 0), m);
    v.y += depth.SampleCmpLevelZero(compare, p.xyz, 0.5);
    return v;
}
