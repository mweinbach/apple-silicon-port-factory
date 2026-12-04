// dxc -T cs_6_6 -E Indexed -res-may-alias -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo typed_indexed.dxil typed_indexed.hlsl
RWBuffer<uint> cells[3] : register(u2, space1);
RWByteAddressBuffer report : register(u1);
cbuffer Params : register(b0) { uint mask; }

// The two selected R32 ranges name the same word at different offsets.
// The third view is ordinary and may or may not overlap that word.
[numthreads(64, 1, 1)]
void Indexed(uint lane : SV_GroupIndex) {
    if (lane == 0) cells[2][0] = 7;
    DeviceMemoryBarrierWithGroupSync();
    uint i = (lane & mask) & 1;
    uint old;
    InterlockedAdd(cells[NonUniformResourceIndex(i)][1 - i], 1, old);
    DeviceMemoryBarrierWithGroupSync();
    uint n;
    cells[2].GetDimensions(n);
    report.Store3(lane * 12, uint3(old, cells[2][0], n));
}
