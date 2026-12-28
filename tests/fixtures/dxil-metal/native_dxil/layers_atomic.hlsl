// dxc -T cs_6_6 -E LayersAtomic -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo layers_atomic.dxil layers_atomic.hlsl
RWTexture2DArray<uint> layers : register(u0);
RWTexture3D<uint> volume : register(u1);
RWByteAddressBuffer dst : register(u2);

[numthreads(64, 1, 1)]
void LayersAtomic(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint z = group.x;
    uint3 p = uint3(1, 0, z);
    uint3 q = uint3(0, 1, 2 - z);
    if (lane == 0) {
        layers[p] = 0xffffffffu;
        volume[q] = 0xffffffe0u + z;
    }
    DeviceMemoryBarrierWithGroupSync();
    uint winner, ticket;
    InterlockedCompareExchange(layers[p], 0xffffffffu, lane, winner);
    InterlockedAdd(volume[q], 1, ticket);
    // Neither an invalid layer nor an invalid depth slice can alias slice 0.
    InterlockedAdd(layers[uint3(p.xy, 3)], 1);
    InterlockedAdd(volume[uint3(q.xy, 3)], 1);
    DeviceMemoryBarrierWithGroupSync();
    dst.Store4((z * 64 + lane) * 16, uint4(winner, ticket, layers[p], volume[q]));
}
