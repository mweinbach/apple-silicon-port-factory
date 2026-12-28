// dxc -T cs_6_6 -E Conditional -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo conditional.dxil conditional.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(47, 1, 1)]
void Conditional(uint i : SV_DispatchThreadID)
{
    uint x = src.Load(i * 4);
    if ((x & 1) == 0) return;
    bool keep = (x & 2) != 0;
    uint n = WaveActiveCountBits(keep);
    uint start;
    if (WaveIsFirstLane() & (n != 0)) dst.InterlockedAdd(0, n, start);
    uint pos = WaveReadLaneFirst(start) + WavePrefixCountBits(keep);
    if (keep) dst.Store(16 + 4 * pos, i);
}
