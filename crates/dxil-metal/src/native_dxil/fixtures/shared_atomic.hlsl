// dxc -T cs_6_5 -E SharedAtomic -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo shared_atomic.dxil shared_atomic.hlsl
RWByteAddressBuffer dst : register(u0);
groupshared uint words[10];
groupshared int lo, hi;

[numthreads(64, 1, 1)]
void SharedAtomic(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint base = group.x * 268 * 4;
    if (lane == 0) {
        words[0] = 0xffffffe0u + group.x;
        words[1] = words[2] = words[3] = words[4] = 0xffffffffu;
        words[5] = words[6] = words[7] = words[8] = words[9] = 0;
        lo = 2147483647;
        hi = -2147483647 - 1;
    }
    GroupMemoryBarrierWithGroupSync();
    uint old, winner, previous;
    uint bit = 1u << (lane & 15);
    int signedValue = lane == 31 ? (-2147483647 - 1) : (int)lane - 32;
    InterlockedAdd(words[0], 1, old);
    InterlockedCompareExchange(words[1], 0xffffffffu, lane, winner);
    InterlockedExchange(words[2], lane, previous);
    InterlockedAnd(words[3], ~bit);
    InterlockedMin(words[4], asuint(signedValue));
    InterlockedOr(words[5], bit);
    InterlockedMax(words[6], asuint(signedValue));
    InterlockedXor(words[7], lane * 13 + group.x);
    InterlockedAdd(words[8 + (lane & 1)], lane);
    InterlockedMin(lo, signedValue);
    InterlockedMax(hi, signedValue);
    uint mismatch;
    InterlockedCompareExchange(words[1], 257, 1024, mismatch);
    dst.Store4(base + lane * 16, uint4(old, winner, previous, mismatch));
    GroupMemoryBarrierWithGroupSync();
    if (lane < 10) dst.Store(base + 1024 + lane * 4, words[lane]);
    if (lane == 0) dst.Store2(base + 1064, uint2(asuint(lo), asuint(hi)));
}
