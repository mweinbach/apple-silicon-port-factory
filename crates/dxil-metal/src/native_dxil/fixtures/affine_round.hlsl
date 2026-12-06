// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo affine_round.dxil affine_round.hlsl
RWByteAddressBuffer rows : register(u0);

[numthreads(32, 1, 1)]
void main(uint lane : SV_DispatchThreadID)
{
    uint offset = 64 * lane;
    float4 coord = asfloat(rows.Load4(offset));
    float4 row = asfloat(rows.Load4(offset + 16));
    float2 factors = asfloat(rows.Load2(offset + 32));
    precise float x = coord.x * row.x;
    precise float y = coord.y * row.y;
    precise float z = coord.z * row.z;
    precise float a = ((x + y) + z) + row.w;
    precise float b = ((row.w + x) + y) + z;
    precise float p = (a + (coord.w - a) * factors.x) * factors.y;
    precise float q = (b + (coord.w - b) * factors.x) * factors.y;
    rows.Store4(offset + 40, asuint(float4(a, b, p, q)));
    rows.Store2(offset + 56, uint2(int(round(p)), int(round(q))) & 65535u);
}
