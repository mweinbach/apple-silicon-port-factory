// dxc -T cs_6_6 -E ReadVolumes -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_volume.dxil indexed_volume.hlsl
// dxc -T cs_6_6 -E ReadVolumes -DMORE -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_volume_more.dxil indexed_volume.hlsl
cbuffer Jobs : register(b0) {
    uint4 enabled;
    uint4 indices[3];
};
SamplerState state : register(s0);
RWBuffer<uint4> result : register(u0);
RWTexture3D<float4> image : register(u1);

// A typed output and an independent writable volume both need ordinary
// admission. Disabled iterations can contain any DWORD, including UINT_MAX.
[numthreads(4, 1, 1)]
void ReadVolumes(uint lane : SV_GroupIndex) {
    float4 value = 0;
    [loop] for (uint i = 0; i < 3; ++i) {
        if (!(enabled[lane] & (1u << i))) continue;
#ifdef MORE
        Texture3D<float4> a = ResourceDescriptorHeap[NonUniformResourceIndex(indices[i][lane])];
        Texture3D<float4> b = ResourceDescriptorHeap[NonUniformResourceIndex(indices[i].w)];
        uint w, h, d, m;
        b.GetDimensions(0, w, h, d, m);
        value += float4(w, h, d, m) + b.Load(int4(0, 0, 1, 0));
#else
        Texture3D<float4> a = ResourceDescriptorHeap[indices[i].x];
#endif
        value += a.SampleLevel(state, float3(0.5, 0.5, 0.5), 0);
    }
    result[lane] = asuint(value);
    if (lane == 0) image[uint3(0, 0, 0)] = value;
}
