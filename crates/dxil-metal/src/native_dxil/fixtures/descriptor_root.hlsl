// dxc -T cs_6_6 -E RootSlots -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo root_slots66.dxil descriptor_root.hlsl
cbuffer Selectors : register(b3, space2) {
    uint4 preceding;
    uint4 selector;
}
ByteAddressBuffer inputs[] : register(t7, space4);

[numthreads(4, 1, 1)]
void RootSlots(uint id : SV_DispatchThreadID)
{
    uint x = inputs[NonUniformResourceIndex(selector.x)].Load(id * 4);
    Texture2D<float4> t = ResourceDescriptorHeap[selector.y & 65535];
    SamplerState s = SamplerDescriptorHeap[selector.y >> 16];
    RWByteAddressBuffer dst = ResourceDescriptorHeap[selector.z + 3u];
    uint2 color = asuint(t.SampleLevel(s, float2(1.375, 0.5), 0).xy);
    dst.Store4(id * 16, uint4(x, color, selector.w));
}
