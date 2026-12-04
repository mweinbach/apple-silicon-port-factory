// Project-owned dispatch replay fixture. Rebuild with
// dxc -T cs_6_6 -E main -Fo volume.cs.dxil volume.hlsl
Texture2D<float4> tiles : register(t0);
TextureCube<float> sky : register(t1);
TextureCubeArray<float> probes : register(t2);
SamplerState pointSampler : register(s0);
RWTexture3D<uint> volume : register(u0);

[numthreads(2, 2, 2)]
void main(uint3 p : SV_DispatchThreadID) {
    uint red = tiles.Load(int3(p.xy, 0)).g > 0.5; // SRV exchanges red and green
    float a = sky.SampleLevel(pointSampler, float3(p.z ? -1 : 1, 0, 0), 0);
    float b = probes.SampleLevel(pointSampler, float4(0, 0, p.y ? -1 : 1, 1), 0);
    volume[p] += 1 + p.x + 2 * p.y + 4 * p.z + 100 * red + uint(a) * 10 + uint(b) * 1000;
}
