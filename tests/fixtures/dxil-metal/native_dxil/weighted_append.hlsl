// dxc -T cs_6_6 -E Append -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo weighted_append.dxil weighted_append.hlsl
ByteAddressBuffer coverage : register(t0);
RWByteAddressBuffer output : register(u0);

[numthreads(32, 1, 1)]
void Append()
{
    uint lane = WaveGetLaneIndex();
    float weight = saturate(1.0 - asfloat(coverage.Load(4 * lane)));
    if (weight <= 0.0) return;

    uint count = WaveActiveCountBits(true);
    uint rank = WavePrefixCountBits(true);
    uint start = 0;
    if (rank == 0) output.InterlockedAdd(0, count, start);
    start = WaveReadLaneFirst(start);
    uint level = (uint)(weight * 255.0 + 0.5);
    output.Store(4 * (1 + start + rank), (lane << 8) | level);
}
