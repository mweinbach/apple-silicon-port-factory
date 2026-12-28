// Exercise the common texture path with implicit gradients, offsets and LOD
// controls. Each channel comes from a separate texture shape.
Texture2DArray<float4> layers : register(t0);
Texture3D<float4> volume : register(t1);
TextureCube<float4> sky : register(t2);
TextureCubeArray<float4> skies : register(t3);
SamplerState pointSampler : register(s0);

float4 PS(float4 p : SV_Position) : SV_Target {
    float2 uv = p.xy / 8;
    float3 dir = float3(uv - 0.5, 1);
    return float4(
        layers.Sample(pointSampler, float3(uv, 1.5), int2(-1, 1), 0).r,
        volume.SampleBias(pointSampler, float3(uv, 0.5), -1, int3(1, 0, -1), 0).r,
        sky.SampleBias(pointSampler, dir, 0.25).r,
        skies.Sample(pointSampler, float4(dir, p.x)).r);
}
