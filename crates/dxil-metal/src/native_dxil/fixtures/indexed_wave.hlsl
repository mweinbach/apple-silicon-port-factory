// dxc -T cs_6_6 -E WaveLoads -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_wave.dxil indexed_wave.hlsl
// dxc -T cs_6_6 -E GroupLoads -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_group.dxil indexed_wave.hlsl
ByteAddressBuffer requests : register(t2);
ByteAddressBuffer data[] : register(t7, space3);
RWByteAddressBuffer output : register(u0);

// One Metal wave. Lane zero returns early. Odd lanes take one or two
// iterations, even lanes skip the loads but still join the reduction.
[numthreads(32, 1, 1)]
void WaveLoads()
{
    uint lane = WaveGetLaneIndex();
    if (!lane) return;
    uint sum = lane;
    if (lane & 1) {
        [loop] for (uint i = 0; i < 1 + (lane >> 4); ++i) {
            uint slot = i ? requests.Load(4 * lane) : 0;
            uint x = data[NonUniformResourceIndex(slot)].Load(0);
            sum += WaveActiveSum(x);
        }
    }
    uint total = WaveActiveSum(sum);
    if (WaveIsFirstLane())
        output.InterlockedAdd(0, total);
}

// Two Metal waves. A failure in the second must also stop the first.
// With the supplied zero offset each lane reads its own shared word.
groupshared uint scratch[64];
[numthreads(64, 1, 1)]
void GroupLoads(uint id : SV_GroupIndex)
{
    if (id == 32) return;
    uint sum = id;
    [loop] for (uint i = 0; i < 1 + (id >> 5); ++i) {
        uint slot = i ? requests.Load(4 * (id & 31)) : 0;
        sum += data[NonUniformResourceIndex(slot)].Load(0);
    }
    scratch[id] = sum;
    uint value = scratch[(id + requests.Load(0)) & 63];
    if (id < 32)
        output.Store(id * 4, value);
}
