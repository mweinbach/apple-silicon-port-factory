// dxc -T cs_6_6 -E Waves -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo waves.dxil waves.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[WaveSize(32)]
[numthreads(45, 1, 1)]
void Waves(uint index : SV_DispatchThreadID)
{
    uint lane = WaveGetLaneIndex(), base = 144 * index;
    uint x = src.Load(4 * index);
    bool vote = (x & 4) != 0;
    dst.Store4(base, uint4(lane, WaveGetLaneCount(), WaveReadLaneFirst(index), WaveIsFirstLane()));
    // Leave holes, including lane zero, and a partially populated final wave.
    if ((lane & 3) != 0) {
        uint4 active = WaveActiveBallot(true);
        uint other = lane ^ 2;
        if ((active.x & (1u << other)) == 0) other = lane;
        dst.Store4(base + 16, WaveActiveBallot(vote));
        dst.Store4(base + 32, uint4(WaveReadLaneFirst(x), WaveReadLaneAt(x, other),
                                   WaveIsFirstLane(), WaveReadLaneFirst(vote)));
        dst.Store4(base + 48, uint4(WaveActiveAnyTrue(vote), WaveActiveAllTrue(vote),
                                   WaveActiveAllEqual(x), WaveActiveAllEqual(vote)));
        dst.Store4(base + 64, uint4(WaveActiveCountBits(vote), WavePrefixCountBits(vote),
                                   WavePrefixSum(x), WavePrefixProduct(x)));
        dst.Store4(base + 80, uint4(WaveActiveSum(x), WaveActiveProduct(x),
                                   WaveActiveMin(x), WaveActiveMax(x)));
        dst.Store4(base + 96, uint4(WaveActiveMin(int(x)), WaveActiveMax(int(x)),
                                   WaveActiveBitAnd(x), WaveActiveBitOr(x)));
        dst.Store(base + 112, WaveActiveBitXor(x));
    }
    dst.Store4(base + 128, WaveActiveBallot(true));
}
