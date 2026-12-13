// dxc -T cs_6_5 -E Votes -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo wave_predicates.dxil wave_predicates.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
groupshared uint saved[45];

[numthreads(45, 1, 1)]
void Votes(uint i : SV_DispatchThreadID, uint local : SV_GroupIndex)
{
    uint x = src.Load(i * 4);
    bool enabled = (x & 4) != 0;
    bool other = x < 42;
    // Specializing the width can remove the first vote, provided the
    // branch it controls has no effects or distinguishable results.
    bool wide = false;
    [branch] if (WaveActiveAllEqual(x & 1))
        wide = WaveGetLaneCount() == 64;
    bool visit = false;
    [branch] if (enabled)
        visit = !wide;
    bool take = visit | WaveActiveAllTrue(enabled);
    bool keep = WaveActiveAnyTrue(other) & other;
    saved[local] = (take ? 1 : 0) | (keep ? 2 : 0);
    GroupMemoryBarrierWithGroupSync();

    uint mask = 0;
    [branch] if ((local & 3) != 0) {
        // The final wave is partial. The reverse senses need real votes.
        bool a = x >= 29;
        bool b = x < 113;
        bool c = (x & 64) != 0;
        bool d = (x & 128) != 0;
        mask = (WaveActiveAllTrue(a) | a ? 1 : 0)
             | (b & WaveActiveAnyTrue(b) ? 2 : 0)
             | (c | WaveActiveAnyTrue(c) ? 4 : 0)
             | (WaveActiveAllTrue(d) & d ? 8 : 0);
    }
    dst.Store2(i * 8, uint2(saved[44 - local], mask));
}
