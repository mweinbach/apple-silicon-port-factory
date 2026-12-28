// dxc -T cs_6_5 -E RootRows -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo compute_root_rows.dxil compute_root_rows.hlsl
cbuffer Params : register(b0) {
    float4 rows[127];
    uint2 tail;
}
RWByteAddressBuffer dst : register(u0);
groupshared uint exchange[32];

[numthreads(32, 1, 1)]
void RootRows(uint lane : SV_GroupIndex)
{
    uint2 fields;
    [branch] if ((lane & 1) == 0)
        fields = asuint(rows[16].yw);
    else
        fields = asuint(rows[126].xz);
    exchange[lane] = lane ^ fields.x ^ tail.y;
    GroupMemoryBarrierWithGroupSync();
    uint total = WaveActiveSum((fields.y & 255u) + lane);
    dst.Store4(lane * 16, uint4(fields, exchange[31 - lane], total ^ tail.x));
}
