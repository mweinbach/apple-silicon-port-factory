// dxc -T cs_6_6 -E Edge -res-may-alias -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo edge66.dxil descriptor_edge.hlsl
// The inclusive upper register equals the unbounded sentinel.
ByteAddressBuffer input[2] : register(t4294967294, space7);
RWByteAddressBuffer output : register(u0);

[numthreads(32, 1, 1)]
void Edge(uint id : SV_DispatchThreadID)
{
    uint v = input[NonUniformResourceIndex(id & 1)].Load(0);
    RWBuffer<uint4> a = ResourceDescriptorHeap[NonUniformResourceIndex(5 + (id & 1))];
    RWBuffer<uint4> b = ResourceDescriptorHeap[NonUniformResourceIndex(5 + ((id >> 1) & 1))];
    uint width;
    b.GetDimensions(width);
    a[id] = uint4(v, input[1].Load(4), width, id);
    output.Store4(id * 16, b[id]);
}
