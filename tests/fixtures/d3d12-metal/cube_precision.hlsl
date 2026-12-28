// dxc -T cs_6_6 -E cs -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo cube_precision.cs.dxil cube_precision.hlsl
// dxc -T ps_6_6 -E ps -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo cube_precision.ps.dxil cube_precision.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
TextureCube<float4> singleView : register(t0);
TextureCubeArray<float4> layers : register(t1);
ByteAddressBuffer rays : register(t2);
SamplerState late : register(s0);
SamplerState fixedState : register(s1);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void cs(uint i : SV_DispatchThreadID) {
    float4 ray = asfloat(rays.Load4(i * 20));
    float lod = asfloat(rays.Load(i * 20 + 16));
    result.Store4(4 + i * 32, asuint(singleView.SampleLevel(late, ray.xyz, lod)));
    result.Store4(20 + i * 32, asuint(layers.SampleLevel(fixedState, ray, lod)));
}

cbuffer Selectors : register(b0) { uint indices; }

uint4 ps(float4 p : SV_Position) : SV_Target {
    TextureCubeArray<float4> image = ResourceDescriptorHeap[indices & 3];
    SamplerState s = SamplerDescriptorHeap[(indices >> 2) & 3];
    // Even and odd lanes select +X and +Z with different projected gradients.
    float4 ray = float4(1, 0, (uint(p.x) & 1) * 2, 1);
    return asuint(float4(image.Sample(s, ray).r,
                         image.SampleBias(s, ray, -1).r,
                         image.SampleGrad(s, ray, 0, 0, 0.5).r,
                         image.SampleLevel(s, ray, 0.25).r));
}
