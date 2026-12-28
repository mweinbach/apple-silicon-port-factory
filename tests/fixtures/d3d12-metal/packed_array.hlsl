// dxc -T cs_6_6 -E main -validator-version 1.7 -res-may-alias -Qstrip_debug
//     -Qstrip_reflect -Fo packed_array.cs.dxil packed_array.hlsl
// Sign unsigned output with dxil_metal::dxbc::sign_container.
// The input and narrowing vectors are shared with packed_rw.hlsl.
RWTexture2DArray<float4> src : register(u0);
RWTexture2DArray<float4> dst[2] : register(u1);
globallycoherent RWTexture2DArray<float4> exchange : register(u3);
RWByteAddressBuffer report : register(u4);

[numthreads(4, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w, h, layers;
    src.GetDimensions(w, h, layers);
    uint3 p = uint3(1 + id.x, 1, id.z == 7 ? 0xffffffff : id.z);
    float4 v = src[p];
    dst[0][p] = float4(v.y * 2.0, v.z * 0.5, v.x - (id.x == 1 ? 1.0 : 0.0), 42.0);
    DeviceMemoryBarrierWithGroupSync();
    float4 other = exchange[uint3(1 + (id.x ^ 1), p.yz)];
    DeviceMemoryBarrierWithGroupSync();
    exchange[p] = other;
    DeviceMemoryBarrierWithGroupSync();
    float4 reload = exchange[p];
    dst[1][p] = v;
    uint offset = 64 * (id.x + 4 * id.z);
    report.Store4(offset, uint4(w, h, layers, asuint(src[uint3(w, p.yz)].a)));
    report.Store4(offset + 16, asuint(v));
    report.Store4(offset + 32, asuint(other));
    report.Store4(offset + 48, asuint(reload));
}
