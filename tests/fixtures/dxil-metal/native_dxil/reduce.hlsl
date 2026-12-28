// dxc -T cs_6_5 -E Reduce -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo reduce.dxil reduce.hlsl
RWByteAddressBuffer dst : register(u0);
groupshared uint sums[64];
[numthreads(8, 4, 2)]
void Reduce(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint g = group.y * 3 + group.x;
    uint first = g * 68 * 4;
    uint seed = (g + 1) * 0x107ff123u + lane;
    dst.Store(first + 4 * lane, seed);
    if ((lane & 1) != 0) DeviceMemoryBarrier();
    DeviceMemoryBarrierWithGroupSync();
    sums[lane] = dst.Load(first + (63 - lane) * 4);
    GroupMemoryBarrierWithGroupSync();
    [loop] for (uint step = 32; step != 0; step >>= 1) {
        if (lane < step) sums[lane] += sums[lane + step];
        GroupMemoryBarrierWithGroupSync();
    }
    if ((group.x & 1) != 0) {
        if (lane == 0) {
            sums[0] ^= 0xbeef;
            GroupMemoryBarrier();
        }
        AllMemoryBarrierWithGroupSync();
    }
    if (lane == 63) dst.Store(first + 256, sums[0]);
}
