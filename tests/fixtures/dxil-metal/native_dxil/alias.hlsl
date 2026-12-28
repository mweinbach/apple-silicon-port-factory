// dxc -T cs_6_5 -E Alias -res-may-alias -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo alias.dxil alias.hlsl
// Bind the structured view at byte 16 of the same allocation as the root UAV.
RWByteAddressBuffer bytes : register(u0);
RWStructuredBuffer<uint2> pairs : register(u1);

[numthreads(64, 1, 1)]
void Alias(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint start = 16 + group.x * 8;
    if (lane == 0) bytes.Store(start, 0xffffffe0u + group.x);
    DeviceMemoryBarrierWithGroupSync();
    uint old;
    InterlockedAdd(pairs[group.x].x, 1, old);
    bytes.Store(64 + (group.x * 64 + lane) * 4, old);
    DeviceMemoryBarrierWithGroupSync();
    if (lane == 0) bytes.Store(start + 4, bytes.Load(start) ^ 0xf1234567u);
}
