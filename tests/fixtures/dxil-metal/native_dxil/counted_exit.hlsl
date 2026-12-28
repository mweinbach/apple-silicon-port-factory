// dxc -T cs_6_5 -E CountedExit -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo counted_exit.dxil counted_exit.hlsl
cbuffer Parameters : register(b0) {
    uint rounds, bypass, seed;
    uint4 rejectAndStep[8];
};
RWByteAddressBuffer dst : register(u0);

[numthreads(32, 1, 1)]
void CountedExit(uint i : SV_GroupIndex)
{
    uint lane = WaveGetLaneIndex();
    uint value = i + seed;
    dst.Store(16 * lane, i);
    if (((bypass >> i) & 1) == 0) {
        [loop] for (uint step = 0; step < rounds; ++step) {
            uint2 pair = rejectAndStep[step].xy;
            if ((pair.x >> i) & 1) return;
            value += pair.y;
        }
    }
    dst.Store3(16 * lane + 4, uint3(WaveActiveBallot(true).x,
               WavePrefixCountBits(true), WaveActiveSum(value)));
}
