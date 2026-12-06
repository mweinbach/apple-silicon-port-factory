// dxc -T cs_6_6 -E main -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo float_thresholds.dxil float_thresholds.hlsl
RWByteAddressBuffer rows : register(u0);

[numthreads(32, 1, 1)]
void main(uint lane : SV_DispatchThreadID)
{
    uint offset = 56 * lane;
    float4 p = asfloat(rows.Load4(offset));
    float2 scale = asfloat(rows.Load2(offset + 16));
    precise float distance = p.x * p.y + p.z;
    precise float projection = dot(float2(p.z, p.x), float2(1.0f, p.y));
    precise float radius = sqrt(p.w);
    precise float value = (scale.x / scale.y) * 32767.0f;
    rows.Store4(offset + 24, uint4(asuint(distance), asuint(radius), distance <= radius, asuint(value)));
    rows.Store2(offset + 40, uint2(uint(int(value)) & 65535u, f32tof16(distance)));
    rows.Store2(offset + 48, uint2(asuint(projection), projection <= radius));
}
