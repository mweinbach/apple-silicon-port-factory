// dxc -T cs_6_6 -E Exchange -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo group_words.dxil group_words.hlsl
// Every consumer reads one four-word record published by another SIMD group.
RWByteAddressBuffer dst : register(u0);
groupshared uint payload[256];

[numthreads(64, 1, 1)]
void Exchange(uint lane : SV_GroupIndex, uint3 group : SV_GroupID)
{
    uint offset = lane * 4;
    uint value = (group.x * 64 + lane) * 0x9e3779b9u;
    payload[offset + 0] = value;
    payload[offset + 1] = ~value;
    payload[offset + 2] = value ^ 0x80000000u;
    payload[offset + 3] = 0x7fc00001u + lane;
    GroupMemoryBarrierWithGroupSync();
    uint other = (lane ^ 37u) * 4;
    uint4 record = uint4(payload[other + 0], payload[other + 1],
                         payload[other + 2], payload[other + 3]);
    dst.Store4((group.x * 64 + lane) * 16, record);
}
