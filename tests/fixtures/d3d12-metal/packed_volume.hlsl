// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_volume.cs.dxil packed_volume.hlsl
// For an unsigned DXC build, apply dxil_metal::dxbc::sign_container to the output.
Texture3D<float4> guide : register(t0);
RWTexture3D<float4> target[2] : register(u0);
RWTexture3D<float4> source : register(u2);
RWByteAddressBuffer report : register(u3);

[numthreads(4, 2, 1)]
void main(uint3 p : SV_DispatchThreadID) {
    uint w, h, d;
    target[0].GetDimensions(w, h, d);
    uint i = p.x + 4 * p.y + 8 * p.z;
    float4 old = source[p];
    float bias = guide.Load(int4(0, 0, 0, 0)).r;
    float prior = target[1][p].r;
    // Shift by one depth plane. Preserve the first and discard past the last.
    target[0][p + uint3(0, 0, 1)] = float4(prior + bias, old.g, old.r, 42);
    target[1][p] = float4(old.g * 2, old.r, prior, 42);
    report.Store4(48 * i, uint4(w, h, d, asuint(old.a)));
    report.Store4(48 * i + 16, asuint(target[1][p]));
    // One plane past the selected mip. Missing alpha still defaults to one.
    report.Store4(48 * i + 32, asuint(target[1][uint3(p.xy, d)]));
}
