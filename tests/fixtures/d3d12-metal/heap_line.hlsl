// dxc -T ps_6_6 -E ps -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo heap_line.ps.dxil heap_line.hlsl
// Repeat with -D UNRESOLVED=1 -Fo heap_line.unresolved.dxil for the two-word control.
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
cbuffer Select : register(b0) {
    uint images;
    uint samplers;
    float scale;
    float bias;
}
Texture2DArray<float4> tableImage : register(t0);

struct Pixel {
    float4 sampled : SV_Target0;
    float4 neighbors : SV_Target1;
};

[RootSignature("RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | SAMPLER_HEAP_DIRECTLY_INDEXED), "
               "RootConstants(num32BitConstants=4, b0), "
               "DescriptorTable(SRV(t0, numDescriptors=1, flags=DESCRIPTORS_VOLATILE))")]
Pixel ps(float4 position : SV_Position) {
#ifdef UNRESOLVED
    Texture1D<float4> stripe = ResourceDescriptorHeap[(images ^ samplers) & 1];
#else
    Texture1D<float4> stripe = ResourceDescriptorHeap[images >> 16];
#endif
    Texture2DArray<float4> neighbor = ResourceDescriptorHeap[images & 65535];
    SamplerState smp = SamplerDescriptorHeap[samplers >> 16];
    float u = position.x * scale + bias;
    Pixel result;
    result.sampled = stripe.Sample(smp, u);
    result.neighbors = float4(neighbor.Sample(smp, float3(u, 0.5, 1)).xy,
                              tableImage.Load(int4(0, 4, 1, 1)).rb);
    return result;
}
