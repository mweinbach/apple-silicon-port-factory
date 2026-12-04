// dxc -T cs_6_6 -E Bounds -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo bounds66.dxil descriptor_bounds.hlsl

// Three index ranges within unbounded declarations. The last two
// selections depend on data that can change after recording.
ByteAddressBuffer high[] : register(t4294967294, space7);
ByteAddressBuffer data[] : register(t6, space4);
RWByteAddressBuffer result : register(u0);

[numthreads(32, 1, 1)]
void Bounds(uint id : SV_DispatchThreadID)
{
    uint i = high[NonUniformResourceIndex(id & 1)].Load(0);
    uint a = data[NonUniformResourceIndex(i)].Load(0);
    uint b = data[NonUniformResourceIndex((i & 0x01ffff80) | 0x35)].Load(0);
    result.Store2(id * 8, uint2(a, b));
}
