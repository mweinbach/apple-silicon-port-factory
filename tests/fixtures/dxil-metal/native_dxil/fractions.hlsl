// dxc -T cs_6_5 -E Fractions -Gis -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo fractions.dxil fractions.hlsl
cbuffer Settings : register(b0) { uint count; uint stride; }
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void Fractions(uint lane : SV_DispatchThreadID)
{
    if (lane >= count) return;
    float x = asfloat(src.Load(lane * 8));
    dst.Store4(lane * stride, uint4(asuint(frac(x)), uint(x), asuint(int(x)), asuint(x)));
}
