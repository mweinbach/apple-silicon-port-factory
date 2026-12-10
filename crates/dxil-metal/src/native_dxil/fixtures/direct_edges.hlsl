// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo direct_edges.dxil direct_edges.hlsl
ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint pos = lane * 16;
    uint4 v = source.Load4(pos);
    uint a = v.x, b = v.y;
    uint n = v.z & 31;
    [loop] for (uint i = 0; i < n; ++i) {
        uint tmp = a;
        a = b;
        b = tmp + b + i;
    }
    result.Store2(pos, uint2(a, b));
    // The store is not a transparent exit.
    [branch] if (n != 0) result.Store(pos + 8, b ^ v.w);
    result.Store(pos + 12, n);
}
