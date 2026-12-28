// dxc -T cs_6_6 -E Prefix -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo coherent_prefix.dxil coherent_prefix.hlsl
// Slice 0 holds the counter at x=0. Slice 1 starts at -1 per texel.
// A reader in the middle of the ticket sequence can see later stores too.
cbuffer Setup : register(b0) { uint count, reader; }
globallycoherent RWTexture2DArray<int> words : register(u0);
RWByteAddressBuffer result : register(u2);

[numthreads(1, 1, 1)]
void Prefix(uint group : SV_GroupID) {
    uint3 p = uint3(group, 0, 1);
    int before, failed, ticket;
    InterlockedCompareExchange(words[p], -1, -2 - int(group), before);
    InterlockedCompareExchange(words[p], -1, 17, failed);
    DeviceMemoryBarrier();
    InterlockedAdd(words[uint3(0, 0, 0)], 1, ticket);
    result.Store3(12 * group, asuint(int3(before, failed, ticket)));
    if (ticket != int(reader)) return;
    DeviceMemoryBarrier();
    // Start at the far end so a low ticket can observe an untouched slot
    // even on devices that tend to issue groups in increasing order.
    for (uint n = count; n != 0; --n) {
        uint i = n - 1;
        result.Store(12 * count + 4 * i, asuint(words[uint3(i, 0, 1)]));
    }
}
