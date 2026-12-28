// dxc -T cs_6_5 -E Partitions -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo partitions.dxil partitions.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(37, 1, 1)]
void Partitions(uint i : SV_DispatchThreadID)
{
    uint lane = WaveGetLaneIndex(), base = i * 128;
    uint2 pair = src.Load2(i * 8);
    float f = asfloat(pair.y);
    uint x = pair.x;
    dst.Store2(base, uint2(lane, WaveReadLaneFirst(i)));
    if ((lane & 3) != 0) {
        uint4 m = WaveMatch(x & 7);
        dst.Store4(base + 16, m);
        // Differences in absent and inactive bits do not split partitions.
        m |= uint4(0x11111111u, x, ~x, lane);
        bool vote = (x & 8) != 0;
        float sign = vote ? 1.0 : -1.0;
        dst.Store4(base + 32, uint4(WaveMultiPrefixCountBits(vote, m),
                                   WaveMultiPrefixSum(x, m), WaveMultiPrefixProduct(int(x), m),
                                   WaveMultiPrefixBitAnd(x, m)));
        dst.Store4(base + 48, uint4(WaveMultiPrefixBitOr(x, m), WaveMultiPrefixBitXor(x, m),
                                   asuint(WaveMultiPrefixSum(sign, m)),
                                   asuint(WaveMultiPrefixProduct(sign, m))));
        dst.Store4(base + 64, asuint(float4(WaveActiveMin(f), WaveActiveMax(f),
                                           WaveReadLaneFirst(f), WaveReadLaneAt(f, lane))));
        dst.Store4(base + 80, asuint(float4(WaveActiveSum(sign), WaveActiveProduct(sign),
                                           WavePrefixSum(sign), WavePrefixProduct(sign))));
    }
    // Lanes leave one at a time. The mask at the same static call changes
    // each iteration and joins again for the final ballot.
    uint hash = 0;
    [loop] for (uint j = 0; j < ((x & 15) + 1); ++j) {
        hash = hash * 31 + WaveActiveBallot(true).x;
    }
    dst.Store2(base + 96, uint2(hash, WaveActiveBallot(true).x));
}
