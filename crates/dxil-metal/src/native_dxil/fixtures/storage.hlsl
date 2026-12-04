// dxc -T cs_6_6 -E Storage -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo storage.dxil storage.hlsl
RWByteAddressBuffer dst : register(u0);
static const float weights[] = { -0.0, 0.5, -2.0, 13.25, 4.0 };
groupshared float scratch[128];

[numthreads(8, 8, 1)]
void Storage(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint id = group.x * 64 + lane;
    uint local[3] = { id + 17, id ^ 0xf0123456u, asuint(weights[id % 5]) };
    // Each invocation owns both locations. This needs no cross-lane ordering.
    scratch[lane] = asfloat(local[(id + 1) % 3]);
    scratch[lane + 64] = asfloat(local[id % 3]);
    uint result = asuint(scratch[lane + ((id & 1) << 6)]);
    if (lane == 0) result ^= asuint(scratch[64]);
    dst.Store(id * 4, result);
}
