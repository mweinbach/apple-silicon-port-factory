// Project-owned dispatch replay fixture. Rebuild with
// dxc -T cs_6_6 -E main -Fo words.cs.dxil words.hlsl
RWBuffer<uint> counts : register(u0);
RWBuffer<int> minima : register(u1);

// Each lane owns one element so atomic return values are deterministic.
[numthreads(8, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    uint old;
    InterlockedAdd(counts[i], i + 1, old);
    InterlockedMin(minima[i], -int(old));
}
