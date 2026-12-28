// dxc -T cs_6_6 -E main -validator-version 1.7 -res-may-alias -Qstrip_debug -Qstrip_reflect -Fo array_uav.cs.dxil array_uav.hlsl
// Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
// Only two fixed registers of this range are accessed. The middle
// descriptor can name the same mip as exchange without another access.
RWTexture2DArray<float4> images[3] : register(u0);
globallycoherent RWTexture2DArray<float4> exchange : register(u3);
RWTexture2DArray<float4> target : register(u4);
RWByteAddressBuffer report : register(u5);

[numthreads(4, 2, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w, h, layers;
    images[0].GetDimensions(w, h, layers);
    uint layer = id.z == 2 ? 0xffffffff : id.z;
    uint3 p = uint3(id.xy, layer);
    float4 input = images[0][p];
    images[2][p] = input + float4(1, 2, 3, 4);
    DeviceMemoryBarrierWithGroupSync();
    float4 peer = exchange[uint3(3 - id.x, id.y, layer)];
    DeviceMemoryBarrierWithGroupSync();
    exchange[p] = peer + 10;
    target[p] = peer + 20;
    uint off = 32 * (id.z * 8 + id.y * 4 + id.x);
    report.Store4(off, uint4(w, h, layers, asuint(input.x)));
    report.Store4(off + 16, asuint(peer));
}
