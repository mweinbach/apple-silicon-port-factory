// dxc -T cs_6_5 -E Rendezvous -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo rendezvous.dxil rendezvous.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
groupshared uint tile[32];

[numthreads(8, 4, 1)]
void Rendezvous(uint i : SV_GroupIndex, uint3 g : SV_GroupID)
{
    uint p = g.x * 32 + i;
    uint x = src.Load4(16 * p).x;
    bool skip = (x & 1) != 0;
    bool exchange = WaveActiveAllEqual(x >> 16) && WaveGetLaneCount() == 32;
    bool empty = WaveActiveAllTrue(skip);
    if ((skip && !exchange) || empty) return;
    if (exchange) {
        tile[i] = x;
        GroupMemoryBarrierWithGroupSync();
        x = tile[31 - i];
        GroupMemoryBarrierWithGroupSync();
    }
    uint live = WaveActiveCountBits(true);
    if (!skip) dst.Store2(8 * p, uint2(x, live));
}
