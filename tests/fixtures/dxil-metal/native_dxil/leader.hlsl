// dxc -T cs_6_6 -E Append -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo leader.dxil leader.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(47, 1, 1)]
void Append(uint i : SV_DispatchThreadID)
{
    uint x = src.Load(4 * i);
    if ((x & 1) == 0) return;
    bool keep = (x & 2) != 0;
    uint n = WaveActiveCountBits(keep);
    uint rank = WavePrefixCountBits(keep);
    // DXC leaves the incoming SSA value undefined on nonleaders.
    uint start;
    if (WaveIsFirstLane()) dst.InterlockedAdd(0, n, start);
    start = WaveReadLaneFirst(start);
    if (keep) dst.Store(16 + 4 * (start + rank), i);

    uint ordinal = WavePrefixCountBits(true);
    uint active = WaveActiveCountBits(true);
    uint other;
    if (ordinal == 0) dst.InterlockedAdd(4, active, other);
    other = WaveReadLaneFirst(other);
    dst.Store(1024 + 4 * (other + ordinal), i);
}
