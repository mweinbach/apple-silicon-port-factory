// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_cube_indexed.cs.dxil single_cube_indexed.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
cbuffer Command : register(b0) { uint job; uint salt; }
TextureCube<float4> probe : register(t0);
SamplerState pointFilter : register(s0);
ByteAddressBuffer requests : register(t1);
ByteAddressBuffer sources[] : register(t7, space3);
RWByteAddressBuffer output : register(u0);
RWTexture2DArray<uint> bias : register(u1);

[numthreads(1, 1, 1)]
void main() {
    uint selector = requests.Load(job * 4);
    uint value = sources[NonUniformResourceIndex(selector)].Load(0) + bias[uint3(job, 0, 0)];
    float4 color = probe.SampleLevel(pointFilter, float3(0, 0, 1), job);
    output.Store4(job * 16, uint4(asuint(color.rb), value, salt));
}
