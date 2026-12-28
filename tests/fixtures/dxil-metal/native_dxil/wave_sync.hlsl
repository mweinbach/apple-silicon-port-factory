// dxc -T cs_6_6 -E Single -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_sync.dxil wave_sync.hlsl
// dxc -T cs_6_6 -E Width -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo width_sync.dxil wave_sync.hlsl
// dxc -T cs_6_6 -E Split -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo split_sync.dxil wave_sync.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
groupshared uint scratch[64];

[numthreads(8,4,1)]
void Single(uint3 group : SV_GroupID, uint i : SV_GroupIndex)
{
    uint base = 4 * (32 * group.x + i);
    uint x = src.Load(base);
    bool visit = WaveActiveAllEqual(x & 1) && WaveActiveAnyTrue((x & 2) != 0)
                 && WaveReadLaneFirst(x & 4) == 0 && WaveActiveSum(x) != 0
                 && WaveActiveBallot(true).x != 0;
    if (visit) {
        scratch[i] = x;
        GroupMemoryBarrierWithGroupSync();
        x = scratch[31 - i];
    }
    dst.Store(base, x);
}

[numthreads(64,1,1)]
void Width(uint i : SV_GroupIndex)
{
    uint x = src.Load(4 * i);
    if (WaveGetLaneCount() == 32) {
        scratch[i] = x;
        GroupMemoryBarrierWithGroupSync();
        x = scratch[i ^ 32];
    }
    dst.Store(4 * i, x);
}

// Negative control for verification only. A wave vote in a divergent arm
// cannot justify a group rendezvous, even with a single wave per group.
[numthreads(32,1,1)]
void Split(uint i : SV_GroupIndex)
{
    uint x = src.Load(4 * i);
    if (i & 1) {
        if (WaveActiveAllTrue(x != 0)) {
            scratch[i] = x;
            GroupMemoryBarrierWithGroupSync();
            x = scratch[i ^ 2];
        }
    }
    dst.Store(4 * i, x);
}
