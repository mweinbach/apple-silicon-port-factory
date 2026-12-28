// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_rw.cs.dxil packed_rw.hlsl
// For an unsigned DXC build, apply dxil_metal::dxbc::sign_container to the output.
// The caller binds a 4 by 2 image. Touch the middle two columns only.
RWTexture2D<float4> image : register(u0);
RWByteAddressBuffer report : register(u1);

[numthreads(4, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    uint2 p = uint2(1 + (i & 1), i >> 1);
    float4 before = image[p];
    float blue = before.x - (i == 1 ? 1.0 : 0.0);
    image[p] = float4(before.y * 2.0, before.z * 0.5, blue, 42.0);
    report.Store4(32 * i, asuint(before));
    report.Store4(32 * i + 16, asuint(image[p]));
}
