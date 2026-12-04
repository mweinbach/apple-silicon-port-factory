// dxc -T cs_6_5 -E Tables -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo tables65.dxil descriptor_arrays.hlsl
// dxc -T cs_6_6 -E Tables -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo tables66.dxil descriptor_arrays.hlsl
// dxc -T cs_6_6 -E Direct -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo direct66.dxil descriptor_arrays.hlsl
// dxc -T ps_6_6 -E DirectPixel -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo direct_pixel66.dxil descriptor_arrays.hlsl
// dxc -T ps_6_6 -E Implicit -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo implicit66.dxil descriptor_arrays.hlsl
// dxc -T cs_6_6 -E Coherent -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo coherent66.dxil descriptor_arrays.hlsl

struct Params { uint salt; };
ConstantBuffer<Params> params[2] : register(b5, space4);
ByteAddressBuffer inputs[4] : register(t7, space1);
StructuredBuffer<uint2> extra[] : register(t7, space2);
RWByteAddressBuffer outputs[3] : register(u3, space1);

[numthreads(32, 1, 1)]
void Tables(uint id : SV_DispatchThreadID, uint group : SV_GroupID)
{
    uint a = (id ^ (id >> 2)) & 3;
    uint b = (id * 5 + 1) % 7;
    uint n, stride, bytes;
    extra[NonUniformResourceIndex(b)].GetDimensions(n, stride);
    inputs[NonUniformResourceIndex(a)].GetDimensions(bytes);
    uint2 v = extra[NonUniformResourceIndex(b)][id & 1];
    uint x = inputs[NonUniformResourceIndex(a)].Load((id & 3) * 4);
    uint y = inputs[2].Load(0) ^ params[group & 1].salt;
    outputs[NonUniformResourceIndex(id % 3)].Store4(id * 16, uint4(x, y, v.x ^ v.y, (n << 16) | bytes));
}

#if __SHADER_TARGET_MINOR >= 6
[numthreads(32, 1, 1)]
void Direct(uint id : SV_DispatchThreadID)
{
    ConstantBuffer<Params> p = ResourceDescriptorHeap[1];
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(3 + ((id >> 1) % 3))];
    SamplerState s = SamplerDescriptorHeap[NonUniformResourceIndex(2 + (id & 1))];
    RWByteAddressBuffer outData = ResourceDescriptorHeap[NonUniformResourceIndex(7 + (id & 1))];
    uint4 v = asuint(t.SampleLevel(s, float2(1.375, 0.5), 0));
    outData.Store4(id * 16, v ^ p.salt);
}

float4 DirectPixel(float4 pos : SV_Position) : SV_Target
{
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(uint(pos.x) & 3)];
    return t.Load(int3(0, 0, 0));
}

float4 Implicit(float4 pos : SV_Position) : SV_Target
{
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(uint(pos.x) & 3)];
    SamplerState s = SamplerDescriptorHeap[0];
    return t.Sample(s, pos.xy);
}

[numthreads(1, 1, 1)]
void Coherent()
{
    globallycoherent RWByteAddressBuffer dst = ResourceDescriptorHeap[1];
    dst.Store(0, 42);
}
#endif
