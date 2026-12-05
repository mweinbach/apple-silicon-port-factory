// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo typed_rg_rw.cs.dxil typed_rg_rw.hlsl
// The test signs the container. Both views hold unsigned pairs with different widths.
RWBuffer<uint4> left : register(u2, space1);
RWBuffer<uint4> right : register(u3, space1);
RWByteAddressBuffer report : register(u1);

[numthreads(8, 1, 1)]
void main(uint lane : SV_GroupIndex) {
    uint nl, nr;
    left.GetDimensions(nl);
    right.GetDimensions(nr);
    uint i = lane == 7 ? 0xffffffffu : lane;
    uint4 a = left[i];
    uint4 b = right[i];
    left[i] = uint4(a.y ^ b.x, a.x + 3, 7, 9);
    right[i] = uint4(b.y + a.x, b.x ^ a.y, 11, 13);
    report.Store4(56 * lane, left[i]);
    DeviceMemoryBarrierWithGroupSync();
    report.Store4(56 * lane + 16, right[lane ^ 1]);
    report.Store4(56 * lane + 32, a);
    report.Store2(56 * lane + 48, uint2(nl, nr));
}
