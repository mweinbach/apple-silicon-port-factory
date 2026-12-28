// dxc -T cs_6_5 -E UavAtomic -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo uav_atomic.dxil uav_atomic.hlsl
RWByteAddressBuffer raw : register(u0);
struct Record { uint guard; int lo; int hi; uint winner; };
RWStructuredBuffer<Record> records : register(u1);
RWByteAddressBuffer dst : register(u2);

[numthreads(64, 1, 1)]
void UavAtomic(uint lane : SV_GroupIndex, uint3 group : SV_GroupID, uint3 id : SV_DispatchThreadID)
{
    uint t = id.x;
    uint bit = 1u << (t & 15);
    int x = t == 97 ? (-2147483647 - 1) : (int)t - 99;
    uint ticket, previous;
    raw.InterlockedAdd(4, 1, ticket);
    raw.InterlockedAnd(8, ~bit);
    raw.InterlockedOr(12, bit);
    raw.InterlockedXor(16, t * 37);
    raw.InterlockedMin(20, asuint(x));
    raw.InterlockedMax(24, asuint(x));
    raw.InterlockedExchange(28, t, previous);
    uint which = (group.x & 1) + 1;
    InterlockedMin(records[which].lo, x);
    InterlockedMax(records[which].hi, x);
    uint was;
    InterlockedCompareExchange(records[which].winner, 0xffffffffu, t, was);

    // Read and write a different region using ordinary and interlocked
    // operations separated by full group synchronization. The last word
    // of a full raw view is live. Short views exercise the bounds checks.
    uint addr = 32 + group.x * 4;
    if (lane == 0) raw.Store(addr, group.x + 1);
    DeviceMemoryBarrierWithGroupSync();
    uint seen;
    raw.InterlockedCompareExchange(addr, 0, 11, seen);
    raw.InterlockedAdd(addr, 1);
    DeviceMemoryBarrierWithGroupSync();
    dst.Store4(t * 16, uint4(ticket, previous, was, seen));
    if (lane == 0) dst.Store(4096 + group.x * 4, raw.Load(addr));
}
