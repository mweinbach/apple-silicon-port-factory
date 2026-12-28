// dxc -T ps_6_5 -E PS -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo sampler_dimensions.ps.dxil sampler_dimensions.hlsl
Texture1D<float4> stripe : register(t0);
Texture3D<float4> volume : register(t1);
Texture2DArray<float4> layers : register(t2);
TextureCube<float4> cube : register(t3);
TextureCubeArray<float4> cubes : register(t4);
SamplerState state : register(s0);

struct Output {
    float4 a : SV_Target0;
    float4 b : SV_Target1;
};

Output PS(float4 p : SV_Position)
{
    // Eight texels along X in the line, Z in the volume, X in layer 1.
    float u = p.x / 2;
    float3 uvw = float3(0.5, p.y / 4, u);
    float minimum = p.x < 1 ? 4.01 : 3.25;
    Output o;
    o.a.x = stripe.Sample(state, u).r;
    o.a.y = stripe.SampleGrad(state, u, 0.5, 0).r;
    o.a.z = volume.SampleBias(state, uvw, p.x < 2 ? 0.5 : -0.5).r;
    o.a.w = volume.SampleGrad(state, uvw, float3(0,0,0.5), float3(0,0.25,0),
                              int3(0,0,1), minimum).r;
    o.b.x = volume.SampleLevel(state, uvw, 1).r;
    o.b.y = layers.Sample(state, float3(u, p.y / 8, 0.75)).r;
    o.b.z = cube.Sample(state, float3(p.x / 4 - 0.5, p.y / 8 - 0.125, 1)).r;
    // Projection onto -Z subtracts the major-axis differential.
    // The X difference on a 16-wide face is (1.125 - 0.125) * 4.
    o.b.w = cubes.SampleGrad(state, float4(0.25, 0, -2, 1),
                             float3(1.125, 0, -1), float3(0, 0.25, 0)).r;
    return o;
}
