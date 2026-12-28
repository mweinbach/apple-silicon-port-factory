// dxc -T cs_6_5 -E TextureAtomic -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo texture_atomic.dxil texture_atomic.hlsl
RWTexture2D<uint> counters : register(u0);
RWTexture2D<int> extrema : register(u1);
RWByteAddressBuffer dst : register(u2);

[numthreads(64, 1, 1)]
void TextureAtomic(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint y = group.x;
    if (lane == 0) {
        counters[uint2(0, y)] = 0xffffffe0u;
        counters[uint2(1, y)] = counters[uint2(2, y)] = 0xffffffffu;
        counters[uint2(3, y)] = counters[uint2(4, y)] = 0;
        counters[uint2(5, y)] = counters[uint2(6, y)] = 0xffffffffu;
        counters[uint2(7, y)] = 0;
        extrema[uint2(0, y)] = 2147483647;
        extrema[uint2(1, y)] = -2147483647 - 1;
    }
    DeviceMemoryBarrierWithGroupSync();
    uint ticket, winner, previous;
    int x = lane == 63 ? (-2147483647 - 1) : (int)lane - 42;
    uint bit = 1u << (lane & 15);
    InterlockedAdd(counters[uint2(0, y)], 1, ticket);
    InterlockedCompareExchange(counters[uint2(1, y)], 0xffffffffu, lane, winner);
    InterlockedExchange(counters[uint2(2, y)], lane, previous);
    InterlockedOr(counters[uint2(3, y)], bit);
    InterlockedXor(counters[uint2(4, y)], lane + y);
    InterlockedAnd(counters[uint2(5, y)], ~bit);
    InterlockedMin(counters[uint2(6, y)], asuint(x));
    InterlockedMax(counters[uint2(7, y)], asuint(x));
    InterlockedMin(extrema[uint2(0, y)], x);
    InterlockedMax(extrema[uint2(1, y)], x);
    // Discard the old value of an out-of-bounds operation.
    InterlockedAdd(counters[uint2(0xffffffffu, y)], 1);
    DeviceMemoryBarrierWithGroupSync();
    dst.Store4((y * 64 + lane) * 16,
               uint4(ticket, winner, previous, counters[uint2(0, y)]));
}
