// dxc -T cs_6_6 -E Tickets -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo tickets66.dxil descriptor_atomic.hlsl

// Two heap slots can name the same counter. The only texel read is
// implicit in the atomic operation, which returns the old value.
[numthreads(32, 1, 1)]
void Tickets(uint id : SV_DispatchThreadID)
{
    RWTexture2D<uint> counters = ResourceDescriptorHeap[NonUniformResourceIndex(2 + (id & 3))];
    RWByteAddressBuffer tickets = ResourceDescriptorHeap[0];
    uint previous;
    InterlockedAdd(counters[uint2(1, 0)], 1, previous);
    tickets.Store(id * 4, previous);
}
