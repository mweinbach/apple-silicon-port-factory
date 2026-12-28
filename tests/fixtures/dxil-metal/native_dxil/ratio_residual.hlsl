// dxc -T cs_6_5 -E Residual -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo ratio_residual.dxil ratio_residual.hlsl
// Repeat with -Gis -Fo ratio_residual.precise.dxil.
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(1, 1, 1)]
void Residual(uint3 id : SV_DispatchThreadID)
{
    float4 v = asfloat(src.Load4(16 * id.x));
    float x = v.x / v.z;
    float y = v.y / v.z;
    float r = 1.0f - x - y;
    dst.Store4(16 * id.x, asuint(float4(x, y, r, v.w)));
}
