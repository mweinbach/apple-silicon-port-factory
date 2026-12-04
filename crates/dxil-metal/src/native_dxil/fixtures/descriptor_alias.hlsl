// dxc -T cs_6_6 -E Alias -res-may-alias -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo alias66.dxil descriptor_alias.hlsl
cbuffer Control : register(b0) { uint start; }
Texture2D<float4> source[2] : register(t3, space2);
SamplerState states[2] : register(s4, space3);
RWTexture2D<uint4> views[] : register(u4, space2);
RWByteAddressBuffer echo : register(u0);

[numthreads(32, 1, 1)]
void Alias(uint id : SV_DispatchThreadID)
{
    uint a = start + (id & 1);
    uint b = start + ((id >> 2) & 1);
    float4 color = source[NonUniformResourceIndex(id & 1)].SampleLevel(
        states[NonUniformResourceIndex((id >> 1) & 1)], float2(1.375, 0.5), 0);
    views[NonUniformResourceIndex(a)][uint2(id, 0)] = asuint(color);
    echo.Store4(id * 16, views[NonUniformResourceIndex(b)][uint2(id, 0)]);
}
