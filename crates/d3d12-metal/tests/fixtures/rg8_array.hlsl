// Build with KIND=float or KIND=unorm. Sign unsigned output with
// dxil_metal::dxbc::sign_container.
// dxc -T cs_6_6 -E main -validator-version 1.7 -res-may-alias -Qstrip_debug
//     -Qstrip_reflect -D KIND_$KIND -Fo rg8_array_$KIND.cs.dxil rg8_array.hlsl
#ifdef KIND_unorm
#define Texel unorm float4
#else
#define Texel float4
#endif

RWTexture2DArray<Texel> images[3] : register(u0);
globallycoherent RWTexture2DArray<Texel> exchange : register(u3);
RWTexture2DArray<Texel> outputImage : register(u4);
RWByteAddressBuffer report : register(u5);

[numthreads(4, 2, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w, h, n;
    images[0].GetDimensions(w, h, n);
    uint3 p = uint3(id.xy, id.z == 3 ? 0xffffffff : id.z);
    float4 v = images[0][p];
    images[2][p] = float4(v.g, id.x & 1 ? -0.25 : 0.25, 2, 3);
    DeviceMemoryBarrierWithGroupSync();
    float4 peer = exchange[uint3(3 - p.x, p.yz)];
    DeviceMemoryBarrierWithGroupSync();
    exchange[p] = float4(peer.g, id.y ? 1.25 : peer.r, 4, 5);
    DeviceMemoryBarrierWithGroupSync();
    float4 reload = exchange[p];
    outputImage[p] = float4(reload.g, v.r, 6, 7);
    uint i = 64 * (id.x + 4 * id.y + 8 * id.z);
    report.Store4(i, uint4(w, h, n, asuint(images[0][uint3(w, p.yz)].a)));
    report.Store4(i + 16, asuint(v));
    report.Store4(i + 32, asuint(peer));
    report.Store4(i + 48, asuint(reload));
}
