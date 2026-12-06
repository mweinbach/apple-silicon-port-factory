// dxc -T cs_6_6 -E Reduce -validator-version 1.7 -res-may-alias -Qstrip_debug -Qstrip_reflect -Fo coherent_mip.dxil coherent_mip.hlsl
// Each group owns one output row in mip 1 of its slice. Keep partial sums
// so the readback can distinguish narrowing a load from narrowing an add.
RWTexture2DArray<float4> inputMip : register(u0);
globallycoherent RWTexture2DArray<float4> outputMip : register(u1);
globallycoherent RWByteAddressBuffer counters : register(u2);
RWByteAddressBuffer observed : register(u3);
groupshared uint ticket;

[numthreads(64, 1, 1)]
void Reduce(uint3 group : SV_GroupID, uint lane : SV_GroupIndex) {
    uint3 dst = uint3(lane, group.x, group.z);
    uint3 src = uint3(2 * dst.xy, dst.z);
    min16float a = (min16float)inputMip[src].x;
    min16float b = (min16float)inputMip[src + uint3(0, 1, 0)].x;
    min16float c = (min16float)inputMip[src + uint3(1, 0, 0)].x;
    min16float d = (min16float)inputMip[src + uint3(1, 1, 0)].x;
    min16float ab = a + b;
    min16float abc = ab + c;
    min16float mean = (abc + d) * (min16float)0.25;
    outputMip[dst] = float4(a, ab, abc, mean);

    // Publish all lanes' texture writes before taking a per-slice ticket.
    DeviceMemoryBarrierWithGroupSync();
    if (lane == 0) {
        uint old;
        counters.InterlockedAdd(4 * group.z, 1, old);
        ticket = old;
    }
    AllMemoryBarrierWithGroupSync();
    if (ticket != 8) return;
    for (uint row = 0; row < 9; ++row) {
        uint index = (group.z * 9 + row) * 64 + lane;
        observed.Store4(16 * index, asuint(outputMip[uint3(lane, row, group.z)]));
    }
}
