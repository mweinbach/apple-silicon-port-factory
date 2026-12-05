// dxc -T cs_6_6 -E Ticket -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo coherent_ticket.dxil coherent_ticket.hlsl
// Mode 9 publishes the shared ticket. DXIL does not promise publication
// of the payload. The native lowering deliberately orders both.
cbuffer Setup : register(b0) { uint count, first, salt; }
globallycoherent RWTexture2D<uint> tickets : register(u0);
globallycoherent RWTexture2D<uint> payload : register(u1);
RWByteAddressBuffer result : register(u2);
groupshared uint published;

[numthreads(64, 1, 1)]
void Ticket(uint group : SV_GroupID, uint lane : SV_GroupIndex) {
    if (lane == 37) {
        payload[uint2(group, 0)] = (group * 31u) ^ salt;
        uint old;
        InterlockedAdd(tickets[uint2(0, 0)], 1, old);
        published = old;
        result.Store(4 * (1 + group), old);
    }
    GroupMemoryBarrierWithGroupSync();
    if (published != first + count - 1) return;
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0) result.Store(0, group);
    tickets[uint2(0, 0)] = 0;
    for (uint i = lane; i < count; i += 64)
        result.Store(4 * (1 + count + i), payload[uint2(i, 0)]);
}
