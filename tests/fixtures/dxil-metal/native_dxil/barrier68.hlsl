// dxc -T cs_6_8 -E Scoped -Qstrip_debug -Qstrip_reflect -Fo barrier68.dxil barrier68.hlsl
RWByteAddressBuffer dst : register(u0);
groupshared uint scratch[64];

[numthreads(64, 1, 1)]
void Scoped(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint base = group.x * 512;
    scratch[lane] = lane ^ (group.x * 257);
    Barrier(0, GROUP_SYNC);
    Barrier(GROUP_SHARED_MEMORY, GROUP_SCOPE | GROUP_SYNC);
    dst.Store(base + lane * 4, scratch[63 - lane]);
    Barrier(dst, DEVICE_SCOPE | GROUP_SYNC);
    uint other = dst.Load(base + (lane ^ 32) * 4);
    if (lane == 0) Barrier(UAV_MEMORY, 0);
    Barrier(ALL_MEMORY, GROUP_SCOPE | GROUP_SYNC);
    dst.Store(base + 256 + lane * 4, other);
}
